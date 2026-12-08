import { migrateComposerDraft, useComposerFailure } from './composerFailures.ts';
import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../app/contexts/ShellNavigationContext.tsx';
import { EFFORT_LADDER, resolveConfigCascade } from '../app/hooks/trackResolution.ts';
import {
  computeComposerPopoverPosition,
  deriveComposerPillMeta,
  resolveRetryDispatch,
  type ComposerSendIntent,
  type ComputedPopoverPosition,
} from './composerMeta.ts';
import { useOptionalWorkbench } from '../app/WorkbenchContext.tsx';
import { restoreFocusIfScoped, shouldCommitExitCleanup, syncInertState } from './popoverFocus.ts';
import type { ComposerProps, ComposerSendResult, QuickPopoverId } from './composerTypes.ts';
export function useComposerState({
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
  const [textKey, setTextKey] = useState(draftKey);
  const [text, setText] = useState(() => {
    try {
      return sessionStorage.getItem(draftKey) ?? '';
    } catch {
      return '';
    }
  });
  useEffect(() => {
    function restore(event: Event) {
      const { key, text } = (event as CustomEvent<{ key: string; text: string }>).detail;
      if (key === draftKey) setText(text);
    }
    window.addEventListener('meridian:draft-restored', restore);
    return () => window.removeEventListener('meridian:draft-restored', restore);
  }, [draftKey]);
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
  const [crossSessionConfirmedKey, setCrossSessionConfirmedKey] = useState<string | null>(null);
  const { sendError, failedRetry, setSendError, setFailedRetry } = useComposerFailure(draftKey);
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
      setTextKey(draftKey);
      setText(sessionStorage.getItem(draftKey) ?? '');
    } catch {
      setText('');
    }
    setCrossSessionConfirmedKey(null);
  }, [draftKey]);

  useEffect(() => {
    try {
      if (textKey !== draftKey) return;
      if (text) sessionStorage.setItem(draftKey, text);
      else sessionStorage.removeItem(draftKey);
    } catch {
      // ignore storage failure
    }
  }, [draftKey, text, textKey]);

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
        const receipt = typeof result === 'object' ? result : undefined;
        const key = receipt?.draftKey ?? draftKey;
        migrateComposerDraft(draftKey, key, payloadText);
        setSendError(errorText, key);
        setFailedRetry({
          text: payloadText,
          intent,
          draftKey: key,
          targetLabel: resolvedLabel,
          threadId: receipt?.threadId ?? thread?.id ?? null,
          workspaceId: thread?.workspace_id ?? wb?.activeWorkspaceId ?? null,
          employeeId: wb?.activeEmployee?.id ?? null,
          run: receipt?.retry ?? runner,
        }, key);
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

  return {
    wb,
    isEn,
    text,
    setText,
    queueDraft,
    setQueueDraft,
    queueOpen,
    setQueueOpen,
    queueListExpanded,
    setQueueListExpanded,
    secondaryConfigsOpen,
    setSecondaryConfigsOpen,
    openPopover,
    setOpenPopover,
    renderedPopover,
    isClosingPopover,
    persistEmployeeDefault,
    setPersistEmployeeDefault,
    sending,
    crossSessionConfirmedKey,
    sendError,
    failedRetry,
    setSendError,
    setFailedRetry,
    trackError,
    setTrackError,
    popoverPos,
    textareaRef,
    barRef,
    hubBtnRef,
    trackBtnRef,
    effortBtnRef,
    queuePanelId,
    secondaryConfigsId,
    hubPopoverId,
    trackPopoverId,
    effortPopoverId,
    thread,
    cascade,
    inheritedCascade,
    comboHubs,
    endpoints,
    modelOptions,
    effortOptions,
    pillMeta,
    setPopoverRef,
    closePopoverScoped,
    submit,
    retryFailedSend,
    submitQueue,
    placeholder,
    draftKey,
    targetLabel,
    queue,
    model,
    effort,
    sendDisabled,
    boundRouteLabel,
    browserTrigger,
    writeToolLocked,
    narrowRail,
    onRemoveQueue,
    onRetryQueueHead,
    onDispatchQueueHead,
    onChangeModel,
    onChangeEffort,
  };
}
