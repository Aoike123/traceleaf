/**
 * Video-only right rail panes (Assistant & Node/Layer Inspector) and run attribution widget.
 * Wired to live pi threads, stream_delta (reasoning vs output), worked_steps,
 * WorkflowRecord phase gates, Tungsten focus lock chip, and pendingInspectorPatch.
 */
import { useMemo, useState } from 'react';
import type {
  PlaybookRun,
  ProfileTierId,
  ResolvedRoleBinding,
  SpaceId,
  ThreadRecord,
  WorkflowRecord,
} from '../../contracts/os.ts';
import type { VideoFocusSelection } from '../../contracts/video-studio.ts';
import {
  humanizeNodeKind,
  humanizePhase,
  humanizePoolId,
  humanizeRoleId,
  humanizeSource,
  humanizeTier,
} from '../../lib/humanize.ts';
import { TIER_NAMES } from '../../lib/playbook-resolver.ts';
import { ASSISTANT_SUGGESTION_TEMPLATES } from '../../lib/studio-options.ts';
import { useBridgeAction } from '../../lib/use-playbooks.ts';
import type { ComposerQueueItem } from '../Composer.tsx';
import { DarkroomSelect } from '../DarkroomSelect.tsx';
import { ChevronIcon, CloseIcon, ExternalIcon, SendArrowIcon } from '../Icons.tsx';
import type { AssistantMessage } from './formatters.ts';

export interface AssistantPaneProps {
  selection: VideoFocusSelection | null;
  projectLabel: string;
  activeThread?: ThreadRecord | null;
  workflow?: WorkflowRecord | null;
  suggestions?: readonly string[];
  messages: AssistantMessage[];
  queue: ComposerQueueItem[];
  onSend: (text: string) => Promise<boolean> | void;
  onSteerTurn?: (text: string) => Promise<boolean>;
  onCancelTurn?: () => Promise<void>;
  onForkThread?: (fromNodeId: string, title?: string) => Promise<void> | void;
  onApprovePhaseGate?: (nextPhase: string) => Promise<void> | void;
  onClearFocus?: () => void;
  onSuggestion: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onClearMessages: () => void;
  onOpenSpace: (space: SpaceId) => void;
}

export function AssistantPane({
  selection,
  projectLabel,
  activeThread,
  workflow,
  suggestions = ASSISTANT_SUGGESTION_TEMPLATES,
  messages,
  queue,
  onSend,
  onSteerTurn,
  onCancelTurn,
  onForkThread,
  onApprovePhaseGate,
  onClearFocus,
  onSuggestion,
  onRemoveQueue,
  onClearMessages,
  onOpenSpace,
}: AssistantPaneProps) {
  const [draft, setDraft] = useState('');
  const [sending, setSending] = useState(false);
  const [openReasoning, setOpenReasoning] = useState<Record<string, boolean>>({});
  const [openSteps, setOpenSteps] = useState<Record<string, boolean>>({});

  const isThreadRunning =
    activeThread?.status === 'running' || messages.some((m) => m.streaming);

  const submit = async () => {
    const trimmed = draft.trim();
    if (!trimmed || sending) return;
    setSending(true);
    try {
      const sent = await (isThreadRunning && onSteerTurn ? onSteerTurn(trimmed) : onSend(trimmed));
      if (sent !== false) setDraft((current) => (current === draft ? '' : current));
    } finally {
      setSending(false);
    }
  };

  const nextGate = useMemo(() => {
    if (!workflow) return null;
    const idx = workflow.steps.findIndex((s) => s.phase === workflow.active_phase);
    if (idx >= 0 && idx + 1 < workflow.steps.length) {
      return workflow.steps[idx + 1]!.phase;
    }
    return null;
  }, [workflow]);

  return (
    <>
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          marginBottom: 8,
        }}
      >
        <span style={{ fontSize: 12.5, fontWeight: 500 }}>导演助手</span>
        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
          {isThreadRunning && onCancelTurn && (
            <button
              type="button"
              className="btn-xs"
              style={{ height: 22, color: 'var(--crit)' }}
              onClick={() => void onCancelTurn()}
            >
              中断
            </button>
          )}
          {activeThread?.parent_thread_id && (
            <span className="attribution-pill" title="当前处于分叉分支">
              分叉分支
            </span>
          )}
          {messages.length > 0 && (
            <button
              type="button"
              className="quiet-btn"
              style={{ height: 22 }}
              onClick={onClearMessages}
            >
              清空
            </button>
          )}
          <button
            type="button"
            className="btn-xs"
            style={{ height: 22 }}
            onClick={() => onOpenSpace('engines')}
            title="前往 AI 引擎设置"
          >
            AI 引擎 →
          </button>
        </div>
      </div>

      {/* Tungsten focus lock chip */}
      <div
        className="assistant-ctx"
        style={
          selection
            ? { borderColor: 'rgba(229, 154, 56, 0.45)', background: 'rgba(229, 154, 56, 0.08)' }
            : undefined
        }
      >
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 6,
            marginBottom: 3,
          }}
        >
          <span
            style={{
              fontWeight: 500,
              color: selection ? '#F5C378' : 'var(--fg)',
            }}
          >
            {selection
              ? `锁定上下文 · ${selection.label}`
              : `当前项目 · ${projectLabel || '未选择项目'}`}
          </span>
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }}>
            {selection && (
              <span className="attribution-pill" style={{ borderColor: 'rgba(229, 154, 56, 0.4)' }}>
                {humanizeNodeKind(selection.nodeKind)}
              </span>
            )}
            {selection && onClearFocus && (
              <button
                type="button"
                className="quiet-btn"
                style={{ height: 18, padding: '0 4px' }}
                onClick={onClearFocus}
                title="解除上下文锁定"
              >
                <CloseIcon size={10} />
              </button>
            )}
          </div>
        </div>
        <div className="dim">
          {selection?.summary || '在画布或时间线点选素材/片段，即可带入精确上下文并微调属性。'}
        </div>
      </div>

      {/* WorkflowRecord phase gate bar */}
      {workflow && (
        <div className="assistant-ctx" style={{ marginBottom: 10 }}>
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 6,
              marginBottom: 6,
            }}
          >
            <span style={{ fontSize: 11.5, fontWeight: 500 }}>
              当前阶段：{humanizePhase(workflow.active_phase)}
            </span>
            {nextGate && onApprovePhaseGate && (
              <button
                type="button"
                className="btn-xs"
                style={{ height: 22 }}
                onClick={() => void onApprovePhaseGate(nextGate)}
              >
                确认进入下一阶段（{humanizePhase(nextGate)}）
              </button>
            )}
          </div>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 4 }}>
            {workflow.steps.map((step) => (
              <span
                key={step.id}
                className="attribution-pill"
                style={{
                  borderColor:
                    step.status === 'done'
                      ? 'var(--ok)'
                      : step.status === 'in_progress'
                        ? '#E59A38'
                        : 'var(--line)',
                  color:
                    step.status === 'done'
                      ? 'var(--ok)'
                      : step.status === 'in_progress'
                        ? '#F5C378'
                        : 'var(--dim)',
                }}
              >
                {step.title}
              </span>
            ))}
          </div>
        </div>
      )}

      {messages.length > 0 && (
        <div className="assistant-log" style={{ maxHeight: 280 }}>
          {messages.map((m) => {
            const reasoningOpen = !!openReasoning[m.id];
            const stepsOpen = openSteps[m.id] ?? (m.workedSteps && m.workedSteps.length > 0);
            return (
              <div
                key={m.id}
                className={`assistant-msg ${m.role === 'user' ? 'is-user' : ''}`}
              >
                {m.focusLabel && (
                  <div className="dim" style={{ fontSize: 10.5, marginBottom: 3 }}>
                    锁定：{m.focusLabel}
                  </div>
                )}

                {m.role !== 'user' && m.reasoningText && (
                  <div style={{ marginBottom: 5 }}>
                    <button
                      type="button"
                      className="quiet-btn"
                      style={{ height: 18, padding: '0 4px', fontSize: 10.5 }}
                      aria-expanded={reasoningOpen}
                      onClick={() =>
                        setOpenReasoning((prev) => ({ ...prev, [m.id]: !prev[m.id] }))
                      }
                    >
                      <ChevronIcon size={10} />
                      <span>深度思考（{m.reasoningText.length} 字）</span>
                    </button>
                    {reasoningOpen && (
                      <div
                        className="dim"
                        style={{
                          marginTop: 4,
                          padding: '5px 7px',
                          borderRadius: 6,
                          background: 'rgba(255, 255, 255, 0.03)',
                          fontSize: 11,
                          whiteSpace: 'pre-wrap',
                        }}
                      >
                        {m.reasoningText}
                      </div>
                    )}
                  </div>
                )}

                {m.role !== 'user' && m.workedSteps && m.workedSteps.length > 0 && (
                  <div style={{ marginBottom: 5 }}>
                    <button
                      type="button"
                      className="quiet-btn"
                      style={{ height: 18, padding: '0 4px', fontSize: 10.5 }}
                      aria-expanded={stepsOpen}
                      onClick={() =>
                        setOpenSteps((prev) => ({ ...prev, [m.id]: !stepsOpen }))
                      }
                    >
                      <ChevronIcon size={10} />
                      <span>执行步骤 · {m.workedSteps.length}</span>
                    </button>
                    {stepsOpen && (
                      <div
                        className="mono"
                        style={{
                          marginTop: 4,
                          paddingLeft: 8,
                          display: 'flex',
                          flexDirection: 'column',
                          gap: 3,
                          fontSize: 10.5,
                        }}
                      >
                        {m.workedSteps.map((st) => (
                          <div
                            key={st.id}
                            style={{
                              color:
                                st.ok === true
                                  ? 'var(--ok)'
                                  : st.ok === false
                                    ? 'var(--crit)'
                                    : 'var(--dim)',
                            }}
                          >
                            {st.title}
                            {st.duration_ms != null ? ` (${st.duration_ms}ms)` : ''}
                            {st.detail ? ` — ${st.detail}` : ''}
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                )}

                <div style={{ whiteSpace: 'pre-wrap' }}>
                  {m.text || (m.streaming ? '正在生成回复…' : '')}
                </div>

                {m.role === 'assistant' && (
                  <div
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: 6,
                      marginTop: 5,
                    }}
                  >
                    <span className="dim num" style={{ fontSize: 10 }}>
                      {[
                        m.streaming ? '实时流式输出中' : m.trackLabel,
                        m.tokensSummary,
                        m.costUsd != null ? `$${m.costUsd.toFixed(4)}` : null,
                      ]
                        .filter(Boolean)
                        .join(' · ')}
                    </span>
                    {onForkThread && m.nodeId && !m.streaming && (
                      <button
                        type="button"
                        className="quiet-btn"
                        style={{ height: 20, fontSize: 10.5 }}
                        onClick={() =>
                          void onForkThread(
                            m.nodeId!,
                            `${selection?.label ?? projectLabel} · 分支`,
                          )
                        }
                        title="从这条回复分叉新的独立对话分支"
                      >
                        分叉对话
                      </button>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      <div className="assistant-suggestions">
        {suggestions.map((s) => (
          <button
            key={s}
            type="button"
            className="btn-xs assistant-suggestion"
            onClick={() => onSuggestion(s)}
            title="加入待执行指令队列"
          >
            <span className="ellipsis">{s}</span>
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
                  className="quiet-btn"
                  style={{ height: 20, padding: '0 6px', fontSize: 10.5 }}
                  onClick={() => {
                    void onSend(q.text);
                    onRemoveQueue(q.id);
                  }}
                >
                  执行
                </button>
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
          placeholder={
            isThreadRunning && onSteerTurn
              ? '当前正在执行，发送将实时插话引导 (Steer)…'
              : '描述你的剪辑想法，锁定的画布节点或时间线片段将自动带入上下文…'
          }
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.keyCode === 229) return;
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault();
              void submit();
            }
          }}
        />
        <div className="composer-bar">
          <div className="composer-tools">
            <span className="quick-trigger">
              {selection ? selection.label : projectLabel || '当前项目'}
            </span>
          </div>
          <button
            type="button"
            className="composer-send"
            onClick={() => void submit()}
            title="发送"
            aria-label="发送"
            disabled={!draft.trim() || sending}
          >
            <SendArrowIcon />
          </button>
        </div>
      </div>
    </>
  );
}

export interface InspectorPaneProps {
  selection: VideoFocusSelection | null;
  projectLabel: string;
  params: Record<string, string>;
  onChangeParam: (key: string, value: string) => void;
  onPatchSelection: (patch: Record<string, string>) => void;
}

const INSPECTOR_FIELD_LABELS: Record<string, string> = {
  label: '显示名称',
  summary: '内容摘要',
  resolution: '分辨率',
  fps: '帧率',
  duration: '时长 (秒)',
  start: '入点时间 (秒)',
  audio: '声道',
  aspect: '画面比例',
  motion: '镜头运镜',
  refWeight: '参考权重',
  wordCount: '文稿字数',
  speechRate: '目标语速',
  voiceTone: '旁白音色',
  voice: '音色编号',
  gapAfter: '句后停顿 (秒)',
  text: '台词文本',
  sampleRate: '采样率',
  loudness: '响度标准',
  x: '横坐标 X',
  y: '纵坐标 Y',
  w: '宽度 W',
  h: '高度 H',
  scaleX: '横向缩放',
  scaleY: '纵向缩放',
  rotation: '旋转角度',
  opacity: '不透明度',
  volume: '音量',
};

const DEFAULT_KEYS_BY_NODE_KIND: Record<VideoFocusSelection['nodeKind'], string[]> = {
  composition: ['resolution', 'fps', 'duration', 'audio'],
  voice: ['voice', 'gapAfter', 'text', 'loudness'],
  ref: ['aspect', 'motion', 'refWeight'],
  script: ['wordCount', 'speechRate'],
  media: ['x', 'y', 'scaleX', 'opacity', 'volume'],
};

/** Enumerated inspector fields render as DarkroomSelect; free text stays an input. */
const SELECT_FIELD_OPTIONS: Record<string, readonly string[]> = {
  resolution: ['1920×1080', '3840×2160', '1080×1920', '1280×720'],
  fps: ['24', '25', '30', '50', '60'],
  audio: ['立体声', '单声道', '5.1 环绕'],
  aspect: ['16:9', '9:16', '1:1', '4:3'],
  motion: ['静止', '推近', '拉远', '横移', '环绕'],
  voiceTone: ['纪实', '温和', '沉稳', '明亮'],
  loudness: ['-14 LUFS', '-16 LUFS', '-23 LUFS'],
};

function inspectorSelectOptions(
  presets: readonly string[],
  current: string,
): Array<{ value: string; label: string }> {
  const values = current && !presets.includes(current) ? [current, ...presets] : presets;
  return values.map((value) => ({ value, label: value }));
}

export function InspectorPane({
  selection,
  projectLabel,
  params,
  onChangeParam,
  onPatchSelection,
}: InspectorPaneProps) {
  const fieldKeys = useMemo(() => {
    if (!selection) {
      return ['resolution', 'fps', 'duration', 'audio'];
    }
    const keys = new Set<string>(['label', 'summary']);
    if (selection.x != null) keys.add('x');
    if (selection.y != null) keys.add('y');
    if (selection.w != null) keys.add('w');
    if (selection.h != null) keys.add('h');
    for (const k of Object.keys(selection.params)) {
      keys.add(k);
    }
    for (const k of DEFAULT_KEYS_BY_NODE_KIND[selection.nodeKind]) {
      if (k in selection.params || k in params) keys.add(k);
    }
    return Array.from(keys);
  }, [selection, params]);

  const readValue = (key: string): string => {
    if (!selection) return params[key] ?? '';
    if (key === 'label') return selection.label;
    if (key === 'summary') return selection.summary;
    if (key === 'x' && selection.x != null) return String(selection.x);
    if (key === 'y' && selection.y != null) return String(selection.y);
    if (key === 'w' && selection.w != null) return String(selection.w);
    if (key === 'h' && selection.h != null) return String(selection.h);
    return selection.params[key] ?? params[key] ?? '';
  };

  const applyField = (key: string, value: string) => {
    onChangeParam(key, value);
    onPatchSelection({ [key]: value });
  };

  const selectionKindLabel =
    selection?.kind === 'layer'
      ? '时间线图层'
      : selection?.kind === 'voice_sentence'
        ? '旁白句子'
        : selection
          ? humanizeNodeKind(selection.nodeKind)
          : '工程全局';

  return (
    <section className="lens-sec is-first">
      <div className="lens-h2">
        <span>属性检查 · {selection ? selection.label : projectLabel}</span>
        <span>{selectionKindLabel}</span>
      </div>
      <div>
        {fieldKeys.map((key) => {
          const label = INSPECTOR_FIELD_LABELS[key] ?? key;
          const value = readValue(key);
          const selectOptions = SELECT_FIELD_OPTIONS[key];
          if (selectOptions) {
            return (
              <div className="insp-field" key={key}>
                <span className="lbl">{label}</span>
                <DarkroomSelect
                  className="insp-select"
                  value={value}
                  options={inspectorSelectOptions(selectOptions, value)}
                  onChange={(next) => applyField(key, next)}
                  ariaLabel={label}
                />
              </div>
            );
          }
          return (
            <label className="insp-field" key={key}>
              <span className="lbl">{label}</span>
              <input
                className="insp-input"
                aria-label={label}
                value={value}
                onChange={(e) => applyField(key, e.target.value)}
              />
            </label>
          );
        })}
      </div>
      {selection && (selection.x != null || selection.w != null) && (
        <div className="wbudget-val num" style={{ marginTop: 8 }}>
          <span>
            画布坐标 · ({selection.x ?? 0}, {selection.y ?? 0})
          </span>
          <span>
            {selection.w ?? 0}×{selection.h ?? 0} 尺寸
          </span>
        </div>
      )}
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
  const source = binding ? humanizeSource(binding.source) : '';

  return (
    <div className="run-attribution">
      <div className="sec-row-head">{contextLabel}</div>
      <div className="action-row">
        <button
          type="button"
          className="attribution-pill"
          title={methodTitle}
          aria-expanded={open === 'method'}
          onClick={() => setOpen(open === 'method' ? null : 'method')}
        >
          流程 · {stepTitle ?? (run || bindingError ? '读取中' : '自由对话')}
        </button>
        <button
          type="button"
          className="attribution-pill"
          title={source}
          aria-expanded={open === 'profile'}
          onClick={() => setOpen(open === 'profile' ? null : 'profile')}
        >
          配置 ·{' '}
          {binding
            ? `${humanizeTier(binding.tier_id)} · ${binding.model ?? humanizePoolId(binding.primary_pool_id)}`
            : run || bindingError
              ? '读取中'
              : `手动 · ${freeModel}`}
        </button>
      </div>
      {open === 'method' && (
        <small>
          {run
            ? `${methodTitle ?? run.method_id} · 第 ${run.version} 版 · ${stepTitle ?? run.step_id}`
            : '当前任务未绑定标准流程'}
        </small>
      )}
      {open === 'profile' &&
        (binding && run ? (
          <div className="ops-section">
            <small>
              {source} · {humanizeRoleId(binding.role_id)} ·{' '}
              {humanizePoolId(binding.primary_pool_id)}
            </small>
            <div>
              <div className="lbl" style={{ marginBottom: 4 }}>
                本次任务档位
              </div>
              <div className="period-bar" role="group" aria-label="本次任务档位" style={{ flexWrap: 'wrap' }}>
                <button
                  type="button"
                  className="pill"
                  disabled={action.busy}
                  aria-pressed={!run.run_override?.tier_id}
                  onClick={() => void action.run(() => onChangeRunTier(null))}
                >
                  沿用默认配置
                </button>
                {(Object.keys(TIER_NAMES) as ProfileTierId[]).map((id) => (
                  <button
                    key={id}
                    type="button"
                    className="pill"
                    disabled={action.busy}
                    aria-pressed={run.run_override?.tier_id === id}
                    onClick={() => void action.run(() => onChangeRunTier(id))}
                  >
                    {humanizeTier(id)}
                  </button>
                ))}
              </div>
            </div>
          </div>
        ) : (
          <small>{run ? '正在读取配置信息' : '模型由当前对话框选定'}</small>
        ))}
      {(action.error || bindingError) && (
        <small role="alert">{action.error || bindingError}</small>
      )}
    </div>
  );
}
