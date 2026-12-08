import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from 'react';
import {
  applyLeftCompactChange,
  applyRightCollapsedChange,
  applyVideoDrawerChange,
  applyViewportBreakpoints,
  createInitialResponsiveLayoutState,
  resolveEffectiveLayout,
  toggleFocusModeState,
  type ResponsiveLayoutState,
} from './shellLayoutState.ts';
import type {
  CliBackend,
  ExecutionBaseline,
  ExecutionTrack,
  PluginOverlayId,
  RightTabId,
  SpaceId,
  StudioId,
  UsagePriority,
} from '../../contracts/os.ts';
import { getExecutionGuardrails, updateExecutionGuardrails } from '../../lib/bridge/platform.ts';
import {
  parseExecutionBaseline,
  serializeExecutionBaseline,
} from '../../lib/execution-baseline.ts';
import type { Locale } from '../../lib/i18n.ts';
import { DEFAULT_EFFORT, DEFAULT_RIGHT_TAB, DEFAULT_SPACE } from '../../lib/studio-options.ts';
import { useLocalPreference } from '../useLocalPreference.ts';
import type {
  EscapeEntry,
  EscapeHandler,
  EscapeScopeTarget,
  EscapeTier,
  SurfaceHostId,
  PortalOverlayEntry,
  DeepLinkTarget,
} from './shellNavigationTypes.tsx';
import { ESCAPE_LAYER_RANKS } from './shellNavigationTypes.tsx';
export function useShellNavigationState() {
  const [lang, setLang] = useLocalPreference<Locale>('lang', 'zh');
  useEffect(() => { document.documentElement.lang = lang === 'en' ? 'en' : 'zh-CN'; }, [lang]);
  const [prefRightCollapsed, setPrefRightCollapsed] = useLocalPreference<boolean>(
    'rightCollapsed',
    false,
  );
  const [videoAutoCompact, setVideoAutoCompact] = useLocalPreference<boolean>(
    'videoAutoCompact',
    false,
  );
  const [expandedProjectIds, setExpandedProjectIds] = useLocalPreference<string[]>(
    'expandedProjectIds',
    [],
  );

  const [space, setSpace] = useState<SpaceId>(DEFAULT_SPACE);
  const [rtab, setRtab] = useState<RightTabId>(DEFAULT_RIGHT_TAB);
  const [videoRightMode, setVideoRightMode] = useState<'creation' | 'telemetry'>('creation');
  const [layoutState, setLayoutState] = useState<ResponsiveLayoutState>(() => {
    const narrow =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(max-width: 1040px)').matches;
    const mobile =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(max-width: 768px)').matches;
    return createInitialResponsiveLayoutState(narrow, mobile);
  });
  const effectiveLayout = useMemo(
    () => resolveEffectiveLayout(layoutState, prefRightCollapsed),
    [layoutState, prefRightCollapsed],
  );
  const leftCompact = effectiveLayout.leftCompact;
  const rightCollapsed = effectiveLayout.rightCollapsed;
  const videoDrawerCollapsed = effectiveLayout.videoDrawerCollapsed;
  const isFocusMode = layoutState.isFocusMode;
  const layoutStateRef = useRef(layoutState);
  layoutStateRef.current = layoutState;
  const prefRightCollapsedRef = useRef(prefRightCollapsed);
  prefRightCollapsedRef.current = prefRightCollapsed;

  const setLeftCompact = useCallback<Dispatch<SetStateAction<boolean>>>((next) => {
    setLayoutState((prev) =>
      applyLeftCompactChange(prev, prefRightCollapsedRef.current, next),
    );
  }, []);

  const setVideoDrawerCollapsed = useCallback<Dispatch<SetStateAction<boolean>>>((next) => {
    setLayoutState((prev) =>
      applyVideoDrawerChange(prev, prefRightCollapsedRef.current, next),
    );
  }, []);

  const setRightCollapsed = useCallback(
    (next: boolean | ((prev: boolean) => boolean)) => {
      const outcome = applyRightCollapsedChange(
        layoutStateRef.current,
        prefRightCollapsedRef.current,
        next,
      );
      layoutStateRef.current = outcome.state;
      setLayoutState(outcome.state);
      if (outcome.persistPrefRightCollapsed !== null) {
        prefRightCollapsedRef.current = outcome.persistPrefRightCollapsed;
        setPrefRightCollapsed(outcome.persistPrefRightCollapsed);
      }
    },
    [setPrefRightCollapsed],
  );
  type TitleSurface = 'palette' | 'overview' | 'lens';
  const [titleSurface, setTitleSurface] = useState<TitleSurface | null>(null);
  const updateSurface = useCallback((surface: TitleSurface, change: SetStateAction<boolean>) => {
    setTitleSurface(current => {
      const active = current === surface;
      const open = typeof change === 'function' ? change(active) : change;
      return open ? surface : active ? null : current;
    });
  }, []);
  const paletteOpen = titleSurface === 'palette';
  const overviewPopoverOpen = titleSurface === 'overview';
  const lensPopoverOpen = titleSurface === 'lens';
  const setPaletteOpen = useCallback((change: SetStateAction<boolean>) => updateSurface('palette', change), [updateSurface]);
  const setOverviewPopoverOpen = useCallback((change: SetStateAction<boolean>) => updateSurface('overview', change), [updateSurface]);
  const setLensPopoverOpen = useCallback((change: SetStateAction<boolean>) => updateSurface('lens', change), [updateSurface]);
  const [pendingDrawerOpen, setPendingDrawerOpen] = useState(false);
  const [modalInertCount, setModalInertCount] = useState(0);
  const [portalOverlays, setPortalOverlays] = useState<PortalOverlayEntry[]>([]);
  const portalOverlaysRef = useRef<PortalOverlayEntry[]>([]);
  portalOverlaysRef.current = portalOverlays;
  const registerModalInert = useCallback(() => {
    setModalInertCount((c) => c + 1);
    return () => {
      setModalInertCount((c) => Math.max(0, c - 1));
    };
  }, []);
  const registerPortalOverlay = useCallback((entry: PortalOverlayEntry) => {
    setPortalOverlays((prev) => [
      ...prev.filter((item) => item.overlayId !== entry.overlayId),
      entry,
    ]);
    return () => {
      setPortalOverlays((prev) => prev.filter((item) => item.overlayId !== entry.overlayId));
    };
  }, []);
  const hasPortalModalInert = modalInertCount > 0;
  const [lastStudio, setLastStudio] = useState<StudioId>('code');
  const [activeOverlay, setActiveOverlay] = useState<PluginOverlayId | null>(null);
  const [deepLinkTarget, setDeepLinkTarget] = useState<DeepLinkTarget | null>(null);
  const overlayExitGuardsRef = useRef<Array<() => boolean>>([]);
  const pendingNavActionRef = useRef<(() => void) | null>(null);
  const registerOverlayExitGuard = useCallback((guard: () => boolean) => {
    overlayExitGuardsRef.current.push(guard);
    return () => {
      overlayExitGuardsRef.current = overlayExitGuardsRef.current.filter((item) => item !== guard);
    };
  }, []);
  const canCloseOverlay = useCallback(() => {
    for (const guard of overlayExitGuardsRef.current) {
      if (!guard()) return false;
    }
    return true;
  }, []);
  const requestNavigation = useCallback(
    (action: () => void): boolean => {
      if (activeOverlayRef.current === null || canCloseOverlay()) {
        pendingNavActionRef.current = null;
        action();
        return true;
      }
      pendingNavActionRef.current = action;
      return false;
    },
    [canCloseOverlay],
  );
  const flushPendingNavigation = useCallback(() => {
    const pending = pendingNavActionRef.current;
    pendingNavActionRef.current = null;
    pending?.();
  }, []);
  const cancelPendingNavigation = useCallback(() => {
    pendingNavActionRef.current = null;
  }, []);
  const [activeDepartmentId, setActiveDepartmentId] = useLocalPreference<string | null>(
    'activeDepartmentId',
    null,
  );
  const [activeEmployeeId, setActiveEmployeeId] = useLocalPreference<string | null>(
    'activeEmployeeId',
    null,
  );
  const [runningTaskIds, setRunningTaskIds] = useState<string[]>([]);
  const [model, setModel] = useState('');
  const [effort, setEffort] = useState(DEFAULT_EFFORT);
  const [preferredTrackMode, setPreferredTrackMode] = useState<{
    mode: ExecutionTrack['track'];
    backend?: CliBackend | null;
  } | null>(null);
  const [pendingComboHubId, setPendingComboHubId] = useState<string | null>(null);
  const [pendingUsagePriority, setPendingUsagePriority] = useState<UsagePriority | null>(null);
  const [executionBaseline, setExecutionBaselineState] =
    useState<ExecutionBaseline>('risk_tested');
  const [executionBaselineCustomNote, setExecutionBaselineCustomNote] = useState('');
  const [executionBaselineError, setExecutionBaselineError] = useState<string | null>(null);
  const [cleanedIds, setCleanedIds] = useState<string[]>([]);

  const baselineTouchedRef = useRef(false);
  const baselineRef = useRef<ExecutionBaseline>('risk_tested');
  const customNoteRef = useRef('');
  const baselineWriteChainRef = useRef<Promise<{ ok: boolean; error?: string }>>(
    Promise.resolve({ ok: true }),
  );

  useEffect(() => {
    let cancelled = false;
    void getExecutionGuardrails()
      .then((guardrails) => {
        if (cancelled || baselineTouchedRef.current) return;
        const parsed = parseExecutionBaseline(guardrails.execution_baseline);
        baselineRef.current = parsed.mode;
        customNoteRef.current = parsed.customNote;
        setExecutionBaselineState(parsed.mode);
        setExecutionBaselineCustomNote(parsed.customNote);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  const syncExecutionBaseline = useCallback((mode: ExecutionBaseline, customNote?: string) => {
    baselineTouchedRef.current = true;
    baselineRef.current = mode;
    setExecutionBaselineState(mode);
    setExecutionBaselineError(null);
    if (customNote !== undefined) {
      customNoteRef.current = customNote;
      setExecutionBaselineCustomNote(customNote);
    }
  }, []);

  const updateExecutionBaseline = useCallback(
    async (
      nextMode: ExecutionBaseline,
      customNote?: string,
    ): Promise<{ ok: boolean; error?: string }> => {
      const prevMode = baselineRef.current;
      const prevNote = customNoteRef.current;
      const resolvedNote = customNote !== undefined ? customNote : prevNote;
      baselineTouchedRef.current = true;
      baselineRef.current = nextMode;
      customNoteRef.current = resolvedNote;
      setExecutionBaselineState(nextMode);
      setExecutionBaselineCustomNote(resolvedNote);
      setExecutionBaselineError(null);
      const serialized = serializeExecutionBaseline(nextMode, resolvedNote);
      const run = baselineWriteChainRef.current.then(async (): Promise<{ ok: boolean; error?: string }> => {
        try {
          const current = await getExecutionGuardrails();
          const saved = await updateExecutionGuardrails({
            ...current,
            execution_baseline: serialized,
          });
          const parsed = parseExecutionBaseline(saved.execution_baseline);
          baselineRef.current = parsed.mode;
          customNoteRef.current = parsed.customNote;
          setExecutionBaselineState(parsed.mode);
          setExecutionBaselineCustomNote(parsed.customNote);
          setExecutionBaselineError(null);
          return { ok: true };
        } catch (err) {
          baselineRef.current = prevMode;
          customNoteRef.current = prevNote;
          setExecutionBaselineState(prevMode);
          setExecutionBaselineCustomNote(prevNote);
          const msg = err instanceof Error ? err.message : String(err);
          setExecutionBaselineError(msg);
          return { ok: false, error: msg };
        }
      });
      baselineWriteChainRef.current = run;
      return run;
    },
    [],
  );

  const setExecutionBaseline = useCallback<Dispatch<SetStateAction<ExecutionBaseline>>>(
    (next) => {
      const nextMode = typeof next === 'function' ? next(baselineRef.current) : next;
      void updateExecutionBaseline(nextMode);
    },
    [updateExecutionBaseline],
  );

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', 'dark');
  }, []);

  useEffect(() => {
    if (typeof window === 'undefined' || !window.matchMedia) return;
    const narrowMql = window.matchMedia('(max-width: 1040px)');
    const mobileMql = window.matchMedia('(max-width: 768px)');
    const applyYield = () => {
      setLayoutState((prev) =>
        applyViewportBreakpoints(prev, {
          narrowViewport: narrowMql.matches,
          mobileViewport: mobileMql.matches,
        }),
      );
    };
    applyYield();
    narrowMql.addEventListener('change', applyYield);
    mobileMql.addEventListener('change', applyYield);
    return () => {
      narrowMql.removeEventListener('change', applyYield);
      mobileMql.removeEventListener('change', applyYield);
    };
  }, []);

  const prevSpaceRef = useRef<SpaceId>(DEFAULT_SPACE);
  const leftBeforeVideoRef = useRef<boolean | null>(null);
  const paletteOpenRef = useRef(paletteOpen);
  paletteOpenRef.current = paletteOpen;
  const pendingDrawerOpenRef = useRef(pendingDrawerOpen);
  pendingDrawerOpenRef.current = pendingDrawerOpen;
  const activeOverlayRef = useRef(activeOverlay);
  activeOverlayRef.current = activeOverlay;

  const escapeEntriesRef = useRef<EscapeEntry[]>([]);
  const nextEscapeIdRef = useRef(1);

  const registerEscapeLayer = useCallback(
    (
      tier: EscapeTier,
      handler: EscapeHandler,
      layerId?: string,
      scopeTarget?: EscapeScopeTarget,
      hostSurfaceId: SurfaceHostId = 'root-shell',
    ) => {
      const id = nextEscapeIdRef.current++;
      const rank = layerId ? (ESCAPE_LAYER_RANKS[layerId] ?? 50) : 50;
      const filtered = layerId
        ? escapeEntriesRef.current.filter((entry) => entry.layerId !== layerId)
        : escapeEntriesRef.current;
      escapeEntriesRef.current = [
        ...filtered,
        { id, tier, rank, layerId, hostSurfaceId, scopeTarget, handler },
      ];
      return () => {
        escapeEntriesRef.current = escapeEntriesRef.current.filter((entry) => entry.id !== id);
      };
    },
    [],
  );

  const isPortalOverlayInert = useCallback(
    (overlayId: string): boolean => {
      const entry = portalOverlaysRef.current.find((item) => item.overlayId === overlayId);
      if (!entry) return false;
      if (paletteOpen) {
        return entry.hostSurfaceId !== 'command-palette';
      }
      if (pendingDrawerOpen) {
        return (
          entry.hostSurfaceId !== 'pending-drawer' &&
          !(entry.modal && entry.priority > (ESCAPE_LAYER_RANKS['pending-drawer'] ?? 82))
        );
      }
      const modals = portalOverlaysRef.current.filter((item) => item.modal);
      if (modals.length > 0) {
        const topModal = modals.reduce((best, cur) =>
          cur.priority >= best.priority ? cur : best,
        );
        if (entry.overlayId !== topModal.overlayId && entry.priority <= topModal.priority) {
          return true;
        }
      }
      if (activeOverlay !== null && entry.hostSurfaceId === 'center-stage') {
        return true;
      }
      return false;
    },
    [activeOverlay, paletteOpen, pendingDrawerOpen],
  );

  const toggleFocusMode = useCallback(() => {
    setLayoutState((prev) => {
      const next = toggleFocusModeState(prev);
      layoutStateRef.current = next;
      return next;
    });
  }, []);

  const selectSpace = useCallback(
    (next: SpaceId) => {
      const prev = prevSpaceRef.current;
      prevSpaceRef.current = next;
      setSpace(next);
      if (
        next !== 'assets' &&
        next !== 'workshop' &&
        next !== 'strategy' &&
        next !== 'engines' &&
        next !== 'settings'
      ) {
        setLastStudio(next);
      }
      if (videoAutoCompact) {
        if (next === 'video' && prev !== 'video') {
          leftBeforeVideoRef.current = layoutStateRef.current.desktopLeftCompact;
          setLayoutState((s) => ({ ...s, desktopLeftCompact: true }));
        } else if (next !== 'video' && prev === 'video' && leftBeforeVideoRef.current !== null) {
          const restore = leftBeforeVideoRef.current;
          leftBeforeVideoRef.current = null;
          setLayoutState((s) => ({ ...s, desktopLeftCompact: restore }));
        }
      }
      if (next === 'video') {
        setVideoRightMode('creation');
        setRtab((p) => (p !== 'assistant' && p !== 'inspector' ? 'inspector' : p));
      } else {
        setRtab((p) => (p === 'assistant' || p === 'inspector' ? 'overview' : p));
      }
    },
    [videoAutoCompact],
  );

  const openRightTab = useCallback(
    (tab: RightTabId) => {
      setRightCollapsed(false);
      if (tab === 'live' || tab === 'overview' || tab === 'quota' || tab === 'history') {
        setLensPopoverOpen(true);
      }
      if (prevSpaceRef.current === 'video') {
        setVideoRightMode(tab === 'assistant' || tab === 'inspector' ? 'creation' : 'telemetry');
      }
      setRtab(tab);
    },
    [setRightCollapsed],
  );

  const handleToggleProject = useCallback(
    (projectId: string) => {
      setExpandedProjectIds((prev) =>
        prev.includes(projectId) ? prev.filter((id) => id !== projectId) : [...prev, projectId],
      );
    },
    [setExpandedProjectIds],
  );

  return {
    lang,
    setLang,
    videoAutoCompact,
    setVideoAutoCompact,
    expandedProjectIds,
    setExpandedProjectIds,
    space,
    rtab,
    setRtab,
    videoRightMode,
    setVideoRightMode,
    layoutState,
    leftCompact,
    rightCollapsed,
    videoDrawerCollapsed,
    isFocusMode,
    setLeftCompact,
    setVideoDrawerCollapsed,
    setRightCollapsed,
    paletteOpen,
    setPaletteOpen,
    pendingDrawerOpen,
    setPendingDrawerOpen,
    portalOverlays,
    registerModalInert,
    registerPortalOverlay,
    hasPortalModalInert,
    lastStudio,
    activeOverlay,
    setActiveOverlay,
    deepLinkTarget,
    setDeepLinkTarget,
    registerOverlayExitGuard,
    canCloseOverlay,
    requestNavigation,
    flushPendingNavigation,
    cancelPendingNavigation,
    activeDepartmentId,
    setActiveDepartmentId,
    activeEmployeeId,
    setActiveEmployeeId,
    lensPopoverOpen,
    setLensPopoverOpen,
    overviewPopoverOpen,
    setOverviewPopoverOpen,
    runningTaskIds,
    setRunningTaskIds,
    model,
    setModel,
    effort,
    setEffort,
    preferredTrackMode,
    setPreferredTrackMode,
    pendingComboHubId,
    setPendingComboHubId,
    pendingUsagePriority,
    setPendingUsagePriority,
    executionBaseline,
    executionBaselineCustomNote,
    executionBaselineError,
    cleanedIds,
    setCleanedIds,
    syncExecutionBaseline,
    updateExecutionBaseline,
    setExecutionBaseline,
    paletteOpenRef,
    pendingDrawerOpenRef,
    activeOverlayRef,
    escapeEntriesRef,
    registerEscapeLayer,
    isPortalOverlayInert,
    toggleFocusMode,
    selectSpace,
    openRightTab,
    handleToggleProject,
  };
}
