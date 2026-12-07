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
  type SetStateAction,
} from 'react';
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

interface EscapeEntry {
  id: number;
  tier: EscapeTier;
  handler: EscapeHandler;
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
  setLeftCompact: Dispatch<SetStateAction<boolean>>;
  rightCollapsed: boolean;
  setRightCollapsed: (next: boolean | ((prev: boolean) => boolean)) => void;
  videoDrawerCollapsed: boolean;
  setVideoDrawerCollapsed: Dispatch<SetStateAction<boolean>>;
  toggleFocusMode: () => void;
  registerEscapeLayer: (tier: EscapeTier, handler: EscapeHandler) => () => void;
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
  syncExecutionBaseline: (mode: ExecutionBaseline, customNote?: string) => void;
  effortOptions: string[];
  cleanedIds: string[];
  setCleanedIds: Dispatch<SetStateAction<string[]>>;
}

const ShellNavigationContext = createContext<ShellNavigationContextValue | null>(null);

export function ShellNavigationProvider({ children }: { children: ReactNode }) {
  const [lang, setLang] = useLocalPreference<Locale>('lang', 'zh');
  const [rightCollapsed, setRightCollapsed] = useLocalPreference<boolean>('rightCollapsed', false);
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
  const [leftCompact, setLeftCompact] = useState(false);
  const [videoDrawerCollapsed, setVideoDrawerCollapsed] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [pendingDrawerOpen, setPendingDrawerOpen] = useState(false);
  const [lastStudio, setLastStudio] = useState<StudioId>('code');
  const [activeOverlay, setActiveOverlay] = useState<PluginOverlayId | null>(null);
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
  const [cleanedIds, setCleanedIds] = useState<string[]>([]);

  const baselineTouchedRef = useRef(false);
  const baselineRef = useRef<ExecutionBaseline>('risk_tested');
  const customNoteRef = useRef('');
  const baselineWriteChainRef = useRef<Promise<void>>(Promise.resolve());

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
    if (customNote !== undefined) {
      customNoteRef.current = customNote;
      setExecutionBaselineCustomNote(customNote);
    }
  }, []);

  const setExecutionBaseline = useCallback<Dispatch<SetStateAction<ExecutionBaseline>>>(
    (next) => {
      const nextMode = typeof next === 'function' ? next(baselineRef.current) : next;
      baselineTouchedRef.current = true;
      baselineRef.current = nextMode;
      setExecutionBaselineState(nextMode);
      const serialized = serializeExecutionBaseline(nextMode, customNoteRef.current);
      baselineWriteChainRef.current = baselineWriteChainRef.current
        .then(async () => {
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
        })
        .catch(() => {});
    },
    [],
  );

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', 'dark');
  }, []);

  const prevSpaceRef = useRef<SpaceId>(DEFAULT_SPACE);
  const leftBeforeVideoRef = useRef<boolean | null>(null);
  const focusSnapshotRef = useRef<{
    leftCompact: boolean;
    rightCollapsed: boolean;
    videoDrawerCollapsed: boolean;
  } | null>(null);
  const latestLayoutRef = useRef({
    space: DEFAULT_SPACE as SpaceId,
    leftCompact: false,
    rightCollapsed: false,
    videoDrawerCollapsed: false,
  });
  latestLayoutRef.current = {
    space,
    leftCompact,
    rightCollapsed,
    videoDrawerCollapsed,
  };

  const escapeEntriesRef = useRef<EscapeEntry[]>([]);
  const nextEscapeIdRef = useRef(1);

  const registerEscapeLayer = useCallback((tier: EscapeTier, handler: EscapeHandler) => {
    const id = nextEscapeIdRef.current++;
    escapeEntriesRef.current = [...escapeEntriesRef.current, { id, tier, handler }];
    return () => {
      escapeEntriesRef.current = escapeEntriesRef.current.filter((entry) => entry.id !== id);
    };
  }, []);

  const toggleFocusMode = useCallback(() => {
    const cur = latestLayoutRef.current;
    const isAllCollapsed =
      cur.leftCompact &&
      cur.rightCollapsed &&
      (cur.space !== 'video' || cur.videoDrawerCollapsed);
    const snap = focusSnapshotRef.current;

    if (snap && isAllCollapsed) {
      focusSnapshotRef.current = null;
      setLeftCompact(snap.leftCompact);
      setRightCollapsed(snap.rightCollapsed);
      setVideoDrawerCollapsed(snap.videoDrawerCollapsed);
      return;
    }

    if (isAllCollapsed) {
      focusSnapshotRef.current = null;
      setLeftCompact(false);
      setRightCollapsed(false);
      setVideoDrawerCollapsed(false);
      return;
    }

    focusSnapshotRef.current = {
      leftCompact: cur.leftCompact,
      rightCollapsed: cur.rightCollapsed,
      videoDrawerCollapsed: cur.videoDrawerCollapsed,
    };
    setLeftCompact(true);
    setRightCollapsed(true);
    setVideoDrawerCollapsed(true);
  }, [setRightCollapsed]);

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
          leftBeforeVideoRef.current = leftCompact;
          setLeftCompact(true);
        } else if (next !== 'video' && prev === 'video' && leftBeforeVideoRef.current !== null) {
          setLeftCompact(leftBeforeVideoRef.current);
          leftBeforeVideoRef.current = null;
        }
      }
      if (next === 'video') {
        setVideoRightMode('creation');
        setRtab((p) => (p !== 'assistant' && p !== 'inspector' ? 'inspector' : p));
      } else {
        setRtab((p) => (p === 'assistant' || p === 'inspector' ? 'overview' : p));
      }
    },
    [leftCompact, videoAutoCompact],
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
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing) return;
      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPaletteOpen((v) => !v);
        return;
      }

      if (e.key === 'Escape') {
        if (e.defaultPrevented) return;
        const ordered = [...escapeEntriesRef.current].sort((a, b) =>
          a.tier !== b.tier ? a.tier - b.tier : b.id - a.id,
        );
        const runTier = (tier: EscapeTier): boolean => {
          for (const entry of ordered) {
            if (entry.tier !== tier) continue;
            if (entry.handler() !== false) return true;
          }
          return false;
        };

        // Tier 1: FloatingEditor (auto-save & close)
        if (runTier(1)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        // Tier 2: Popovers / Menus / Sheets / cy-drill / readPreview
        if (runTier(2)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        const readPreviewClose = document.querySelector<HTMLButtonElement>('.read-preview-sheet button');
        if (readPreviewClose) {
          e.preventDefault();
          readPreviewClose.click();
          return;
        }
        if (document.querySelector('.vw-context-menu, .vw-pop, .vw-modal-scrim, aside.vw-right-sheet')) {
          return;
        }

        // Tier 3: Active page gestures (marquee, draftLink, inline create/rename)
        if (runTier(3)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        const targetEl = e.target instanceof Element ? e.target : null;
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

      const targetEl = e.target instanceof Element ? e.target : null;
      const typing = targetEl?.closest('input, textarea, select, [contenteditable]:not([contenteditable="false"])');
      if (typing) return;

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
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [setRightCollapsed, toggleFocusMode]);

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
      setLeftCompact,
      rightCollapsed,
      setRightCollapsed,
      videoDrawerCollapsed,
      setVideoDrawerCollapsed,
      toggleFocusMode,
      registerEscapeLayer,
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
      rightCollapsed,
      setRightCollapsed,
      videoDrawerCollapsed,
      toggleFocusMode,
      registerEscapeLayer,
      videoAutoCompact,
      setVideoAutoCompact,
      paletteOpen,
      pendingDrawerOpen,
      expandedProjectIds,
      setExpandedProjectIds,
      handleToggleProject,
      lastStudio,
      activeOverlay,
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
): void {
  const nav = useOptionalShellNavigation();
  const handlerRef = useRef(handler);
  handlerRef.current = handler;

  useEffect(() => {
    if (!nav || !active) return;
    return nav.registerEscapeLayer(tier, () => handlerRef.current());
  }, [nav, tier, active]);
}
