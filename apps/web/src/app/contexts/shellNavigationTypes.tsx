import {
  createContext,
  useContext,
  type Dispatch,
  type ReactNode,
  type RefObject,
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
import type { Locale } from '../../lib/i18n.ts';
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

export const ESCAPE_LAYER_RANKS: Record<string, number> = {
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

export interface EscapeEntry {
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

export const ShellNavigationContext = createContext<ShellNavigationContextValue | null>(null);
