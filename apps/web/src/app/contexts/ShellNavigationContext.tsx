/**
 * Shell & Navigation Context: persisted UI preferences, active space/tab navigation,
 * global keyboard shortcuts, composer option selections, and cleanups/task indicators.
 */
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type ReactNode,
  type RefObject,
  type SetStateAction,
} from 'react';
import {
  applyLeftCompactChange,
  applyRightCollapsedChange,
  applyVideoDrawerChange,
  applyViewportBreakpoints,
  createInitialResponsiveLayoutState,
  isImeComposingEvent,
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
import { parseExecutionBaseline, serializeExecutionBaseline } from '../../lib/execution-baseline.ts';
import type { Locale } from '../../lib/i18n.ts';
import {
  DEFAULT_EFFORT,
  DEFAULT_RIGHT_TAB,
  DEFAULT_SPACE,
  EFFORT_OPTIONS,
} from '../../lib/studio-options.ts';
import { useLocalPreference } from '../useLocalPreference.ts';

/**
 * 5-tier Escape unwind priority (FEEL_SPEC §1):
 * 1: FloatingEditor (auto-save & close)
 * 2: Popovers / Menus / Sheets (CommandPalette, DarkroomSelect, RightSheetContainer,
 *    ProductImpactDialog, cy-drill, readPreview, context menus)
 * 3: Active page gestures (marquee, draftLink, inline create/rename)
 * 4: Active canvas tool (reset to select)
 * 5: Selection (selectedNodeIds, selectedEdgeId, selectedLayerId, videoFocusSelection)
 */
export type EscapeTier = 1 | 2 | 3 | 4 | 5;

export type EscapeHandler = () => boolean | void;

const ESCAPE_LAYER_RANKS: Record<string, number> = {
  'floating-editor': 100,
  'command-palette': 100,
  'portal-select': 92,
  'darkroom-select': 90,
  'portal-popover': 86,
  'asset-perm-delete': 85,
  'export-impact': 84,
  'pending-drawer': 82,
  'portal-dialog': 80,
  'export-dialog': 78,
  'asset-card-menu': 72,
  'engines-context-menu': 72,
  'canvas-context-menu': 72,
  'timeline-menu': 72,
  'diff-menu': 72,
  'strip-menu': 72,
  'canvas-edge-menu': 66,
  'canvas-comment-composer': 65,
  'canvas-comment-popover': 64,
  'cy-drill': 60,
  'overview-popover': 56,
  'lens-popover': 56,
  'composer-popover': 54,
  'right-sheet': 50,
  'read-preview': 48,
  'plugin-overlay': 10,
  'canvas-link-mode': 40,
  'canvas-gesture': 35,
  'timeline-gesture': 35,
  'inline-rename': 30,
  'group-rename': 30,
  'canvas-tool': 20,
  'video-selection': 10,
};

export type SurfaceHostId =
  | 'root-shell'
  | 'center-stage'
  | 'plugin-overlay'
  | 'command-palette'
  | 'pending-drawer';

export interface PortalOverlayEntry {
  overlayId: string;
  hostSurfaceId: SurfaceHostId;
  priority: number;
  modal: boolean;
}

const SurfaceHostContext = createContext<SurfaceHostId>('root-shell');

export function SurfaceHostProvider({
  surfaceId,
  children,
}: {
  surfaceId: SurfaceHostId;
  children: ReactNode;
}) {
  return (
    <SurfaceHostContext.Provider value={surfaceId}>
      {children}
    </SurfaceHostContext.Provider>
  );
}

export function useSurfaceHostId(): SurfaceHostId {
  return useContext(SurfaceHostContext);
}

export type EscapeScopeTarget =
  | RefObject<Element | null>
  | (() => Element | null);

interface EscapeEntry {
  id: number;
  tier: EscapeTier;
  rank: number;
  layerId?: string;
  hostSurfaceId?: SurfaceHostId;
  scopeTarget?: EscapeScopeTarget;
  handler: EscapeHandler;
}

export interface DeepLinkTarget {
  methodId?: string | null;
  methodVersion?: number | null;
  mediaJobId?: string | null;
}

export interface ShellNavigationContextValue {
  lang: Locale;
  setLang: (next: Locale) => void;
  space: SpaceId;
  selectSpace: (next: SpaceId) => void;
  rtab: RightTabId;
  setRtab: Dispatch<SetStateAction<RightTabId>>;
  openRightTab: (tab: RightTabId) => void;
  videoRightMode: 'creation' | 'telemetry';
  setVideoRightMode: Dispatch<SetStateAction<'creation' | 'telemetry'>>;
  leftCompact: boolean;
  mobileViewport: boolean;
  setLeftCompact: Dispatch<SetStateAction<boolean>>;
  rightCollapsed: boolean;
  setRightCollapsed: (next: boolean | ((prev: boolean) => boolean)) => void;
  videoDrawerCollapsed: boolean;
  setVideoDrawerCollapsed: Dispatch<SetStateAction<boolean>>;
  isFocusMode: boolean;
  toggleFocusMode: () => void;
  registerEscapeLayer: (
    tier: EscapeTier,
    handler: EscapeHandler,
    layerId?: string,
    scopeTarget?: EscapeScopeTarget,
    hostSurfaceId?: SurfaceHostId,
  ) => () => void;
  registerPortalOverlay: (entry: PortalOverlayEntry) => () => void;
  isPortalOverlayInert: (overlayId: string) => boolean;
  portalOverlays: readonly PortalOverlayEntry[];
  registerModalInert: () => () => void;
  hasPortalModalInert: boolean;
  videoAutoCompact: boolean;
  setVideoAutoCompact: (next: boolean | ((prev: boolean) => boolean)) => void;
  paletteOpen: boolean;
  setPaletteOpen: Dispatch<SetStateAction<boolean>>;
  pendingDrawerOpen: boolean;
  setPendingDrawerOpen: Dispatch<SetStateAction<boolean>>;
  expandedProjectIds: string[];
  setExpandedProjectIds: (next: string[] | ((prev: string[]) => string[])) => void;
  handleToggleProject: (projectId: string) => void;
  lastStudio: StudioId;
  activeOverlay: PluginOverlayId | null;
  setActiveOverlay: Dispatch<SetStateAction<PluginOverlayId | null>>;
  deepLinkTarget: DeepLinkTarget | null;
  setDeepLinkTarget: Dispatch<SetStateAction<DeepLinkTarget | null>>;
  registerOverlayExitGuard: (guard: () => boolean) => () => void;
  canCloseOverlay: () => boolean;
  requestNavigation: (action: () => void) => boolean;
  flushPendingNavigation: () => void;
  cancelPendingNavigation: () => void;
  activeDepartmentId: string | null;
  setActiveDepartmentId: Dispatch<SetStateAction<string | null>>;
  activeEmployeeId: string | null;
  setActiveEmployeeId: Dispatch<SetStateAction<string | null>>;
  lensPopoverOpen: boolean;
  setLensPopoverOpen: Dispatch<SetStateAction<boolean>>;
  overviewPopoverOpen: boolean;
  setOverviewPopoverOpen: Dispatch<SetStateAction<boolean>>;
  runningTaskIds: string[];
  setRunningTaskIds: Dispatch<SetStateAction<string[]>>;
  model: string;
  setModel: Dispatch<SetStateAction<string>>;
  effort: string;
  setEffort: Dispatch<SetStateAction<string>>;
  preferredTrackMode: { mode: ExecutionTrack['track']; backend?: CliBackend | null } | null;
  setPreferredTrackMode: Dispatch<
    SetStateAction<{ mode: ExecutionTrack['track']; backend?: CliBackend | null } | null>
  >;
  pendingComboHubId: string | null;
  setPendingComboHubId: Dispatch<SetStateAction<string | null>>;
  pendingUsagePriority: UsagePriority | null;
  setPendingUsagePriority: Dispatch<SetStateAction<UsagePriority | null>>;
  executionBaseline: ExecutionBaseline;
  setExecutionBaseline: Dispatch<SetStateAction<ExecutionBaseline>>;
  executionBaselineCustomNote: string;
  executionBaselineError: string | null;
  updateExecutionBaseline: (
    mode: ExecutionBaseline,
    customNote?: string,
  ) => Promise<{ ok: boolean; error?: string }>;
  syncExecutionBaseline: (mode: ExecutionBaseline, customNote?: string) => void;
  effortOptions: string[];
  cleanedIds: string[];
  setCleanedIds: Dispatch<SetStateAction<string[]>>;
}

const ShellNavigationContext = createContext<ShellNavigationContextValue | null>(null);

export function ShellNavigationProvider({ children }: { children: ReactNode }) {
  const [lang, setLang] = useLocalPreference<Locale>('lang', 'zh');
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
    ['pg-meridian'],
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
  const [paletteOpen, setPaletteOpen] = useState(false);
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
  const [lensPopoverOpen, setLensPopoverOpen] = useState(false);
  const [overviewPopoverOpen, setOverviewPopoverOpen] = useState(false);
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

  /* Global keyboard shortcuts: Cmd/Ctrl+K, Cmd/Ctrl+B, Cmd/Ctrl+\, Shift+\, 5-tier Esc stack */
  useEffect(() => {
    const resolveScopeEl = (entry: EscapeEntry): Element | null => {
      if (!entry.scopeTarget) return null;
      if (typeof entry.scopeTarget === 'function') return entry.scopeTarget();
      return entry.scopeTarget.current ?? null;
    };

    const isEntryForegroundEligible = (entry: EscapeEntry): boolean => {
      const scopeEl = resolveScopeEl(entry);
      if (scopeEl && scopeEl.closest('[inert], [aria-hidden="true"]')) {
        return false;
      }

      const paletteActive =
        paletteOpenRef.current || Boolean(document.querySelector('.cmd-palette-backdrop'));
      if (paletteActive) {
        return (
          entry.layerId === 'command-palette' ||
          entry.hostSurfaceId === 'command-palette' ||
          Boolean(scopeEl?.closest('.cmd-palette-backdrop'))
        );
      }

      const pendingActive =
        pendingDrawerOpenRef.current || Boolean(document.querySelector('.pending-drawer'));
      if (pendingActive) {
        return (
          entry.layerId === 'pending-drawer' ||
          entry.hostSurfaceId === 'pending-drawer' ||
          Boolean(scopeEl?.closest('.pending-drawer, .vw-modal-scrim'))
        );
      }

      const activePortalScrim = document.querySelector('.vw-overlay-root .vw-modal-scrim');
      if (activePortalScrim) {
        const portalModalLayers = new Set([
          'asset-empty-trash',
          'asset-perm-delete',
          'export-impact',
          'portal-dialog',
          'portal-select',
          'darkroom-select',
          'portal-popover',
        ]);
        return (
          Boolean(scopeEl?.closest('.vw-overlay-root')) ||
          (entry.layerId !== undefined && portalModalLayers.has(entry.layerId))
        );
      }

      const pluginOverlayActive =
        activeOverlayRef.current !== null ||
        Boolean(document.querySelector('.plugin-overlay-layer'));
      if (pluginOverlayActive) {
        if (entry.hostSurfaceId === 'center-stage') return false;
        if (entry.layerId === 'floating-editor') return false;
        if (scopeEl && scopeEl.closest('.center-stage-host')) return false;
        const backgroundStudioLayers = new Set([
          'floating-editor',
          'export-dialog',
          'export-impact',
          'canvas-context-menu',
          'canvas-edge-menu',
          'canvas-comment-composer',
          'canvas-comment-popover',
          'canvas-link-mode',
          'canvas-gesture',
          'canvas-tool',
          'timeline-menu',
          'timeline-gesture',
          'diff-menu',
          'strip-menu',
          'inline-rename',
          'group-rename',
          'right-sheet',
          'read-preview',
          'video-selection',
        ]);
        if (entry.layerId && backgroundStudioLayers.has(entry.layerId)) {
          return false;
        }
      }

      if (entry.tier === 1) {
        const blockingForegroundPopover = document.querySelector(
          '.dk-select-menu, .vw-context-menu, .vw-pop, .composer-popover:not([inert]), .tb-popover-card:not([inert]), .vw-modal-scrim, .plugin-overlay-layer, .cmd-palette, .pending-drawer',
        );
        if (blockingForegroundPopover) return false;
        const rightSheet = document.querySelector('.vw-right-sheet');
        if (
          rightSheet &&
          document.activeElement instanceof Element &&
          rightSheet.contains(document.activeElement)
        ) {
          return false;
        }
      }

      return true;
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (isImeComposingEvent(e)) return;
      const mod = e.metaKey || e.ctrlKey;
      const targetEl = e.target instanceof Element ? e.target : null;
      const modalScrimOpen = Boolean(
        pendingDrawerOpenRef.current ||
          document.querySelector('.vw-overlay-root .vw-modal-scrim'),
      );

      if (mod && e.key.toLowerCase() === 'k') {
        if (modalScrimOpen && !paletteOpenRef.current) return;
        e.preventDefault();
        setPaletteOpen((v) => !v);
        return;
      }

      if (e.key === 'Escape') {
        if (e.repeat || e.defaultPrevented) return;
        const ordered = [...escapeEntriesRef.current]
          .filter(isEntryForegroundEligible)
          .sort((a, b) =>
            a.tier !== b.tier
              ? a.tier - b.tier
              : a.rank !== b.rank
                ? b.rank - a.rank
                : b.id - a.id,
          );
        const runTier = (tier: EscapeTier): boolean => {
          for (const entry of ordered) {
            if (entry.tier !== tier) continue;
            if (entry.handler() !== false) return true;
          }
          return false;
        };

        // Tier 1: FloatingEditor (auto-save & close when foreground)
        if (runTier(1)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        // Tier 2: Popovers / Menus / Sheets / cy-drill / readPreview / Modals / Plugin Overlay
        if (runTier(2)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        const canRunStudioFallback =
          !paletteOpenRef.current &&
          !pendingDrawerOpenRef.current &&
          activeOverlayRef.current === null &&
          !document.querySelector('.vw-modal-scrim, .plugin-overlay-layer, .cmd-palette-backdrop');
        const readPreviewClose = canRunStudioFallback
          ? document.querySelector<HTMLButtonElement>('.read-preview-sheet button')
          : null;
        if (readPreviewClose && !readPreviewClose.closest('[inert], [aria-hidden="true"]')) {
          e.preventDefault();
          e.stopPropagation();
          readPreviewClose.click();
          return;
        }

        // Tier 3: Active page gestures (marquee, draftLink, node drag/resize, timeline drag/trim, inline rename)
        if (runTier(3)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        if (targetEl?.closest('input, textarea, select, [contenteditable]:not([contenteditable="false"])')) {
          return;
        }

        // Tier 4: Active canvas tool (reset to select)
        if (runTier(4)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }

        // Tier 5: Selection
        if (runTier(5)) {
          e.preventDefault();
          e.stopPropagation();
        }
        return;
      }

      const typing = targetEl?.closest('input, textarea, select, [contenteditable]:not([contenteditable="false"])');
      if (typing) return;

      const overlayBlockingGlobalShortcuts =
        paletteOpenRef.current ||
        pendingDrawerOpenRef.current ||
        activeOverlayRef.current !== null ||
        Boolean(
          targetEl?.closest(
            '.vw-overlay-root, .cmd-palette-backdrop, .plugin-overlay-layer, .vw-modal-scrim',
          ),
        ) ||
        Boolean(document.querySelector('.vw-modal-scrim, .cmd-palette-backdrop, .plugin-overlay-layer'));
      if (overlayBlockingGlobalShortcuts) return;

      if (
        e.shiftKey &&
        !mod &&
        !e.altKey &&
        !e.repeat &&
        (e.code === 'Backslash' || e.key === '|' || e.key === '\\')
      ) {
        e.preventDefault();
        toggleFocusMode();
      } else if (mod && e.key.toLowerCase() === 'b') {
        e.preventDefault();
        setLeftCompact((v) => !v);
      } else if (mod && e.key === '\\') {
        e.preventDefault();
        setRightCollapsed((v) => !v);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [setLeftCompact, setRightCollapsed, toggleFocusMode]);

  const effortOptions = useMemo(() => [...EFFORT_OPTIONS], []);

  const value = useMemo<ShellNavigationContextValue>(
    () => ({
      lang,
      setLang,
      space,
      selectSpace,
      rtab,
      setRtab,
      openRightTab,
      videoRightMode,
      setVideoRightMode,
      leftCompact,
      mobileViewport: layoutState.mobileViewport,
      setLeftCompact,
      rightCollapsed,
      setRightCollapsed,
      videoDrawerCollapsed,
      setVideoDrawerCollapsed,
      isFocusMode,
      toggleFocusMode,
      registerEscapeLayer,
      registerPortalOverlay,
      isPortalOverlayInert,
      portalOverlays,
      registerModalInert,
      hasPortalModalInert,
      videoAutoCompact,
      setVideoAutoCompact,
      paletteOpen,
      setPaletteOpen,
      pendingDrawerOpen,
      setPendingDrawerOpen,
      expandedProjectIds,
      setExpandedProjectIds,
      handleToggleProject,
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
      setExecutionBaseline,
      executionBaselineCustomNote,
      executionBaselineError,
      updateExecutionBaseline,
      syncExecutionBaseline,
      effortOptions,
      cleanedIds,
      setCleanedIds,
    }),
    [
      lang,
      setLang,
      space,
      selectSpace,
      rtab,
      openRightTab,
      videoRightMode,
      leftCompact,
      layoutState.mobileViewport,
      rightCollapsed,
      setRightCollapsed,
      videoDrawerCollapsed,
      isFocusMode,
      toggleFocusMode,
      registerEscapeLayer,
      registerPortalOverlay,
      isPortalOverlayInert,
      portalOverlays,
      registerModalInert,
      hasPortalModalInert,
      videoAutoCompact,
      setVideoAutoCompact,
      paletteOpen,
      pendingDrawerOpen,
      expandedProjectIds,
      setExpandedProjectIds,
      handleToggleProject,
      lastStudio,
      activeOverlay,
      deepLinkTarget,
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
      overviewPopoverOpen,
      runningTaskIds,
      model,
      effort,
      preferredTrackMode,
      pendingComboHubId,
      pendingUsagePriority,
      executionBaseline,
      setExecutionBaseline,
      executionBaselineCustomNote,
      executionBaselineError,
      updateExecutionBaseline,
      syncExecutionBaseline,
      effortOptions,
      cleanedIds,
    ],
  );

  return (
    <ShellNavigationContext.Provider value={value}>
      {children}
    </ShellNavigationContext.Provider>
  );
}

export function useShellNavigation(): ShellNavigationContextValue {
  const ctx = useContext(ShellNavigationContext);
  if (!ctx) throw new Error('useShellNavigation must be used inside ShellNavigationProvider');
  return ctx;
}

export function useOptionalShellNavigation(): ShellNavigationContextValue | null {
  return useContext(ShellNavigationContext);
}

/**
 * Registers an Escape handler at the specified priority tier (1..5) while `active` is true.
 * Falls back to a no-op when rendered outside ShellNavigationProvider.
 */
export function useEscapeLayer(
  tier: EscapeTier,
  active: boolean,
  handler: EscapeHandler,
  layerId?: string,
  scopeTarget?: EscapeScopeTarget,
): void {
  const nav = useOptionalShellNavigation();
  const hostSurfaceId = useSurfaceHostId();
  const handlerRef = useRef(handler);
  handlerRef.current = handler;
  const scopeRef = useRef(scopeTarget);
  scopeRef.current = scopeTarget;

  useEffect(() => {
    if (!nav || !active) return;
    return nav.registerEscapeLayer(
      tier,
      () => handlerRef.current(),
      layerId,
      scopeRef.current
        ? () => {
            const target = scopeRef.current;
            if (!target) return null;
            return typeof target === 'function' ? target() : (target.current ?? null);
          }
        : undefined,
      hostSurfaceId,
    );
  }, [nav, tier, active, layerId, hostSurfaceId]);
}

export function usePortalModalInert(active: boolean): void {
  const nav = useOptionalShellNavigation();
  useEffect(() => {
    if (!nav || !active) return;
    return nav.registerModalInert();
  }, [nav, active]);
}
