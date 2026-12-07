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
import type { KnownStudioId, RightTabId, SpaceId } from '../../contracts/os.ts';
import type { Locale } from '../../lib/i18n.ts';
import {
  DEFAULT_EFFORT,
  DEFAULT_MODEL,
  DEFAULT_RIGHT_TAB,
  DEFAULT_ROUTE,
  DEFAULT_SPACE,
  EFFORT_OPTIONS,
  MODEL_OPTIONS,
  ROUTE_OPTIONS,
} from '../../lib/studio-options.ts';
import { useLocalPreference } from '../useLocalPreference.ts';

export type CeoTab = '收件箱' | '账号产线' | '部门日报';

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
  videoAutoCompact: boolean;
  setVideoAutoCompact: (next: boolean | ((prev: boolean) => boolean)) => void;
  paletteOpen: boolean;
  setPaletteOpen: Dispatch<SetStateAction<boolean>>;
  expandedProjectIds: string[];
  setExpandedProjectIds: (next: string[] | ((prev: string[]) => string[])) => void;
  handleToggleProject: (projectId: string) => void;
  lastStudio: KnownStudioId;
  ceoTab: CeoTab;
  setCeoTab: Dispatch<SetStateAction<CeoTab>>;
  runningTaskIds: string[];
  setRunningTaskIds: Dispatch<SetStateAction<string[]>>;
  model: string;
  setModel: Dispatch<SetStateAction<string>>;
  effort: string;
  setEffort: Dispatch<SetStateAction<string>>;
  route: string;
  setRoute: Dispatch<SetStateAction<string>>;
  modelOptions: string[];
  effortOptions: string[];
  routeOptions: string[];
  cleanedIds: string[];
  setCleanedIds: Dispatch<SetStateAction<string[]>>;
}

const ShellNavigationContext = createContext<ShellNavigationContextValue | null>(null);

export function ShellNavigationProvider({ children }: { children: ReactNode }) {
  const [lang, setLang] = useLocalPreference<Locale>('lang', 'zh');
  const [rightCollapsed, setRightCollapsed] = useLocalPreference<boolean>('rightCollapsed', false);
  const [videoAutoCompact, setVideoAutoCompact] = useLocalPreference<boolean>(
    'videoAutoCompact',
    true,
  );
  const [expandedProjectIds, setExpandedProjectIds] = useLocalPreference<string[]>(
    'expandedProjectIds',
    ['pg-meridian'],
  );

  const [space, setSpace] = useState<SpaceId>(DEFAULT_SPACE);
  const [rtab, setRtab] = useState<RightTabId>(DEFAULT_RIGHT_TAB);
  const [videoRightMode, setVideoRightMode] = useState<'creation' | 'telemetry'>('creation');
  const [leftCompact, setLeftCompact] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [lastStudio, setLastStudio] = useState<KnownStudioId>('video');
  const [ceoTab, setCeoTab] = useState<CeoTab>('收件箱');
  const [runningTaskIds, setRunningTaskIds] = useState<string[]>([]);
  const [model, setModel] = useState(DEFAULT_MODEL);
  const [effort, setEffort] = useState(DEFAULT_EFFORT);
  const [route, setRoute] = useState(DEFAULT_ROUTE);
  const [cleanedIds, setCleanedIds] = useState<string[]>([]);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', 'dark');
  }, []);

  const prevSpaceRef = useRef<SpaceId>(DEFAULT_SPACE);
  const leftBeforeVideoRef = useRef<boolean | null>(null);

  const selectSpace = useCallback(
    (next: SpaceId) => {
      const prev = prevSpaceRef.current;
      prevSpaceRef.current = next;
      setSpace(next);
      if (next === 'video' || next === 'code') setLastStudio(next);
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

  /* Global keyboard shortcuts: Cmd/Ctrl+K, Cmd/Ctrl+B, Cmd/Ctrl+\, Escape */
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPaletteOpen((v) => !v);
        return;
      }
      if (e.key === 'Escape') {
        setPaletteOpen(false);
        return;
      }
      const tag = (e.target as HTMLElement | null)?.tagName?.toLowerCase();
      if (tag === 'input' || tag === 'textarea' || tag === 'select') return;
      if (mod && e.key.toLowerCase() === 'b') {
        e.preventDefault();
        setLeftCompact((v) => !v);
      } else if (mod && e.key === '\\') {
        e.preventDefault();
        setRightCollapsed((v) => !v);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [setRightCollapsed]);

  const modelOptions = useMemo(() => [...MODEL_OPTIONS], []);
  const effortOptions = useMemo(() => [...EFFORT_OPTIONS], []);
  const routeOptions = useMemo(() => [...ROUTE_OPTIONS], []);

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
      videoAutoCompact,
      setVideoAutoCompact,
      paletteOpen,
      setPaletteOpen,
      expandedProjectIds,
      setExpandedProjectIds,
      handleToggleProject,
      lastStudio,
      ceoTab,
      setCeoTab,
      runningTaskIds,
      setRunningTaskIds,
      model,
      setModel,
      effort,
      setEffort,
      route,
      setRoute,
      modelOptions,
      effortOptions,
      routeOptions,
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
      videoAutoCompact,
      setVideoAutoCompact,
      paletteOpen,
      expandedProjectIds,
      setExpandedProjectIds,
      handleToggleProject,
      lastStudio,
      ceoTab,
      runningTaskIds,
      model,
      effort,
      route,
      modelOptions,
      effortOptions,
      routeOptions,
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
