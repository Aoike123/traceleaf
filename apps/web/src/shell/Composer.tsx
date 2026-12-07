/**
 * Unified Meridian Composer shared across Code Studio & Video Assistant:
 * Bottom quick-switch capsules:
 * - `[ + ]` sequential queue / attachment toggle
 * - `[ 组合配置 Hub ▾ ]` thread ComboHub + `'matrix'`/`'pinned'` + "设为该员工默认" + substitute badge
 * - `[ 主控引擎 · 模型 ▾ ]` live `switchTrack` across `自适应轮转 / API / Codex / DSH / Gemini / ACP`
 *   + dynamic `supported_models` + write-tool retry-lock indicator
 * - `[ 强度 / 模式 ▾ ]` `EFFORT_LADDER` (`low..max`) + `execution_baseline`
 */
import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from 'react';
import { useEscapeLayer } from '../app/contexts/ShellNavigationContext.tsx';
import {
  EFFORT_LADDER,
  resolveComposerTrackSwitch,
  type ComposerTrackModeId,
} from '../app/hooks/trackResolution.ts';
import { useOptionalWorkbench } from '../app/WorkbenchContext.tsx';
import type {
  CliBackend,
  ExecutionBaseline,
  ExecutionTrack,
  UsagePriority,
} from '../contracts/os.ts';
import { formatBridgeError } from '../lib/bridge.ts';
import {
  humanizeEffort,
  humanizeExecutionBaseline,
  humanizePoolId,
} from '../lib/humanize.ts';
import {
  ChevronIcon,
  CloseIcon,
  HubIcon,
  PlusIcon,
  SendArrowIcon,
} from './Icons.tsx';

export interface ComposerQueueItem {
  id: string;
  text: string;
  status?: 'queued' | 'dispatching' | 'failed';
  error?: string;
}

export type ComposerSendResult = void | boolean | { ok: boolean; error?: string };

export interface ComposerProps {
  placeholder: string;
  draftKey?: string;
  queue: ComposerQueueItem[];
  model: string;
  effort: string;
  modelOptions?: string[];
  effortOptions?: string[];
  onSend: (text: string) => ComposerSendResult | Promise<ComposerSendResult>;
  sendDisabled?: boolean;
  boundRouteLabel?: string;
  browserTrigger?: ReactNode;
  writeToolLocked?: boolean;
  threadId?: string | null;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onRetryQueueHead?: () => void;
  onChangeModel: (value: string) => void;
  onChangeEffort: (value: string) => void;
}

type QuickPopoverId = 'hub' | 'track' | 'effort' | null;

const TRACK_MODES: Array<{
  id: 'adaptive' | 'native' | 'codex' | 'dsh' | 'gemini' | 'acp';
  label: string;
}> = [
  { id: 'adaptive', label: '自适应轮转' },
  { id: 'native', label: 'API 接口' },
  { id: 'codex', label: 'Codex' },
  { id: 'dsh', label: 'DSH' },
  { id: 'gemini', label: 'Gemini' },
  { id: 'acp', label: 'ACP 代理' },
];

function inferActiveTrackMode(
  track: ExecutionTrack | undefined,
): 'adaptive' | 'native' | 'codex' | 'dsh' | 'gemini' | 'acp' {
  if (!track || track.track === 'adaptive') return 'adaptive';
  if (track.track === 'native') return 'native';
  if (track.backend === 'dsh') return 'dsh';
  if (track.backend === 'gemini') return 'gemini';
  if (track.backend === 'acp') return 'acp';
  return 'codex';
}

export function Composer({
  placeholder,
  draftKey = 'meridian:composer-draft',
  queue,
  model,
  effort,
  modelOptions: modelOptionsProp,
  effortOptions: effortOptionsProp,
  onSend,
  sendDisabled,
  boundRouteLabel,
  browserTrigger,
  writeToolLocked = false,
  threadId: threadIdProp,
  onAddQueue,
  onRemoveQueue,
  onRetryQueueHead,
  onChangeModel,
  onChangeEffort,
}: ComposerProps) {
  const wb = useOptionalWorkbench();
  const [text, setText] = useState(() => {
    try {
      return sessionStorage.getItem(draftKey) ?? '';
    } catch {
      return '';
    }
  });
  const [queueDraft, setQueueDraft] = useState('');
  const [queueOpen, setQueueOpen] = useState(false);
  const [openPopover, setOpenPopover] = useState<QuickPopoverId>(null);
  const [renderedPopover, setRenderedPopover] = useState<QuickPopoverId>(null);
  const [closingPopover, setClosingPopover] = useState<QuickPopoverId>(null);
  const [persistEmployeeDefault, setPersistEmployeeDefault] = useState(false);
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState('');
  const [trackError, setTrackError] = useState('');
  const inFlight = useRef(false);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const barRef = useRef<HTMLDivElement | null>(null);
  const hubBtnRef = useRef<HTMLButtonElement | null>(null);
  const trackBtnRef = useRef<HTMLButtonElement | null>(null);
  const effortBtnRef = useRef<HTMLButtonElement | null>(null);
  const baseId = useId();
  const queuePanelId = `${baseId}-queue`;
  const hubPopoverId = `${baseId}-hub`;
  const trackPopoverId = `${baseId}-track`;
  const effortPopoverId = `${baseId}-effort`;

  const thread = useMemo(
    () =>
      threadIdProp
        ? wb?.threads.find((t) => t.id === threadIdProp) ?? wb?.activeThread ?? null
        : wb?.activeThread ?? null,
    [threadIdProp, wb?.activeThread, wb?.threads],
  );
  const cascade = wb?.activeCascade;
  const comboHubs = wb?.comboHubs ?? [];
  const endpoints = wb?.endpoints ?? [];
  const modelOptions = useMemo(() => {
    const base = modelOptionsProp && modelOptionsProp.length > 0
      ? modelOptionsProp
      : wb?.availableModels ?? [];
    if (model && !base.includes(model)) return [model, ...base];
    return base;
  }, [model, modelOptionsProp, wb?.availableModels]);
  const effortOptions = useMemo(
    () => (effortOptionsProp && effortOptionsProp.length > 0 ? effortOptionsProp : [...EFFORT_LADDER]),
    [effortOptionsProp],
  );

  useEffect(() => {
    const reduced =
      typeof window !== 'undefined' &&
      window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
    if (openPopover !== null) {
      setRenderedPopover(openPopover);
      setClosingPopover(null);
      return;
    }
    if (renderedPopover === null) return;
    if (reduced) {
      setClosingPopover(null);
      setRenderedPopover(null);
      return;
    }
    setClosingPopover(renderedPopover);
    const timer = window.setTimeout(() => {
      setClosingPopover(null);
      setRenderedPopover(null);
    }, 130);
    return () => window.clearTimeout(timer);
  }, [openPopover, renderedPopover]);

  useEscapeLayer(2, openPopover !== null, () => {
    const active = openPopover;
    setOpenPopover(null);
    requestAnimationFrame(() => {
      if (active === 'hub') hubBtnRef.current?.focus();
      else if (active === 'track') trackBtnRef.current?.focus();
      else if (active === 'effort') effortBtnRef.current?.focus();
    });
    return true;
  });

  useEffect(() => {
    if (!openPopover) return;
    const onPointerDown = (e: PointerEvent) => {
      if (barRef.current && e.target instanceof Node && !barRef.current.contains(e.target)) {
        setOpenPopover(null);
      }
    };
    window.addEventListener('pointerdown', onPointerDown);
    return () => window.removeEventListener('pointerdown', onPointerDown);
  }, [openPopover]);

  useEffect(() => {
    try {
      setText(sessionStorage.getItem(draftKey) ?? '');
    } catch {
      setText('');
    }
    setSendError('');
  }, [draftKey]);

  useEffect(() => {
    try {
      if (text) sessionStorage.setItem(draftKey, text);
      else sessionStorage.removeItem(draftKey);
    } catch {
      // ignore storage failure
    }
  }, [draftKey, text]);

  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(el.scrollHeight, 168)}px`;
  }, [text]);

  const submit = async () => {
    const trimmed = text.trim();
    if (!trimmed || sendDisabled || inFlight.current) return;
    inFlight.current = true;
    setSending(true);
    setSendError('');
    try {
      const result = await onSend(trimmed);
      const ok = typeof result === 'object' && result !== null ? result.ok : result !== false;
      if (!ok) {
        const errorText =
          typeof result === 'object' && result !== null && result.error
            ? result.error
            : '指令未能送达，草稿已保留';
        setSendError(errorText);
      } else {
        setText((draft) => (draft.trim() === trimmed ? '' : draft));
      }
    } catch (error) {
      setSendError(error instanceof Error ? error.message : String(error));
    } finally {
      inFlight.current = false;
      setSending(false);
    }
  };

  const submitQueue = () => {
    const trimmed = queueDraft.trim();
    if (!trimmed) return;
    onAddQueue(trimmed);
    setQueueDraft('');
  };

  const activeHub = cascade?.activeHub ?? null;
  const effectiveTrackForMode: ExecutionTrack | undefined =
    thread?.track ??
    (wb?.preferredTrackMode
      ? wb.preferredTrackMode.mode === 'native'
        ? { track: 'native', pool_id: '', model: '', reasoning_effort: null }
        : wb.preferredTrackMode.mode === 'external_cli'
          ? {
              track: 'external_cli',
              backend: wb.preferredTrackMode.backend ?? 'codex',
              pool_id: '',
              model: null,
              reasoning_effort: null,
            }
          : { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null }
      : cascade?.effectiveTrack);
  const activeMode = inferActiveTrackMode(effectiveTrackForMode);
  const activeModeLabel =
    TRACK_MODES.find((m) => m.id === activeMode)?.label ?? '自适应轮转';
  const effectiveModelLabel =
    model ||
    (cascade?.effectiveTrack.track === 'native'
      ? cascade.effectiveTrack.model
      : cascade?.effectiveTrack.model) ||
    modelOptions[0] ||
    '自动匹配';
  const usagePriority: UsagePriority = cascade?.effectiveUsagePriority ?? { mode: 'matrix' };
  const dialoguePools = useMemo(() => {
    const seen = new Set<string>();
    const out: string[] = [];
    for (const ep of endpoints) {
      if (ep.endpoint_kind.kind === 'media_driver' || seen.has(ep.pool_id)) continue;
      seen.add(ep.pool_id);
      out.push(ep.pool_id);
    }
    return out;
  }, [endpoints]);

  const handleSelectComboHub = async (
    hubId: string,
    nextPriority: UsagePriority = usagePriority,
    pinnedPoolId?: string | null,
  ) => {
    setTrackError('');
    const targetThreadId = thread?.id;
    const persistEmpId =
      persistEmployeeDefault && wb?.activeEmployee ? wb.activeEmployee.id : null;
    try {
      if (targetThreadId && wb?.actions.handleSwitchThreadComboHub) {
        await wb.actions.handleSwitchThreadComboHub(
          targetThreadId,
          hubId,
          persistEmpId,
          nextPriority,
          pinnedPoolId ?? (nextPriority.mode === 'pinned' ? nextPriority.pool_id : null),
        );
      } else if (persistEmpId && wb?.actions.handleSetEmployeeMethodHub) {
        await wb.actions.handleSetEmployeeMethodHub(
          persistEmpId,
          wb.activeEmployee?.method_id ?? null,
          hubId,
        );
      }
    } catch (err) {
      setTrackError(formatBridgeError(err));
    }
  };

  const handleSwitchTrackMode = async (
    nextMode: ComposerTrackModeId,
    nextModel: string = effectiveModelLabel,
  ) => {
    setTrackError('');
    if (!wb) {
      if (nextModel && nextModel !== '自动匹配') onChangeModel(nextModel);
      return;
    }
    const roleId =
      thread?.role_id ??
      wb.activeEmployee?.role_id ??
      (wb.space === 'video' ? 'video_director' : 'rust_architect');
    const studioId = thread?.studio_id ?? (wb.space === 'video' ? 'video' : 'code');
    const resolved = resolveComposerTrackSwitch({
      modeId: nextMode,
      endpoints,
      roleRoutes: wb.roleRoutes ?? [],
      roleId,
      studioId,
      requestedModel: nextModel === '自动匹配' ? null : nextModel,
      requestedEffort: effort || null,
      explicitPoolId: cascade?.effectivePinnedPoolId,
      fallbackPoolIds:
        cascade?.activeHub?.primary_track?.track === 'adaptive'
          ? cascade.activeHub.primary_track.pool_chain
          : undefined,
    });

    if (!resolved.ok) {
      setTrackError(resolved.error);
      return;
    }

    const chosenModel =
      resolved.resolvedModel && resolved.resolvedModel !== '自动匹配'
        ? resolved.resolvedModel
        : nextModel && nextModel !== '自动匹配'
          ? nextModel
          : '';
    if (chosenModel) {
      onChangeModel(chosenModel);
    }
    if (resolved.clampedEffort.clamped && resolved.clampedEffort.clampedTo) {
      onChangeEffort(resolved.clampedEffort.clampedTo);
    }

    wb.setPreferredTrackMode(
      nextMode === 'adaptive'
        ? { mode: 'adaptive', backend: null }
        : nextMode === 'native'
          ? { mode: 'native', backend: null }
          : { mode: 'external_cli', backend: nextMode as CliBackend },
    );

    if (!thread?.id || !wb.actions.handleSwitchTrack) {
      return;
    }
    try {
      await wb.actions.handleSwitchTrack(thread.id, resolved.track);
    } catch (err) {
      setTrackError(formatBridgeError(err));
    }
  };

  const handleSelectEffort = async (nextEffort: string) => {
    setTrackError('');
    if (!wb) {
      onChangeEffort(nextEffort);
      return;
    }
    const roleId =
      thread?.role_id ??
      wb.activeEmployee?.role_id ??
      (wb.space === 'video' ? 'video_director' : 'rust_architect');
    const studioId = thread?.studio_id ?? (wb.space === 'video' ? 'video' : 'code');
    const resolved = resolveComposerTrackSwitch({
      modeId: activeMode,
      endpoints,
      roleRoutes: wb.roleRoutes ?? [],
      roleId,
      studioId,
      requestedModel: effectiveModelLabel === '自动匹配' ? null : effectiveModelLabel,
      requestedEffort: nextEffort,
      explicitPoolId: cascade?.effectivePinnedPoolId,
      fallbackPoolIds:
        cascade?.activeHub?.primary_track?.track === 'adaptive'
          ? cascade.activeHub.primary_track.pool_chain
          : undefined,
    });

    if (!resolved.ok) {
      onChangeEffort(nextEffort);
      if (thread?.id) {
        setTrackError(resolved.error);
      }
      return;
    }

    onChangeEffort(resolved.clampedEffort.effort ?? nextEffort);
    wb.setPreferredTrackMode(
      activeMode === 'adaptive'
        ? { mode: 'adaptive', backend: null }
        : activeMode === 'native'
          ? { mode: 'native', backend: null }
          : { mode: 'external_cli', backend: activeMode as CliBackend },
    );

    if (!thread?.id || !wb.actions.handleSwitchTrack) {
      return;
    }
    try {
      await wb.actions.handleSwitchTrack(thread.id, resolved.track);
    } catch (err) {
      setTrackError(formatBridgeError(err));
    }
  };

  return (
    <div className="composer" ref={barRef}>
      {queue.length > 0 && (
        <div className="composer-queue">
          <div className="composer-queue-banner">
            <span>
              <i
                className={`sdot ${queue[0]?.status === 'failed' ? 'is-crit' : 'is-ok'}`}
                aria-hidden="true"
                style={{ marginRight: 6 }}
              />
              {queue[0]?.status === 'failed'
                ? `队首发送失败（保留在队首，共 ${queue.length} 条）`
                : queue[0]?.status === 'dispatching'
                  ? `正在派发队首待办（共 ${queue.length} 条）`
                  : `顺序待办队列（当前轮结束后逐条发送，共 ${queue.length} 条）`}
            </span>
          </div>
          {queue.map((item, idx) => (
            <div className="composer-queue-row" key={item.id}>
              <span className="composer-queue-index num">
                #{idx + 1}
              </span>
              <span className="ellipsis" style={{ flex: 1 }}>
                {item.text}
                {idx === 0 && item.status === 'failed' && item.error && (
                  <span style={{ color: 'var(--crit-soft)', marginLeft: 8 }}>
                    · {item.error}
                  </span>
                )}
              </span>
              {idx === 0 && item.status === 'failed' && onRetryQueueHead && (
                <button
                  type="button"
                  className="btn-inst is-compact"
                  onClick={onRetryQueueHead}
                >
                  重试
                </button>
              )}
              <button
                type="button"
                className="icon-btn"
                onClick={() => onRemoveQueue(item.id)}
                title="移出待办"
                aria-label="移出待办"
              >
                <CloseIcon />
              </button>
            </div>
          ))}
        </div>
      )}

      {queueOpen && (
        <div id={queuePanelId} className="composer-queue-add">
          <span className="composer-queue-label">
            新增
          </span>
          <input
            type="text"
            value={queueDraft}
            placeholder="添加到下一步待办…"
            onChange={(e) => setQueueDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                e.preventDefault();
                submitQueue();
              }
            }}
          />
          <button
            type="button"
            className="btn-inst is-compact"
            onClick={submitQueue}
          >
            加入
          </button>
        </div>
      )}

      <textarea
        ref={textareaRef}
        className="composer-input"
        rows={1}
        value={text}
        placeholder={placeholder}
        aria-label={placeholder}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            void submit();
          }
        }}
      />

      {sendError && (
        <div role="alert" className="composer-error-banner">
          <span className="ellipsis">{sendError}</span>
          <div className="action-row" style={{ flex: 'none' }}>
            <button type="button" className="btn-inst is-compact" onClick={() => void submit()}>
              重试
            </button>
            <button type="button" className="btn-ghost is-compact" onClick={() => setSendError('')}>
              忽略
            </button>
          </div>
        </div>
      )}

      {trackError && (
        <div role="alert" className="composer-error-banner">
          <span className="ellipsis">{trackError}</span>
          <button type="button" className="btn-ghost is-compact" onClick={() => setTrackError('')}>
            忽略
          </button>
        </div>
      )}

      <div className="composer-bar">
        <div className="composer-tools">
          <button
            type="button"
            className={`quick-trigger is-icon-only ${queueOpen ? 'is-open' : ''}`}
            onClick={() => setQueueOpen((v) => !v)}
            title="添加到下一步待办"
            aria-label="添加到下一步待办"
            aria-expanded={queueOpen}
            aria-controls={queueOpen ? queuePanelId : undefined}
          >
            <PlusIcon />
          </button>

          {/* Capsule 1: ComboHub quick-switch */}
          <div className="composer-capsule-wrap">
            <button
              ref={hubBtnRef}
              type="button"
              className={`quick-trigger ${openPopover === 'hub' ? 'is-open' : ''}`}
              aria-expanded={openPopover === 'hub'}
              aria-controls={renderedPopover === 'hub' ? hubPopoverId : undefined}
              onClick={() => setOpenPopover((p) => (p === 'hub' ? null : 'hub'))}
              title="切换当前对话组合配置"
            >
              <HubIcon size={12} />
              <span className="ellipsis composer-caps-hub">
                {activeHub?.name ?? '默认组合'}
              </span>
              {cascade?.substitutedFrom && (
                <span className="attribution-pill">↪ 替补</span>
              )}
              {cascade?.context.missing_combo_hub && (
                <span className="sdot is-warn" title="原组合配置已移除，已回退默认组合" />
              )}
              <ChevronIcon size={10} />
            </button>

            {renderedPopover === 'hub' && (
              <div
                id={hubPopoverId}
                className="composer-popover"
                data-state={closingPopover === 'hub' ? 'closing' : 'open'}
                aria-hidden={closingPopover === 'hub' ? true : undefined}
                role="dialog"
                aria-label="组合配置快速切换"
              >
                <div className="composer-popover-head">
                  <strong>组合配置 Hub</strong>
                  <label className="composer-check">
                    <input
                      type="checkbox"
                      checked={persistEmployeeDefault}
                      onChange={(e) => setPersistEmployeeDefault(e.target.checked)}
                    />
                    <span>设为该员工默认</span>
                  </label>
                </div>

                {cascade?.context.missing_combo_hub && (
                  <div className="composer-notice">
                    原组合配置已不存在，当前已安全回退
                  </div>
                )}

                <div className="composer-popover-list">
                  {comboHubs.length === 0 ? (
                    <div className="composer-popover-empty">
                      暂无组合配置，请在左侧“做法与模型组合 Hub”创建
                    </div>
                  ) : (
                    comboHubs.map((hub) => {
                      const selected = activeHub?.id === hub.id;
                      return (
                        <button
                          key={hub.id}
                          type="button"
                          className={`composer-popover-item ${selected ? 'is-active' : ''}`}
                          onClick={() => {
                            void handleSelectComboHub(hub.id);
                            setOpenPopover(null);
                          }}
                        >
                          <span className="ellipsis">{hub.name}</span>
                          {selected && <span className="dim">当前</span>}
                        </button>
                      );
                    })
                  )}
                </div>

                <div className="composer-popover-sec">
                  <span className="composer-popover-sec-label">调度方式</span>
                  <div className="seg-pills">
                    <button
                      type="button"
                      className="btn-inst is-compact"
                      aria-pressed={usagePriority.mode === 'matrix'}
                      onClick={() => {
                        if (activeHub) void handleSelectComboHub(activeHub.id, { mode: 'matrix' }, null);
                      }}
                    >
                      智能矩阵轮转
                    </button>
                    <button
                      type="button"
                      className="btn-inst is-compact"
                      aria-pressed={usagePriority.mode === 'pinned'}
                      onClick={() => {
                        const firstPool = dialoguePools[0];
                        if (activeHub && firstPool) {
                          void handleSelectComboHub(
                            activeHub.id,
                            { mode: 'pinned', pool_id: firstPool },
                            firstPool,
                          );
                        }
                      }}
                    >
                      指定算力池
                    </button>
                  </div>
                  {usagePriority.mode === 'pinned' && dialoguePools.length > 0 && activeHub && (
                    <div className="seg-pills" style={{ marginTop: 6 }}>
                      {dialoguePools.map((poolId) => (
                        <button
                          key={poolId}
                          type="button"
                          className="btn-ghost is-compact"
                          aria-pressed={usagePriority.pool_id === poolId}
                          onClick={() =>
                            void handleSelectComboHub(
                              activeHub.id,
                              { mode: 'pinned', pool_id: poolId },
                              poolId,
                            )
                          }
                        >
                          {humanizePoolId(poolId)}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              </div>
            )}
          </div>

          {/* Capsule 2: Main Engine / Track & Model quick-switch */}
          <div className="composer-capsule-wrap">
            {boundRouteLabel ? (
              <span className="attribution-pill">{boundRouteLabel}</span>
            ) : (
              <button
                ref={trackBtnRef}
                type="button"
                className={`quick-trigger ${openPopover === 'track' ? 'is-open' : ''}`}
                aria-expanded={openPopover === 'track'}
                aria-controls={renderedPopover === 'track' ? trackPopoverId : undefined}
                onClick={() => setOpenPopover((p) => (p === 'track' ? null : 'track'))}
                title="切换主控引擎与模型"
              >
                <span className="ellipsis composer-caps-track">
                  {activeModeLabel} · {effectiveModelLabel}
                </span>
                {writeToolLocked && (
                  <span className="attribution-pill" title="已执行写入工具，本轮失败仅允许同轨重跑">
                    锁轨
                  </span>
                )}
                <ChevronIcon size={10} />
              </button>
            )}

            {renderedPopover === 'track' && !boundRouteLabel && (
              <div
                id={trackPopoverId}
                className="composer-popover"
                data-state={closingPopover === 'track' ? 'closing' : 'open'}
                aria-hidden={closingPopover === 'track' ? true : undefined}
                role="dialog"
                aria-label="主控引擎与模型"
              >
                <div className="composer-popover-head">
                  <strong>主控引擎与模型</strong>
                  {writeToolLocked && (
                    <span className="attribution-pill">写工具锁：仅允许重跑</span>
                  )}
                </div>

                <div className="composer-popover-sec">
                  <span className="composer-popover-sec-label">执行轨道</span>
                  <div className="seg-pills">
                    {TRACK_MODES.map((m) => (
                      <button
                        key={m.id}
                        type="button"
                        disabled={writeToolLocked && m.id !== activeMode}
                        className="btn-inst is-compact"
                        aria-pressed={activeMode === m.id}
                        onClick={() => void handleSwitchTrackMode(m.id, effectiveModelLabel)}
                      >
                        {m.label}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="composer-popover-list">
                  {modelOptions.length === 0 ? (
                    <div className="composer-popover-empty">
                      尚未探测到可用模型，请在“引擎接入”添加服务
                    </div>
                  ) : (
                    modelOptions.map((m) => (
                      <button
                        key={m}
                        type="button"
                        className={`composer-popover-item ${effectiveModelLabel === m ? 'is-active' : ''}`}
                        onClick={() => {
                          void handleSwitchTrackMode(activeMode, m);
                          setOpenPopover(null);
                        }}
                      >
                        <span className="mono ellipsis">{m}</span>
                        {effectiveModelLabel === m && <span className="dim">当前</span>}
                      </button>
                    ))
                  )}
                </div>
              </div>
            )}
          </div>

          {/* Capsule 3: Reasoning Effort & Execution Baseline */}
          <div className="composer-capsule-wrap">
            <button
              ref={effortBtnRef}
              type="button"
              className={`quick-trigger ${openPopover === 'effort' ? 'is-open' : ''}`}
              aria-expanded={openPopover === 'effort'}
              aria-controls={renderedPopover === 'effort' ? effortPopoverId : undefined}
              onClick={() => setOpenPopover((p) => (p === 'effort' ? null : 'effort'))}
              title="调整思考强度与执行基线"
            >
              <span>
                {humanizeEffort(effort)} · {humanizeExecutionBaseline(wb?.executionBaseline ?? 'risk_tested')}
              </span>
              <ChevronIcon size={10} />
            </button>

            {renderedPopover === 'effort' && (
              <div
                id={effortPopoverId}
                className="composer-popover"
                data-state={closingPopover === 'effort' ? 'closing' : 'open'}
                aria-hidden={closingPopover === 'effort' ? true : undefined}
                role="dialog"
                aria-label="思考强度与执行基线"
              >
                <div className="composer-popover-head">
                  <strong>思考强度</strong>
                  {cascade?.context.clamped_effort && (
                    <span className="attribution-pill">已按上限钳位</span>
                  )}
                </div>
                <div className="seg-pills">
                  {effortOptions.map((lv) => (
                    <button
                      key={lv}
                      type="button"
                      className="btn-inst is-compact"
                      aria-pressed={effort === lv}
                      onClick={() => void handleSelectEffort(lv)}
                    >
                      {humanizeEffort(lv)}
                    </button>
                  ))}
                </div>

                {wb && (
                  <div className="composer-popover-sec" style={{ marginTop: 8 }}>
                    <span className="composer-popover-sec-label">执行基线</span>
                    <div className="seg-pills">
                      {(['lean', 'risk_tested', 'custom'] as ExecutionBaseline[]).map((modeId) => (
                        <button
                          key={modeId}
                          type="button"
                          className="btn-inst is-compact"
                          aria-pressed={wb.executionBaseline === modeId}
                          onClick={() => wb.setExecutionBaseline(modeId)}
                        >
                          {humanizeExecutionBaseline(modeId)}
                        </button>
                      ))}
                    </div>
                  </div>
                )}
              </div>
            )}
          </div>

          {browserTrigger}
        </div>

        <div className="composer-send-group">
          <span className="composer-hint">Enter 发送</span>
          <button
            type="button"
            className="btn-ink composer-send"
            onClick={() => void submit()}
            title="发送"
            aria-label="发送"
            disabled={!text.trim() || sendDisabled || sending}
          >
            <SendArrowIcon />
          </button>
        </div>
      </div>
    </div>
  );
}
