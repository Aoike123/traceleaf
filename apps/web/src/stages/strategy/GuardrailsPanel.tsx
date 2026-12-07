import { useCallback, useEffect, useRef, useState } from 'react';
import {
  getExecutionGuardrails,
  updateExecutionGuardrails,
  type ExecutionGuardrails,
} from '../../lib/bridge/platform.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';

const BROWSER_OPTIONS = [
  { value: 'on_demand', label: '按需开启' },
  { value: 'always', label: '始终开启' },
  { value: 'off', label: '关闭' },
];

const SUBAGENT_OPTIONS = [
  { value: 'auto', label: '自动判断' },
  { value: 'always', label: '始终启用' },
  { value: 'off', label: '关闭' },
];

type GuardrailsPatch = Partial<Omit<ExecutionGuardrails, 'updated_at_ms'>>;

export function GuardrailsPanel({ active }: { active: boolean }) {
  const [settings, setSettings] = useState<ExecutionGuardrails | null>(null);
  const [reload, setReload] = useState(0);
  const [loadFailed, setLoadFailed] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveStatus, setSaveStatus] = useState<'saved' | 'failed'>();
  const [timeoutDraft, setTimeoutDraft] = useState<string | null>(null);
  const [invalidTimeout, setInvalidTimeout] = useState(false);
  const [baselineDraft, setBaselineDraft] = useState<string | null>(null);
  const savedSettings = useRef<ExecutionGuardrails | null>(null);
  const pending = useRef<GuardrailsPatch[]>([]);

  useEffect(() => {
    if (!active || savedSettings.current) return;
    let cancelled = false;
    void getExecutionGuardrails()
      .then((guardrails) => {
        if (cancelled) return;
        savedSettings.current = guardrails;
        setSettings(guardrails);
      })
      .catch(() => {
        if (!cancelled) setLoadFailed(true);
      });
    return () => { cancelled = true; };
  }, [active, reload]);

  const save = useCallback(async (patch: GuardrailsPatch) => {
    if (!savedSettings.current) return;
    pending.current.push(patch);
    setSettings((current) => current ? { ...current, ...patch } : current);
    if (pending.current.length > 1) return;
    setSaving(true);
    setSaveStatus(undefined);
    let failed = false;
    // The bridge writes a full snapshot. Replay edits in order on the last confirmed state.
    while (pending.current.length > 0) {
      const next = { ...savedSettings.current, ...pending.current[0] };
      try {
        savedSettings.current = await updateExecutionGuardrails(next);
      } catch {
        failed = true;
      }
      pending.current.shift();
      setSettings(Object.assign({}, savedSettings.current, ...pending.current));
    }
    setSaving(false);
    setSaveStatus(failed ? 'failed' : 'saved');
  }, []);

  const commitTimeout = useCallback(() => {
    if (timeoutDraft === null) return;
    const seconds = Number(timeoutDraft);
    if (!Number.isInteger(seconds) || seconds < 30 || seconds > 7200) {
      setInvalidTimeout(true);
      return;
    }
    setInvalidTimeout(false);
    setTimeoutDraft(null);
    if (seconds !== settings?.timeout_seconds) void save({ timeout_seconds: seconds });
  }, [save, settings?.timeout_seconds, timeoutDraft]);

  const commitBaseline = useCallback(() => {
    if (baselineDraft === null) return;
    setBaselineDraft(null);
    if (baselineDraft !== settings?.execution_baseline) void save({ execution_baseline: baselineDraft });
  }, [baselineDraft, save, settings?.execution_baseline]);

  useEffect(() => {
    if (timeoutDraft === null && baselineDraft === null) return;
    const timer = window.setTimeout(() => {
      commitTimeout();
      commitBaseline();
    }, 350);
    return () => window.clearTimeout(timer);
  }, [baselineDraft, commitBaseline, commitTimeout, timeoutDraft]);

  return (
    <div className="detail-stream-col">
      <div className="stage-toolbar">
        <span className="gate-caption">修改后立即全局生效</span>
        <div className="inline-form">
          {saving && <span className="dim" role="status">正在保存…</span>}
          {saveStatus === 'saved' && !saving && (
            <span className="dim num" role="status">
              已保存{settings?.updated_at_ms ? ` · ${new Date(settings.updated_at_ms).toLocaleTimeString('zh-CN', { hour12: false })}` : ''}
            </span>
          )}
        </div>
      </div>
      {loadFailed && !settings && (
        <div className="error-banner" role="alert">
          <span>无法加载全局执行护栏</span>
          <button type="button" className="btn-inst" onClick={() => {
            setLoadFailed(false);
            setReload((value) => value + 1);
          }}>
            重试
          </button>
        </div>
      )}
      {!settings && !loadFailed && <p role="status" className="dim">正在读取全局执行护栏…</p>}
      {saveStatus === 'failed' && (
        <div className="error-banner" role="alert">
          <span>部分修改保存失败，控件已恢复到实际配置。</span>
          <button type="button" className="btn-inst" onClick={() => {
            setSaveStatus(undefined);
            setReload((value) => value + 1);
          }}>
            重新同步
          </button>
        </div>
      )}
      {settings && (
        <div className="settings-group">
          <div className="ops-line">
            <span>浏览器策略</span>
            <DarkroomSelect ariaLabel="浏览器策略" value={settings.browser_policy} options={BROWSER_OPTIONS}
              onChange={(value) => void save({ browser_policy: value as ExecutionGuardrails['browser_policy'] })} />
          </div>
          <div className="ops-line">
            <span>子代理策略</span>
            <DarkroomSelect ariaLabel="子代理策略" value={settings.subagent_policy} options={SUBAGENT_OPTIONS}
              onChange={(value) => void save({ subagent_policy: value as ExecutionGuardrails['subagent_policy'] })} />
          </div>
          <label className="ops-line">
            <span>执行超时（秒）</span>
            <span className="inline-form">
              <input
                type="number"
                className="dk-input"
                style={{ width: 84 }}
                min={30}
                max={7200}
                step={1}
                value={timeoutDraft ?? settings.timeout_seconds}
                aria-invalid={invalidTimeout}
                onChange={(event) => {
                  setTimeoutDraft(event.target.value);
                  setInvalidTimeout(false);
                }}
                onBlur={commitTimeout}
                onKeyDown={(event) => { if (event.key === 'Enter') event.currentTarget.blur(); }}
              />
              {invalidTimeout && <small role="alert">请输入 30 至 7200 之间的整数</small>}
            </span>
          </label>
          <div className="ops-line">
            <span>允许 Codex 联网</span>
            <GuardrailSwitch label="允许 Codex 联网" checked={settings.codex_network_access}
              onChange={(checked) => void save({ codex_network_access: checked })} />
          </div>
          <div className="ops-line">
            <span>自动替补</span>
            <GuardrailSwitch label="自动替补" checked={settings.auto_substitute}
              onChange={(checked) => void save({ auto_substitute: checked })} />
          </div>
          <div className="ops-line" style={{ alignItems: 'start', flexDirection: 'column', gap: 6 }}>
            <div style={{ width: '100%', display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <span>执行基线</span>
              <button
                type="button"
                className="quiet-btn"
                disabled={saving || (!(baselineDraft ?? settings.execution_baseline))}
                onClick={() => {
                  setBaselineDraft(null);
                  void save({ execution_baseline: '' });
                }}
              >
                清空 / 恢复默认基线
              </button>
            </div>
            <textarea
              aria-label="执行基线"
              rows={4}
              className="dk-input"
              style={{
                width: '100%', minHeight: 80, padding: '6px 8px', resize: 'vertical',
              }}
              value={baselineDraft ?? settings.execution_baseline}
              onChange={(event) => setBaselineDraft(event.target.value)}
              onBlur={commitBaseline}
            />
          </div>
        </div>
      )}
    </div>
  );
}

function GuardrailSwitch({
  label, checked, onChange,
}: {
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <button type="button" className="wake-toggle" role="switch" aria-label={label}
      aria-checked={checked} onClick={() => onChange(!checked)}>
      <span>{checked ? '已开启' : '已关闭'}</span>
      <span className="dk-switch-track" aria-hidden="true" aria-checked={checked} />
    </button>
  );
}
