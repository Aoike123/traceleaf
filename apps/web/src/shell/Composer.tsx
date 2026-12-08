/**
 * Unified Meridian Composer shared across Code Studio & Video Assistant:
 * Bottom quick-switch capsules:
 * - `[ + ]` sequential queue / attachment toggle
 * - `[ 组合配置 Hub ▾ ]` thread ComboHub + `'matrix'`/`'pinned'` + "设为该员工默认" + substitute badge
 * - `[ 主控引擎 · 模型 ▾ ]` live `switchTrack` across `自适应轮转 / API / Codex / DSH / Gemini / ACP`
 *   + dynamic `supported_models` + write-tool retry-lock indicator
 * - `[ 强度 / 模式 ▾ ]` `EFFORT_LADDER` + secondary `execution_baseline`
 *
 * Step C-2 enhancements:
 * - Explicit source badges (`会话热覆盖` / `员工默认` / `做法推荐` / `全局`) + `恢复继承`
 * - Pending preview badge on uncreated threads
 * - React Portal + viewport collision flip/clamp positioning (never clipped in narrow rails)
 * - Rollback + inline error message on IPC failure
 */
import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { createPortal } from 'react-dom';
import { useEscapeLayer, useOptionalShellNavigation } from '../app/contexts/ShellNavigationContext.tsx';
import {
  EFFORT_LADDER,
  resolveComposerTrackSwitch,
  resolveConfigCascade,
  type ComposerTrackModeId,
} from '../app/hooks/trackResolution.ts';
import {
  buildComposerDraftKey,
  computeComposerPopoverPosition,
  deriveComposerPillMeta,
  formatCascadeSourceLabel,
  inferActiveTrackMode,
  resolveRetryDispatch,
  summarizeComposerQueue,
  type CascadeSourceKind,
  type ComposerPillMeta,
  type ComposerQueueSummary,
  type ComposerSendIntent,
  type ComputedPopoverPosition,
  type PinnedSendFailure,
  type PopoverAnchorRect,
} from './composerMeta.ts';
import { useOptionalWorkbench } from '../app/WorkbenchContext.tsx';
import type {
  CliBackend,
  ExecutionBaseline,
  ExecutionTrack,
  StudioId,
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
import {
  restoreFocusIfScoped,
  shouldCommitExitCleanup,
  syncInertState,
} from './popoverFocus.ts';
import { getOrCreateDarkroomPortalRoot } from './shellTelemetryHelpers.ts';

export interface ComposerQueueItem {
  id: string;
  text: string;
  status?: 'queued' | 'dispatching' | 'failed';
  error?: string;
  threadId?: string | null;
  workspaceId?: string | null;
  employeeId?: string | null;
  studioId?: StudioId;
  roleId?: string | null;
  isolationRef?: string | null;
}

export type ComposerSendResult = void | boolean | { ok: boolean; error?: string };

export interface ComposerProps {
  placeholder: string;
  draftKey?: string;
  targetLabel?: string;
  queue: ComposerQueueItem[];
  model: string;
  effort: string;
  modelOptions?: string[];
  effortOptions?: string[];
  onSend: (text: string) => ComposerSendResult | Promise<ComposerSendResult>;
  sendIntent?: ComposerSendIntent;
  sendDisabled?: boolean;
  boundRouteLabel?: string;
  browserTrigger?: ReactNode;
  writeToolLocked?: boolean;
  threadId?: string | null;
  narrowRail?: boolean;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onRetryQueueHead?: () => void;
  onDispatchQueueHead?: () => void;
  onChangeModel: (value: string) => void;
  onChangeEffort: (value: string) => void;
}

type QuickPopoverId = 'hub' | 'track' | 'effort' | null;

export {
  buildComposerDraftKey,
  computeComposerPopoverPosition,
  deriveComposerPillMeta,
  formatCascadeSourceLabel,
  inferActiveTrackMode,
  summarizeComposerQueue,
  type CascadeSourceKind,
  type ComposerPillMeta,
  type ComposerQueueSummary,
  type ComputedPopoverPosition,
  type PopoverAnchorRect,
};

const TRACK_MODES: Array<{
  id: 'adaptive' | 'native' | 'codex' | 'dsh' | 'gemini' | 'acp';
  label: string;
  labelEn: string;
}> = [
  { id: 'adaptive', label: '自适应轮转', labelEn: 'Adaptive' },
  { id: 'native', label: 'API 接口', labelEn: 'API' },
  { id: 'codex', label: 'Codex', labelEn: 'Codex' },
  { id: 'dsh', label: 'DSH', labelEn: 'DSH' },
  { id: 'gemini', label: 'Gemini', labelEn: 'Gemini' },
  { id: 'acp', label: 'ACP 代理', labelEn: 'ACP Agent' },
];

export function Composer({
  placeholder,
  draftKey = 'meridian:composer-draft',
  targetLabel,
  queue,
  model,
  effort,
  modelOptions: modelOptionsProp,
  effortOptions: effortOptionsProp,
  onSend,
  sendIntent = 'send',
  sendDisabled,
  boundRouteLabel,
  browserTrigger,
  writeToolLocked = false,
  threadId: threadIdProp,
  narrowRail = false,
  onAddQueue,
  onRemoveQueue,
  onRetryQueueHead,
  onDispatchQueueHead,
  onChangeModel,
  onChangeEffort,
}: ComposerProps) {
  const wb = useOptionalWorkbench();
  const shellNav = useOptionalShellNavigation();
  const isEn = (shellNav?.lang ?? wb?.lang) === 'en';
  const [text, setText] = useState(() => {
    try {
      return sessionStorage.getItem(draftKey) ?? '';
    } catch {
      return '';
    }
  });
  const [queueDraft, setQueueDraft] = useState('');
  const [queueOpen, setQueueOpen] = useState(false);
  const [queueListExpanded, setQueueListExpanded] = useState(false);
  const [secondaryConfigsOpen, setSecondaryConfigsOpen] = useState(false);
  const [openPopover, setOpenPopover] = useState<QuickPopoverId>(null);
  const [exitingPopover, setExitingPopover] = useState<QuickPopoverId>(null);
  const popoverTokenRef = useRef(0);
  const prevOpenPopoverRef = useRef<QuickPopoverId>(null);
  const popoverExitTimerRef = useRef<number | null>(null);

  if (openPopover !== prevOpenPopoverRef.current) {
    if (openPopover !== null) {
      popoverTokenRef.current += 1;
      if (popoverExitTimerRef.current !== null && typeof window !== 'undefined') {
        window.clearTimeout(popoverExitTimerRef.current);
        popoverExitTimerRef.current = null;
      }
    }
    prevOpenPopoverRef.current = openPopover;
  }

  const reducedMotion =
    typeof window !== 'undefined' &&
    Boolean(window.matchMedia?.('(prefers-reduced-motion: reduce)').matches);
  const renderedPopover: QuickPopoverId =
    openPopover !== null ? openPopover : !reducedMotion ? exitingPopover : null;
  const isClosingPopover = openPopover === null && renderedPopover !== null;
  const [persistEmployeeDefault, setPersistEmployeeDefault] = useState(false);
  const [sending, setSending] = useState(false);
  const [sendErrorByKey, setSendErrorByKey] = useState<Record<string, string>>({});
  const [failedRetryByKey, setFailedRetryByKey] = useState<
    Record<string, PinnedSendFailure<ComposerSendResult>>
  >({});
  const [crossSessionConfirmedKey, setCrossSessionConfirmedKey] = useState<string | null>(null);
  const sendError = sendErrorByKey[draftKey] ?? '';
  const failedRetry = failedRetryByKey[draftKey] ?? null;
  const setSendError = useCallback(
    (msg: string) => {
      setSendErrorByKey((prev) => {
        if (!msg) {
          if (!(draftKey in prev)) return prev;
          const next = { ...prev };
          delete next[draftKey];
          return next;
        }
        return { ...prev, [draftKey]: msg };
      });
    },
    [draftKey],
  );
  const setFailedRetry = useCallback(
    (nextRetry: PinnedSendFailure<ComposerSendResult> | null) => {
      setFailedRetryByKey((prev) => {
        if (!nextRetry) {
          if (!(draftKey in prev)) return prev;
          const next = { ...prev };
          delete next[draftKey];
          return next;
        }
        return { ...prev, [draftKey]: nextRetry };
      });
    },
    [draftKey],
  );
  const [trackError, setTrackError] = useState('');
  const [popoverPos, setPopoverPos] = useState<ComputedPopoverPosition | null>(null);
  const inFlight = useRef(false);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const barRef = useRef<HTMLDivElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const hubBtnRef = useRef<HTMLButtonElement | null>(null);
  const trackBtnRef = useRef<HTMLButtonElement | null>(null);
  const effortBtnRef = useRef<HTMLButtonElement | null>(null);
  const baseId = useId();
  const queuePanelId = `${baseId}-queue`;
  const secondaryConfigsId = `${baseId}-sec-configs`;
  const hubPopoverId = `${baseId}-hub`;
  const trackPopoverId = `${baseId}-track`;
  const effortPopoverId = `${baseId}-effort`;

  const thread = useMemo(
    () =>
      threadIdProp
        ? wb?.threads.find((t) => t.id === threadIdProp) ?? null
        : wb?.activeThread ?? null,
    [threadIdProp, wb?.activeThread, wb?.threads],
  );
  const cascade = useMemo(() => {
    if (!wb) return null;
    if (!thread || thread.id === wb.activeThread?.id) {
      return wb.activeCascade;
    }
    return resolveConfigCascade({
      thread,
      employee: wb.activeEmployee,
      methodId: wb.activeEmployee?.method_id ?? wb.derived.currentRun?.method_id ?? null,
      projectMethodId: wb.projectMethodId,
      comboHubs: wb.comboHubs,
      methodComboBindings: wb.methodComboBindings,
      endpoints: wb.endpoints,
      roleRoutes: wb.roleRoutes,
      globalExecutionBaseline: wb.executionBaseline,
      requestedModel: model || null,
      requestedEffort: effort,
    });
  }, [effort, model, thread, wb]);
  const inheritedCascade = wb?.inheritedCascade ?? cascade;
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

  const pillMeta = useMemo(
    () =>
      deriveComposerPillMeta({
        thread,
        activeCascade: cascade,
        inheritedCascade,
        model,
        effort,
        preferredTrackMode: wb?.preferredTrackMode ?? null,
        pendingComboHubId: wb?.pendingComboHubId ?? null,
        pendingUsagePriority: wb?.pendingUsagePriority ?? null,
      }),
    [
      cascade,
      effort,
      inheritedCascade,
      model,
      thread,
      wb?.pendingComboHubId,
      wb?.pendingUsagePriority,
      wb?.preferredTrackMode,
    ],
  );

  const getAnchorButton = useCallback((id: QuickPopoverId) => {
    if (id === 'hub') return hubBtnRef.current;
    if (id === 'track') return trackBtnRef.current;
    if (id === 'effort') return effortBtnRef.current;
    return null;
  }, []);

  const updatePopoverPosition = useCallback(() => {
    if (!renderedPopover || typeof window === 'undefined') return;
    const anchorEl = getAnchorButton(renderedPopover);
    if (!anchorEl) return;
    const rect = anchorEl.getBoundingClientRect();
    const measuredH = popoverRef.current?.offsetHeight ?? 260;
    const desiredW = Math.min(320, window.innerWidth - 24);
    const nextPos = computeComposerPopoverPosition(
      {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
        width: rect.width,
        height: rect.height,
      },
      { width: desiredW, height: Math.max(160, measuredH) },
      { width: window.innerWidth, height: window.innerHeight },
    );
    setPopoverPos(nextPos);
  }, [getAnchorButton, renderedPopover]);

  useLayoutEffect(() => {
    if (!renderedPopover) {
      setPopoverPos(null);
      return;
    }
    updatePopoverPosition();
  }, [renderedPopover, trackError, openPopover, updatePopoverPosition]);

  useEffect(() => {
    if (!renderedPopover || typeof window === 'undefined') return;
    const onReposition = () => updatePopoverPosition();
    window.addEventListener('resize', onReposition);
    window.addEventListener('scroll', onReposition, true);
    return () => {
      window.removeEventListener('resize', onReposition);
      window.removeEventListener('scroll', onReposition, true);
    };
  }, [renderedPopover, updatePopoverPosition]);

  useEffect(() => {
    if (openPopover !== null) {
      if (popoverExitTimerRef.current !== null) {
        window.clearTimeout(popoverExitTimerRef.current);
        popoverExitTimerRef.current = null;
      }
      setExitingPopover(openPopover);
      return;
    }
    if (exitingPopover === null) return;
    if (reducedMotion) {
      setExitingPopover(null);
      return;
    }
    const closingToken = popoverTokenRef.current;
    const timer = window.setTimeout(() => {
      if (popoverExitTimerRef.current === timer) {
        popoverExitTimerRef.current = null;
      }
      if (
        shouldCommitExitCleanup(
          popoverTokenRef.current,
          closingToken,
          prevOpenPopoverRef.current !== null,
        )
      ) {
        setExitingPopover(null);
      }
    }, 130);
    popoverExitTimerRef.current = timer;
    return () => {
      window.clearTimeout(timer);
      if (popoverExitTimerRef.current === timer) {
        popoverExitTimerRef.current = null;
      }
    };
  }, [exitingPopover, openPopover, reducedMotion]);

  const portalModalObscured = Boolean(
    wb?.paletteOpen || wb?.pendingDrawerOpen || wb?.hasPortalModalInert,
  );
  const popoverInert = isClosingPopover || portalModalObscured;

  const setPopoverRef = useCallback(
    (node: HTMLDivElement | null) => {
      popoverRef.current = node;
      if (node) {
        syncInertState(node, popoverInert);
      }
    },
    [popoverInert],
  );

  useLayoutEffect(() => {
    syncInertState(popoverRef.current, popoverInert);
  }, [popoverInert, renderedPopover]);

  const closePopoverScoped = useCallback(
    (closingId: QuickPopoverId) => {
      if (closingId !== null) {
        restoreFocusIfScoped({
          trigger: getAnchorButton(closingId),
          popover: popoverRef.current,
          activeElement: typeof document !== 'undefined' ? document.activeElement : null,
          competingUiOpen: Boolean(wb?.paletteOpen || wb?.overviewPopoverOpen || wb?.lensPopoverOpen),
        });
      }
      setOpenPopover(null);
    },
    [getAnchorButton, wb?.lensPopoverOpen, wb?.overviewPopoverOpen, wb?.paletteOpen],
  );

  useEscapeLayer(
    2,
    openPopover !== null,
    () => {
      closePopoverScoped(openPopover);
      return true;
    },
    'composer-popover',
    popoverRef,
  );

  useEffect(() => {
    if (!openPopover) return;
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target;
      if (!(target instanceof Node)) return;
      if (barRef.current?.contains(target) || popoverRef.current?.contains(target)) {
        return;
      }
      setOpenPopover(null);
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
    setCrossSessionConfirmedKey(null);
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

  const executeSend = async (
    payloadText: string,
    intent: ComposerSendIntent,
    runner: (text: string) => ComposerSendResult | Promise<ComposerSendResult>,
  ) => {
    if (!payloadText || sendDisabled || inFlight.current) return;
    inFlight.current = true;
    setSending(true);
    setSendError('');
    try {
      const result = await runner(payloadText);
      const ok = typeof result === 'object' && result !== null ? result.ok : result !== false;
      if (!ok) {
        const errorText =
          typeof result === 'object' && result !== null && result.error
            ? result.error
            : isEn
              ? 'Dispatch failed; draft preserved'
              : '指令未能送达，草稿已保留';
        const resolvedLabel =
          targetLabel ??
          (wb?.activeEmployee?.name
            ? `${wb.activeEmployee.name}${thread?.title ? ` · ${thread.title}` : ''}`
            : thread?.title ?? draftKey);
        setSendError(errorText);
        setFailedRetry({
          text: payloadText,
          intent,
          draftKey,
          targetLabel: resolvedLabel,
          threadId: thread?.id ?? null,
          workspaceId: thread?.workspace_id ?? wb?.activeWorkspaceId ?? null,
          employeeId: wb?.activeEmployee?.id ?? null,
          run: runner,
        });
      } else {
        setFailedRetry(null);
        setText((draft) => (draft.trim() === payloadText ? '' : draft));
      }
    } catch (error) {
      const resolvedLabel =
        targetLabel ??
        (wb?.activeEmployee?.name
          ? `${wb.activeEmployee.name}${thread?.title ? ` · ${thread.title}` : ''}`
          : thread?.title ?? draftKey);
      setSendError(error instanceof Error ? error.message : String(error));
      setFailedRetry({
        text: payloadText,
        intent,
        draftKey,
        targetLabel: resolvedLabel,
        threadId: thread?.id ?? null,
        workspaceId: thread?.workspace_id ?? wb?.activeWorkspaceId ?? null,
        employeeId: wb?.activeEmployee?.id ?? null,
        run: runner,
      });
    } finally {
      inFlight.current = false;
      setSending(false);
    }
  };

  const submit = async () => {
    const trimmed = text.trim();
    if (!trimmed) return;
    await executeSend(trimmed, sendIntent, onSend);
  };

  const retryFailedSend = async () => {
    const dispatch = resolveRetryDispatch(failedRetry, text.trim(), sendIntent, onSend, {
      draftKey,
      workspaceId: thread?.workspace_id ?? wb?.activeWorkspaceId ?? null,
      employeeId: wb?.activeEmployee?.id ?? null,
      threadId: thread?.id ?? null,
    });
    if (!dispatch.text) return;
    if (dispatch.crossSessionMismatch && crossSessionConfirmedKey !== draftKey) {
      setCrossSessionConfirmedKey(draftKey);
      setSendError(
        isEn
          ? `${dispatch.mismatchReason ?? 'Target session changed'}. Click retry again to confirm sending to original target (${dispatch.targetLabel || dispatch.threadId || 'previous thread'}).`
          : `${dispatch.mismatchReason ?? '目标会话已切换'}。请再次点击重试确认发送到原目标（${dispatch.targetLabel || dispatch.threadId || '原会话'}）`,
      );
      return;
    }
    setCrossSessionConfirmedKey(null);
    await executeSend(dispatch.text, dispatch.intent, dispatch.run);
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
  const activeModeObj = TRACK_MODES.find((m) => m.id === activeMode);
  const activeModeLabel = activeModeObj
    ? isEn
      ? activeModeObj.labelEn
      : activeModeObj.label
    : isEn
      ? 'Adaptive'
      : '自适应轮转';
  const effectiveModelLabel =
    model ||
    cascade?.effectiveTrack.model ||
    modelOptions[0] ||
    (isEn ? 'Auto' : '自动匹配');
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
    hubId: string | null,
    nextPriority: UsagePriority = usagePriority,
    pinnedPoolId?: string | null,
  ): Promise<boolean> => {
    setTrackError('');
    const targetThreadId = thread?.id;
    const persistEmpId =
      persistEmployeeDefault && wb?.activeEmployee ? wb.activeEmployee.id : null;
    const prevPendingHub = wb?.pendingComboHubId ?? null;
    const prevPendingUsage = wb?.pendingUsagePriority ?? null;

    if (!targetThreadId && !persistEmpId) {
      wb?.setPendingComboHubId(hubId);
      wb?.setPendingUsagePriority(nextPriority);
      return true;
    }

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
      return true;
    } catch (err) {
      wb?.setPendingComboHubId(prevPendingHub);
      wb?.setPendingUsagePriority(prevPendingUsage);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const handleRevertComboHub = async (): Promise<boolean> => {
    setTrackError('');
    const prevPendingHub = wb?.pendingComboHubId ?? null;
    const prevPendingUsage = wb?.pendingUsagePriority ?? null;
    if (!thread?.id) {
      wb?.setPendingComboHubId(null);
      wb?.setPendingUsagePriority(null);
      return true;
    }
    if (!wb?.actions.handleSwitchThreadComboHub) return false;
    const fallbackEmpPriority =
      wb.activeEmployee?.model_hub?.usage_priority ?? { mode: 'matrix' as const };
    try {
      await wb.actions.handleSwitchThreadComboHub(
        thread.id,
        null,
        null,
        cascade?.context.usage_priority_source === 'thread' ? fallbackEmpPriority : null,
        null,
      );
      return true;
    } catch (err) {
      wb.setPendingComboHubId(prevPendingHub);
      wb.setPendingUsagePriority(prevPendingUsage);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const handleSwitchTrackMode = async (
    nextMode: ComposerTrackModeId,
    nextModel: string = effectiveModelLabel,
  ): Promise<boolean> => {
    setTrackError('');
    if (!wb) {
      if (nextModel && nextModel !== '自动匹配' && nextModel !== 'Auto') onChangeModel(nextModel);
      return true;
    }
    const prevModel = model;
    const prevEffort = effort;
    const prevPreferred = wb.preferredTrackMode;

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
      requestedModel: nextModel === '自动匹配' || nextModel === 'Auto' ? null : nextModel,
      requestedEffort: effort || null,
      explicitPoolId: cascade?.effectivePinnedPoolId,
      fallbackPoolIds:
        cascade?.activeHub?.primary_track?.track === 'adaptive'
          ? cascade.activeHub.primary_track.pool_chain
          : undefined,
    });

    if (!resolved.ok) {
      setTrackError(resolved.error);
      return false;
    }

    const chosenModel =
      resolved.resolvedModel && resolved.resolvedModel !== '自动匹配' && resolved.resolvedModel !== 'Auto'
        ? resolved.resolvedModel
        : nextModel && nextModel !== '自动匹配' && nextModel !== 'Auto'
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
      return true;
    }
    try {
      await wb.actions.handleSwitchTrack(thread.id, resolved.track);
      return true;
    } catch (err) {
      onChangeModel(prevModel);
      onChangeEffort(prevEffort);
      wb.setPreferredTrackMode(prevPreferred);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const handleRevertTrackMode = async (): Promise<boolean> => {
    setTrackError('');
    if (!wb) return false;
    const prevModel = model;
    const prevEffort = effort;
    const prevPreferred = wb.preferredTrackMode;

    wb.setPreferredTrackMode(null);
    onChangeModel(pillMeta.track.inheritedModel ?? '');
    onChangeEffort(pillMeta.effort.inheritedEffort);

    if (!thread?.id || !wb.actions.handleSwitchTrack || !inheritedCascade) {
      return true;
    }
    try {
      await wb.actions.handleSwitchTrack(thread.id, inheritedCascade.effectiveTrack);
      return true;
    } catch (err) {
      onChangeModel(prevModel);
      onChangeEffort(prevEffort);
      wb.setPreferredTrackMode(prevPreferred);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const handleSelectEffort = async (nextEffort: string): Promise<boolean> => {
    setTrackError('');
    if (!wb) {
      onChangeEffort(nextEffort);
      return true;
    }
    const prevEffort = effort;
    const prevPreferred = wb.preferredTrackMode;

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
      requestedModel:
        effectiveModelLabel === '自动匹配' || effectiveModelLabel === 'Auto'
          ? null
          : effectiveModelLabel,
      requestedEffort: nextEffort,
      explicitPoolId: cascade?.effectivePinnedPoolId,
      fallbackPoolIds:
        cascade?.activeHub?.primary_track?.track === 'adaptive'
          ? cascade.activeHub.primary_track.pool_chain
          : undefined,
    });

    if (!resolved.ok) {
      if (thread?.id) {
        setTrackError(resolved.error);
        return false;
      }
      onChangeEffort(nextEffort);
      return true;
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
      return true;
    }
    try {
      await wb.actions.handleSwitchTrack(thread.id, resolved.track);
      return true;
    } catch (err) {
      onChangeEffort(prevEffort);
      wb.setPreferredTrackMode(prevPreferred);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const handleRevertEffort = async (): Promise<boolean> => {
    setTrackError('');
    const targetEffort = pillMeta.effort.inheritedEffort;
    const prevEffort = effort;
    onChangeEffort(targetEffort);
    if (!thread?.id || !wb?.actions.handleSwitchTrack) {
      return true;
    }
    try {
      const nextTrack: ExecutionTrack = {
        ...thread.track,
        reasoning_effort: targetEffort,
      };
      await wb.actions.handleSwitchTrack(thread.id, nextTrack);
      return true;
    } catch (err) {
      onChangeEffort(prevEffort);
      setTrackError(formatBridgeError(err));
      return false;
    }
  };

  const renderPopoverContent = () => {
    if (!renderedPopover) return null;

    if (renderedPopover === 'hub') {
      return (
        <div
          ref={setPopoverRef}
          id={hubPopoverId}
          className="composer-popover is-portaled"
          data-placement={popoverPos?.placement ?? 'above'}
          data-state={isClosingPopover ? 'closing' : 'open'}
          aria-hidden={isClosingPopover ? true : undefined}
          role="dialog"
          aria-label={isEn ? 'Quick ComboHub switch' : '组合配置快速切换'}
          style={
            popoverPos
              ? {
                  left: popoverPos.left,
                  top: popoverPos.top,
                  width: popoverPos.width,
                  maxHeight: popoverPos.maxHeight,
                  transformOrigin: popoverPos.transformOrigin,
                }
              : undefined
          }
        >
          <div className="composer-popover-head">
            <div className="composer-popover-title-row">
              <strong>{isEn ? 'Combo Hub' : '组合配置 Hub'}</strong>
              <span className="composer-source-badge" data-source={pillMeta.hub.source}>
                {pillMeta.hub.sourceLabel}
              </span>
              {pillMeta.isPendingNewThread && (
                <span className="composer-pending-badge">{isEn ? 'Pending' : '待建预览'}</span>
              )}
            </div>
            <div className="action-row" style={{ flex: 'none' }}>
              {pillMeta.hub.canRevert && (
                <button
                  type="button"
                  className="btn-ghost is-compact composer-revert-btn"
                  onClick={() => {
                    void handleRevertComboHub().then((ok) => {
                      if (ok) closePopoverScoped('hub');
                    });
                  }}
                >
                  {isEn ? 'Revert Inherited' : '恢复继承'}
                </button>
              )}
            </div>
          </div>

          <label className="composer-check">
            <input
              type="checkbox"
              checked={persistEmployeeDefault}
              onChange={(e) => setPersistEmployeeDefault(e.target.checked)}
            />
            <span>{isEn ? 'Set as Employee Default' : '设为该员工默认（Employee Default）'}</span>
            <span
              className="composer-source-badge"
              data-source={persistEmployeeDefault ? 'employee' : 'thread'}
            >
              {persistEmployeeDefault
                ? isEn
                  ? 'Employee'
                  : '员工默认'
                : isEn
                  ? 'Session'
                  : '本会话'}
            </span>
          </label>

          {trackError && (
            <div role="alert" className="composer-popover-error">
              {trackError}
            </div>
          )}

          {cascade?.context.missing_combo_hub && (
            <div className="composer-notice">
              {isEn
                ? 'Original Combo Hub is unavailable; safely reverted'
                : '原组合配置已不存在，当前已安全回退'}
            </div>
          )}

          <div className="composer-popover-list">
            {comboHubs.length === 0 ? (
              <div className="composer-popover-empty">
                {isEn
                  ? 'No Combo Hubs yet — create one in Methods & Combo Hubs'
                  : '暂无组合配置，请在左侧“做法与模型组合 Hub”创建'}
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
                      void handleSelectComboHub(hub.id).then((ok) => {
                        if (ok) closePopoverScoped('hub');
                      });
                    }}
                  >
                    <span className="ellipsis">{hub.name}</span>
                    {selected && <span className="dim">{isEn ? 'Current' : '当前'}</span>}
                  </button>
                );
              })
            )}
          </div>

          <div className="composer-popover-sec">
            <span className="composer-popover-sec-label">{isEn ? 'Scheduling' : '调度方式'}</span>
            <div className="seg-pills">
              <button
                type="button"
                className="btn-inst is-compact"
                aria-pressed={usagePriority.mode === 'matrix'}
                onClick={() => {
                  if (activeHub) {
                    void handleSelectComboHub(activeHub.id, { mode: 'matrix' }, null);
                  }
                }}
              >
                {isEn ? 'Matrix Auto' : '智能矩阵轮转'}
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
                {isEn ? 'Pinned Pool' : '指定算力池'}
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
      );
    }

    if (renderedPopover === 'track' && !boundRouteLabel) {
      return (
        <div
          ref={setPopoverRef}
          id={trackPopoverId}
          className="composer-popover is-portaled"
          data-placement={popoverPos?.placement ?? 'above'}
          data-state={isClosingPopover ? 'closing' : 'open'}
          aria-hidden={isClosingPopover ? true : undefined}
          role="dialog"
          aria-label={isEn ? 'Primary Engine & Model' : '主控引擎与模型'}
          style={
            popoverPos
              ? {
                  left: popoverPos.left,
                  top: popoverPos.top,
                  width: popoverPos.width,
                  maxHeight: popoverPos.maxHeight,
                  transformOrigin: popoverPos.transformOrigin,
                }
              : undefined
          }
        >
          <div className="composer-popover-head">
            <div className="composer-popover-title-row">
              <strong>{isEn ? 'Engine & Model' : '主控引擎与模型'}</strong>
              <span className="composer-source-badge" data-source={pillMeta.track.source}>
                {pillMeta.track.sourceLabel}
              </span>
              {pillMeta.isPendingNewThread && (
                <span className="composer-pending-badge">{isEn ? 'Pending' : '待建预览'}</span>
              )}
            </div>
            <div className="action-row" style={{ flex: 'none' }}>
              {writeToolLocked && (
                <span className="attribution-pill">
                  {isEn ? 'Write Locked: Rerun Only' : '写工具锁：仅允许重跑'}
                </span>
              )}
              {pillMeta.track.canRevert && !writeToolLocked && (
                <button
                  type="button"
                  className="btn-ghost is-compact composer-revert-btn"
                  onClick={() => {
                    void handleRevertTrackMode().then((ok) => {
                      if (ok) closePopoverScoped('track');
                    });
                  }}
                >
                  {isEn ? 'Revert Inherited' : '恢复继承'}
                </button>
              )}
            </div>
          </div>

          {trackError && (
            <div role="alert" className="composer-popover-error">
              {trackError}
            </div>
          )}

          <div className="composer-popover-sec">
            <span className="composer-popover-sec-label">{isEn ? 'Track' : '执行轨道'}</span>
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
                  {isEn ? m.labelEn : m.label}
                </button>
              ))}
            </div>
          </div>

          <div className="composer-popover-list">
            {modelOptions.length === 0 ? (
              <div className="composer-popover-empty">
                {isEn
                  ? 'No available models detected; add endpoints in Engine Pools'
                  : '尚未探测到可用模型，请在“引擎接入”添加服务'}
              </div>
            ) : (
              modelOptions.map((m) => (
                <button
                  key={m}
                  type="button"
                  className={`composer-popover-item ${effectiveModelLabel === m ? 'is-active' : ''}`}
                  onClick={() => {
                    void handleSwitchTrackMode(activeMode, m).then((ok) => {
                      if (ok) closePopoverScoped('track');
                    });
                  }}
                >
                  <span className="mono ellipsis">{m}</span>
                  {effectiveModelLabel === m && (
                    <span className="dim">{isEn ? 'Current' : '当前'}</span>
                  )}
                </button>
              ))
            )}
          </div>
        </div>
      );
    }

    if (renderedPopover === 'effort') {
      return (
        <div
          ref={setPopoverRef}
          id={effortPopoverId}
          className="composer-popover is-portaled"
          data-placement={popoverPos?.placement ?? 'above'}
          data-state={isClosingPopover ? 'closing' : 'open'}
          aria-hidden={isClosingPopover ? true : undefined}
          role="dialog"
          aria-label={isEn ? 'Reasoning Effort & Execution Baseline' : '思考强度与执行基线'}
          style={
            popoverPos
              ? {
                  left: popoverPos.left,
                  top: popoverPos.top,
                  width: popoverPos.width,
                  maxHeight: popoverPos.maxHeight,
                  transformOrigin: popoverPos.transformOrigin,
                }
              : undefined
          }
        >
          <div className="composer-popover-head">
            <div className="composer-popover-title-row">
              <strong>{isEn ? 'Reasoning Effort' : '思考强度'}</strong>
              <span className="composer-source-badge" data-source={pillMeta.effort.source}>
                {pillMeta.effort.sourceLabel}
              </span>
              {pillMeta.isPendingNewThread && (
                <span className="composer-pending-badge">{isEn ? 'Pending' : '待建预览'}</span>
              )}
            </div>
            <div className="action-row" style={{ flex: 'none' }}>
              {cascade?.context.clamped_effort && (
                <span className="attribution-pill">{isEn ? 'Clamped' : '已按上限钳位'}</span>
              )}
              {pillMeta.effort.canRevert && (
                <button
                  type="button"
                  className="btn-ghost is-compact composer-revert-btn"
                  onClick={() => {
                    void handleRevertEffort().then((ok) => {
                      if (ok) closePopoverScoped('effort');
                    });
                  }}
                >
                  {isEn ? 'Revert Inherited' : '恢复继承'}
                </button>
              )}
            </div>
          </div>

          {trackError && (
            <div role="alert" className="composer-popover-error">
              {trackError}
            </div>
          )}

          <div className="seg-pills">
            {effortOptions.map((lv) => (
              <button
                key={lv}
                type="button"
                className="btn-inst is-compact"
                aria-pressed={effort === lv}
                onClick={() => {
                  void handleSelectEffort(lv);
                }}
              >
                {humanizeEffort(lv)}
              </button>
            ))}
          </div>

          {wb && (
            narrowRail ? (
              <details className="composer-advanced-sec">
                <summary className="composer-advanced-summary">
                  <ChevronIcon className="chev" size={10} />
                  <span>
                    {isEn
                      ? `Global Baseline (${humanizeExecutionBaseline(wb.executionBaseline)})`
                      : `全局执行基线（${humanizeExecutionBaseline(wb.executionBaseline)}）`}
                  </span>
                </summary>
                <div className="dim" style={{ marginTop: 4, fontSize: 11 }}>
                  {isEn
                    ? 'Scope: Global (applies to all sessions & employees)'
                    : '作用域：全局（Global · 影响全部会话与员工）'}
                </div>
                <div className="seg-pills" style={{ marginTop: 6 }}>
                  {(['lean', 'risk_tested', 'custom'] as ExecutionBaseline[]).map((modeId) => (
                    <button
                      key={modeId}
                      type="button"
                      className="btn-inst is-compact"
                      aria-pressed={wb.executionBaseline === modeId}
                      onClick={() => {
                        setTrackError('');
                        void wb.updateExecutionBaseline(modeId).then((res) => {
                          if (!res.ok && res.error) setTrackError(res.error);
                        });
                      }}
                    >
                      {humanizeExecutionBaseline(modeId)}
                    </button>
                  ))}
                </div>
              </details>
            ) : (
              <div className="composer-popover-sec" style={{ marginTop: 4 }}>
                <span className="composer-popover-sec-label">
                  {isEn
                    ? 'Global Execution Baseline (Applies to All Sessions)'
                    : '全局执行基线（Global · 影响全部会话）'}
                </span>
                <div className="seg-pills">
                  {(['lean', 'risk_tested', 'custom'] as ExecutionBaseline[]).map((modeId) => (
                    <button
                      key={modeId}
                      type="button"
                      className="btn-inst is-compact"
                      aria-pressed={wb.executionBaseline === modeId}
                      onClick={() => {
                        setTrackError('');
                        void wb.updateExecutionBaseline(modeId).then((res) => {
                          if (!res.ok && res.error) setTrackError(res.error);
                        });
                      }}
                    >
                      {humanizeExecutionBaseline(modeId)}
                    </button>
                  ))}
                </div>
              </div>
            )
          )}
        </div>
      );
    }

    return null;
  };

  const portalTarget = renderedPopover ? getOrCreateDarkroomPortalRoot() : null;
  const queueSummary = useMemo(
    () => summarizeComposerQueue(queue, queueListExpanded),
    [queue, queueListExpanded],
  );

  return (
    <div className={`composer ${narrowRail ? 'is-narrow-rail' : ''}`} ref={barRef}>
      {queueSummary.totalCount > 0 && (
        <div className="composer-queue">
          <div className="composer-queue-banner">
            <span className="composer-queue-status">
              <i
                className={`sdot ${queue[0]?.status === 'failed' ? 'is-crit' : 'is-ok'}`}
                aria-hidden="true"
                style={{ marginRight: 6 }}
              />
              {isEn
                ? queue[0]?.status === 'failed'
                  ? `Head item failed (kept first, ${queueSummary.totalCount} total)`
                  : queue[0]?.status === 'dispatching'
                    ? `Dispatching head follow-up (${queueSummary.totalCount} total)`
                    : thread?.status === 'running'
                      ? `Queued follow-ups (sending sequentially after turn, ${queueSummary.totalCount} total)`
                      : `Queued follow-ups ready (${queueSummary.totalCount} total)`
                : queue[0]?.status === 'failed'
                  ? `队首发送失败（保留在队首，共 ${queueSummary.totalCount} 条）`
                  : queue[0]?.status === 'dispatching'
                    ? `正在派发队首待办（共 ${queueSummary.totalCount} 条）`
                    : thread?.status === 'running'
                      ? `顺序待办队列（当前轮结束后逐条发送，共 ${queueSummary.totalCount} 条）`
                      : `待执行队列已就绪（共 ${queueSummary.totalCount} 条，可立即派发）`}
            </span>
            <div className="action-row" style={{ flex: 'none' }}>
              {queueSummary.isCollapsible && (
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  aria-expanded={queueSummary.expanded}
                  onClick={() => setQueueListExpanded((v) => !v)}
                >
                  {isEn
                    ? queueSummary.expanded
                      ? 'Collapse Queue'
                      : `Show All (${queueSummary.totalCount})`
                    : queueSummary.expanded
                      ? '收起队列'
                      : `展开全部 (${queueSummary.totalCount})`}
                </button>
              )}
              {queue[0]?.status !== 'failed' &&
                queue[0]?.status !== 'dispatching' &&
                thread?.status !== 'running' &&
                onDispatchQueueHead && (
                  <button
                    type="button"
                    className="btn-inst is-compact"
                    onClick={onDispatchQueueHead}
                  >
                    {isEn ? 'Dispatch Now' : '立即派发'}
                  </button>
                )}
            </div>
          </div>
          <div
            className={`composer-queue-list ${queueSummary.expanded ? 'is-expanded' : ''}`}
          >
            {queueSummary.visibleItems.map(({ item, index: idx }) => (
              <div className="composer-queue-row" key={item.id}>
                <span className="composer-queue-index num">#{idx + 1}</span>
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
                    {isEn ? 'Retry' : '重试'}
                  </button>
                )}
                <button
                  type="button"
                  className="icon-btn"
                  onClick={() => onRemoveQueue(item.id)}
                  title={isEn ? 'Remove queued item' : '移出待办'}
                  aria-label={isEn ? 'Remove queued item' : '移出待办'}
                >
                  <CloseIcon />
                </button>
              </div>
            ))}
          </div>
          {queueSummary.hiddenCount > 0 && (
            <div className="composer-queue-collapsed-hint">
              <span>
                {isEn
                  ? `${queueSummary.hiddenCount} more queued (${queueSummary.totalCount} total)`
                  : `已折叠其余 ${queueSummary.hiddenCount} 条待办（共 ${queueSummary.totalCount} 条）`}
              </span>
            </div>
          )}
        </div>
      )}

      {queueOpen && (
        <div id={queuePanelId} className="composer-queue-add">
          <span className="composer-queue-label">
            {isEn ? 'Add' : '新增'}
          </span>
          <input
            type="text"
            value={queueDraft}
            placeholder={isEn ? 'Add next follow-up prompt…' : '添加到下一步待办…'}
            aria-label={isEn ? 'Add next follow-up prompt' : '添加到下一步待办'}
            onChange={(e) => setQueueDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) {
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
            {isEn ? 'Queue' : '加入'}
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
          if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && e.keyCode !== 229) {
            e.preventDefault();
            void submit();
          }
        }}
      />

      {sendError && (
        <div role="alert" className="composer-error-banner">
          <span className="ellipsis">
            {sendError}
            {failedRetry?.targetLabel
              ? isEn
                ? ` · Target: ${failedRetry.targetLabel}`
                : ` · 目标：${failedRetry.targetLabel}`
              : ''}
          </span>
          <div className="action-row" style={{ flex: 'none' }}>
            <button
              type="button"
              className="btn-inst is-compact"
              onClick={() => void retryFailedSend()}
            >
              {crossSessionConfirmedKey === draftKey
                ? isEn
                  ? 'Confirm Retry Target'
                  : '确认重试原目标'
                : failedRetry?.intent === 'steer'
                  ? isEn
                    ? 'Retry Steer'
                    : '重试插话'
                  : failedRetry?.intent === 'method'
                    ? isEn
                      ? 'Retry Launch'
                      : '重试启动'
                    : isEn
                      ? 'Retry'
                      : '重试'}
            </button>
            <button
              type="button"
              className="btn-ghost is-compact"
              onClick={() => {
                setSendError('');
                setFailedRetry(null);
              }}
            >
              {isEn ? 'Dismiss' : '忽略'}
            </button>
          </div>
        </div>
      )}

      {trackError && (
        <div role="alert" className="composer-error-banner">
          <span className="ellipsis">{trackError}</span>
          <button type="button" className="btn-ghost is-compact" onClick={() => setTrackError('')}>
            {isEn ? 'Dismiss' : '忽略'}
          </button>
        </div>
      )}

      <div className="composer-bar">
        <div className="composer-tools">
          <button
            type="button"
            className={`quick-trigger is-icon-only ${queueOpen ? 'is-open' : ''}`}
            onClick={() => setQueueOpen((v) => !v)}
            title={isEn ? 'Add to queued follow-ups' : '添加到下一步待办'}
            aria-label={isEn ? 'Add to queued follow-ups' : '添加到下一步待办'}
            aria-expanded={queueOpen}
            aria-controls={queueOpen ? queuePanelId : undefined}
          >
            <PlusIcon />
          </button>

          {/* Primary target capsule: Main Engine / Track & Model quick-switch */}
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
                title={
                  isEn
                    ? `Switch engine & model (${pillMeta.track.sourceLabel}${pillMeta.isPendingNewThread ? ' · Pending' : ''})`
                    : `切换主控引擎与模型（${pillMeta.track.sourceLabel}${pillMeta.isPendingNewThread ? ' · 待建预览' : ''}）`
                }
              >
                <span className="ellipsis composer-caps-track">
                  {activeModeLabel} · {effectiveModelLabel}
                </span>
                <span className="composer-source-badge" data-source={pillMeta.track.source}>
                  {pillMeta.track.sourceLabel}
                </span>
                {writeToolLocked && (
                  <span
                    className="attribution-pill"
                    title={isEn ? 'Write tool executed; only same-track rerun allowed' : '已执行写入工具，本轮失败仅允许同轨重跑'}
                  >
                    {isEn ? 'Locked' : '锁轨'}
                  </span>
                )}
                <ChevronIcon size={10} />
              </button>
            )}
          </div>

          <button
            type="button"
            className={`quick-trigger composer-config-toggle ${secondaryConfigsOpen ? 'is-open' : ''}`}
            aria-expanded={secondaryConfigsOpen}
            aria-controls={secondaryConfigsId}
            onClick={() => setSecondaryConfigsOpen((v) => !v)}
            title={isEn ? 'Toggle Combo Hub and reasoning effort' : '展开或收起组合配置与思考强度'}
          >
            <HubIcon size={12} />
            <span>{isEn ? (secondaryConfigsOpen ? 'Less' : 'Config') : secondaryConfigsOpen ? '收起配置' : '配置'}</span>
            <ChevronIcon size={10} />
          </button>

          <div
            id={secondaryConfigsId}
            className="composer-secondary-pills"
            data-expanded={secondaryConfigsOpen ? 'true' : 'false'}
          >
            {/* Secondary Capsule: ComboHub quick-switch */}
            <div className="composer-capsule-wrap">
              <button
                ref={hubBtnRef}
                type="button"
                className={`quick-trigger ${openPopover === 'hub' ? 'is-open' : ''}`}
                aria-expanded={openPopover === 'hub'}
                aria-controls={renderedPopover === 'hub' ? hubPopoverId : undefined}
                onClick={() => setOpenPopover((p) => (p === 'hub' ? null : 'hub'))}
                title={
                  isEn
                    ? `Switch Combo Hub (${pillMeta.hub.sourceLabel}${pillMeta.isPendingNewThread ? ' · Pending' : ''})`
                    : `切换当前对话组合配置（${pillMeta.hub.sourceLabel}${pillMeta.isPendingNewThread ? ' · 待建预览' : ''}）`
                }
              >
                <HubIcon size={12} />
                <span className="ellipsis composer-caps-hub">
                  {activeHub?.name ?? (isEn ? 'Default Hub' : '默认组合')}
                </span>
                <span className="composer-source-badge" data-source={pillMeta.hub.source}>
                  {pillMeta.hub.sourceLabel}
                </span>
                {pillMeta.isPendingNewThread && (
                  <span className="composer-pending-badge">{isEn ? 'Pending' : '待建预览'}</span>
                )}
                {cascade?.substitutedFrom && (
                  <span className="attribution-pill">{isEn ? '↪ Sub' : '↪ 替补'}</span>
                )}
                {cascade?.context.missing_combo_hub && (
                  <span
                    className="sdot is-warn"
                    title={isEn ? 'Original Combo Hub removed; reverted to default' : '原组合配置已移除，已回退默认组合'}
                  />
                )}
                <ChevronIcon size={10} />
              </button>
            </div>

            {/* Secondary Capsule: Reasoning Effort & Execution Baseline */}
            <div className="composer-capsule-wrap">
              <button
                ref={effortBtnRef}
                type="button"
                className={`quick-trigger ${openPopover === 'effort' ? 'is-open' : ''}`}
                aria-expanded={openPopover === 'effort'}
                aria-controls={renderedPopover === 'effort' ? effortPopoverId : undefined}
                onClick={() => setOpenPopover((p) => (p === 'effort' ? null : 'effort'))}
                title={isEn ? `Adjust reasoning effort (${pillMeta.effort.sourceLabel})` : `调整思考强度（${pillMeta.effort.sourceLabel}）`}
              >
                <span>
                  {narrowRail
                    ? humanizeEffort(effort)
                    : `${humanizeEffort(effort)} · ${humanizeExecutionBaseline(wb?.executionBaseline ?? 'risk_tested')}`}
                </span>
                <span className="composer-source-badge" data-source={pillMeta.effort.source}>
                  {pillMeta.effort.sourceLabel}
                </span>
                <ChevronIcon size={10} />
              </button>
            </div>
          </div>

          {browserTrigger}
        </div>

        <div className="composer-send-group">
          <span className="composer-hint">{isEn ? 'Enter to send' : 'Enter 发送'}</span>
          <button
            type="button"
            className="btn-ink composer-send"
            onClick={() => void submit()}
            title={isEn ? 'Send' : '发送'}
            aria-label={isEn ? 'Send' : '发送'}
            disabled={!text.trim() || sendDisabled || sending}
          >
            <SendArrowIcon size={15} />
          </button>
        </div>
      </div>

      {portalTarget && renderedPopover ? createPortal(renderPopoverContent(), portalTarget) : null}
    </div>
  );
}
