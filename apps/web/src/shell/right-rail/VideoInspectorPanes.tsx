/**
 * Video-only right rail panes (Assistant & Node Inspector) and run attribution widget.
 */
import { useState } from 'react';
import type { PlaybookRun, ProfileTierId, ResolvedRoleBinding } from '../../contracts/os.ts';
import { SOURCE_NAMES, TIER_NAMES } from '../../lib/playbook-resolver.ts';
import { useBridgeAction } from '../../lib/use-playbooks.ts';
import type { VideoCanvasNode } from '../../lib/workspace-fixtures.ts';
import type { ComposerQueueItem } from '../Composer.tsx';
import { CloseIcon, ExternalIcon, SendArrowIcon } from '../Icons.tsx';
import type { AssistantMessage } from './formatters.ts';

export interface AssistantPaneProps {
  node: VideoCanvasNode;
  suggestions: string[];
  messages: AssistantMessage[];
  queue: ComposerQueueItem[];
  onSend: (text: string) => void;
  onSuggestion: (text: string) => void;
  onRemoveQueue: (id: string) => void;
}

export function AssistantPane({
  node,
  suggestions,
  messages,
  queue,
  onSend,
  onSuggestion,
  onRemoveQueue,
}: AssistantPaneProps) {
  const [draft, setDraft] = useState('');

  const submit = () => {
    const trimmed = draft.trim();
    if (!trimmed) return;
    onSend(trimmed);
    setDraft('');
  };

  return (
    <>
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          marginBottom: 10,
        }}
      >
        <span style={{ fontSize: 12.5, fontWeight: 500 }}>导演助手</span>
        <span className="btn-xs" style={{ height: 22 }}>
          生成服务
        </span>
      </div>
      <div className="assistant-ctx">
        <div style={{ fontWeight: 500, marginBottom: 3 }}>当前选中节点：{node.label}</div>
        <div className="dim">{node.summary}</div>
      </div>

      {messages.length > 0 && (
        <div className="assistant-log">
          {messages.map((m) => (
            <div
              key={m.id}
              className={`assistant-msg ${m.role === 'user' ? 'is-user' : ''}`}
            >
              {m.text}
            </div>
          ))}
        </div>
      )}

      <div className="assistant-suggestions">
        {suggestions.map((s) => (
          <button
            key={s}
            type="button"
            className="btn-xs assistant-suggestion"
            onClick={() => onSuggestion(s)}
          >
            <span>{s}</span>
            <ExternalIcon />
          </button>
        ))}
      </div>

      <div className="composer" style={{ marginTop: 12 }}>
        {queue.length > 0 && (
          <div className="composer-queue">
            {queue.map((q) => (
              <div className="composer-queue-row" key={q.id}>
                <span className="dim" style={{ fontSize: 10.5 }}>
                  排队
                </span>
                <span className="ellipsis" style={{ flex: 1 }}>
                  {q.text}
                </span>
                <button
                  type="button"
                  className="dim"
                  onClick={() => onRemoveQueue(q.id)}
                  title="移出队列"
                  aria-label="移出队列"
                >
                  <CloseIcon />
                </button>
              </div>
            ))}
          </div>
        )}
        <textarea
          className="composer-input"
          rows={2}
          value={draft}
          placeholder="描述你的剪辑想法，选中的画布节点将自动带入上下文…"
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault();
              submit();
            }
          }}
        />
        <div className="composer-bar">
          <div className="composer-tools">
            <span className="quick-trigger">{node.label}</span>
          </div>
          <button
            type="button"
            className="composer-send"
            onClick={submit}
            title="发送"
            aria-label="发送"
            disabled={!draft.trim()}
          >
            <SendArrowIcon />
          </button>
        </div>
      </div>
    </>
  );
}

export interface InspectorPaneProps {
  node: VideoCanvasNode;
  params: Record<string, string>;
  onChangeParam: (key: string, value: string) => void;
}

const INSPECTOR_FIELDS: Array<{ key: string; label: string }> = [
  { key: 'resolution', label: '分辨率' },
  { key: 'fps', label: '帧率' },
  { key: 'duration', label: '总时长' },
  { key: 'audio', label: '声道' },
];

export function InspectorPane({ node, params, onChangeParam }: InspectorPaneProps) {
  return (
    <section className="lens-sec is-first">
      <div className="lens-h2">
        <span>节点参数 · {node.label}</span>
      </div>
      <div>
        {INSPECTOR_FIELDS.map((f) => (
          <label className="insp-field" key={f.key}>
            <span className="lbl">{f.label}</span>
            <input
              className="insp-input"
              value={params[f.key] ?? ''}
              onChange={(e) => onChangeParam(f.key, e.target.value)}
            />
          </label>
        ))}
      </div>
      <div className="wbudget-val num" style={{ marginTop: 8 }}>
        <span>状态 · {node.kind}</span>
        <span>
          {node.w}×{node.h} 画布占位
        </span>
      </div>
    </section>
  );
}

export interface RunAttributionProps {
  playbookRun?: PlaybookRun;
  methodTitle?: string;
  stepTitle?: string;
  binding?: ResolvedRoleBinding;
  contextLabel: string;
  freeModel: string;
  bindingError?: string;
  onChangeRunTier: (tier: ProfileTierId | null) => Promise<void>;
}

export function RunAttribution({
  playbookRun: run,
  methodTitle,
  stepTitle,
  binding,
  contextLabel,
  freeModel,
  bindingError,
  onChangeRunTier,
}: RunAttributionProps) {
  const action = useBridgeAction();
  const [open, setOpen] = useState<'method' | 'profile' | null>(null);
  const source = binding ? SOURCE_NAMES[binding.source] : '';

  return (
    <div className="run-attribution">
      <div className="sec-row-head">{contextLabel}</div>
      <div className="action-row">
        <button
          className="attribution-pill"
          title={methodTitle}
          aria-expanded={open === 'method'}
          onClick={() => setOpen(open === 'method' ? null : 'method')}
        >
          [做法] {stepTitle ?? (run || bindingError ? '待解析' : '自由对话')}
        </button>
        <button
          className="attribution-pill"
          title={source}
          aria-expanded={open === 'profile'}
          onClick={() => setOpen(open === 'profile' ? null : 'profile')}
        >
          [方案]{' '}
          {binding
            ? `${TIER_NAMES[binding.tier_id]} · ${binding.model ?? binding.primary_pool_id}`
            : run || bindingError
              ? '待解析'
              : `手动 · ${freeModel}`}
        </button>
      </div>
      {open === 'method' && (
        <small>
          {run
            ? `${methodTitle ?? run.method_id} · v${run.version} · ${stepTitle ?? run.step_id}`
            : '当前会话未绑定做法'}
        </small>
      )}
      {open === 'profile' &&
        (binding && run ? (
          <div className="ops-section">
            <small>
              {source} · {binding.role_id} · {binding.primary_pool_id}
            </small>
            <label>
              本次任务档位{' '}
              <select
                disabled={action.busy}
                value={run.run_override?.tier_id ?? ''}
                onChange={(e) => {
                  const tier = e.target.value as ProfileTierId | '';
                  void action.run(() => onChangeRunTier(tier || null));
                }}
              >
                <option value="">继承上级</option>
                {Object.entries(TIER_NAMES).map(([id, name]) => (
                  <option key={id} value={id}>
                    {name}
                  </option>
                ))}
              </select>
            </label>
          </div>
        ) : (
          <small>{run ? '正在读取职责绑定' : '模型由当前会话选择'}</small>
        ))}
      {(action.error || bindingError) && (
        <small role="alert">{action.error || bindingError}</small>
      )}
    </div>
  );
}
