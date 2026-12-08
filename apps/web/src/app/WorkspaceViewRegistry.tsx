/**
 * Bidirectional 3-column WorkspaceViewRegistry + re-exported StudioDescriptorRegistry:
 * - Active studio registers `leftSlot`, `rightSlot`, and `overviewSummary` without hardcoding shell layout.
 * - Host / plugins register studios via `registerStudioDescriptor(...)` (3rd+ studios such as `research`
 *   render through `CenterStageRouter` and `App` without modifying core shell/router files).
 */
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  useRef,
  type ReactNode,
} from 'react';

export {
  getStudioDescriptor,
  listStudioDescriptors,
  registerStudioDescriptor,
  useStudioDescriptor,
  useStudioDescriptors,
  type FrontendStudioDescriptor,
  type StudioStageRenderProps,
} from './studioDescriptorRegistry.ts';

export interface OverviewSummaryItem {
  id: string;
  category: 'subagent' | 'review' | 'file' | 'terminal' | 'task' | 'artifact';
  title: string;
  meta?: string;
  actionLabel?: string;
  onAction?: () => void;
}

export interface WorkspaceOverviewSummary {
  activeTaskIds?: readonly string[];
  subagentsCount?: number;
  reviewStats?: { additions: number; deletions: number } | null;
  filesCount?: number;
  terminalCount?: number;
  tasksCount?: number;
  artifactsCount?: number;
  items?: OverviewSummaryItem[];
}

export interface WorkspaceSlots {
  exportReady?: boolean;
  leftSlot?: ReactNode;
  rightSlot?: ReactNode;
  overviewSummary?: WorkspaceOverviewSummary | null;
}

interface WorkspaceViewRegistryActions {
  registerSlots: (owner: symbol, next: WorkspaceSlots) => void;
  clearSlots: (owner: symbol) => void;
}

const WorkspaceViewRegistrySlotsContext = createContext<WorkspaceSlots>({});
const ExportReadyContext = createContext(false);
const WorkspaceViewRegistryActionsContext = createContext<WorkspaceViewRegistryActions | null>(null);

export function WorkspaceViewRegistryProvider({ children }: { children: ReactNode }) {
  const [owners, setOwners] = useState(() => new Map<symbol, WorkspaceSlots>());
  const slots = useMemo(() => Object.fromEntries(Array.from(owners.values()).flatMap(owner =>
    Object.entries(owner).filter(([, value]) => value !== undefined),
  )) as WorkspaceSlots, [owners]);
  const registerSlots = useCallback((owner: symbol, next: WorkspaceSlots) => {
    setOwners(previous => new Map(previous).set(owner, next));
  }, []);
  const clearSlots = useCallback((owner: symbol) => {
    setOwners(previous => {
      const next = new Map(previous);
      next.delete(owner);
      return next;
    });
  }, []);

  const actionsValue = useMemo<WorkspaceViewRegistryActions>(
    () => ({ registerSlots, clearSlots }),
    [registerSlots, clearSlots],
  );

  return (
    <WorkspaceViewRegistryActionsContext.Provider value={actionsValue}>
      <WorkspaceViewRegistrySlotsContext.Provider value={slots}>
        <ExportReadyContext.Provider value={slots.exportReady === true}>{children}</ExportReadyContext.Provider>
      </WorkspaceViewRegistrySlotsContext.Provider>
    </WorkspaceViewRegistryActionsContext.Provider>
  );
}

export function useExportReady() {
  return useContext(ExportReadyContext);
}

export function useWorkspaceSlots(): WorkspaceSlots {
  return useContext(WorkspaceViewRegistrySlotsContext);
}

/**
 * Registers `leftSlot`, `rightSlot`, and `overviewSummary` while the active studio is mounted.
 * Pass memoized `slots` so updates only propagate when slot inputs change.
 */
export function useRegisterWorkspaceView(slots: WorkspaceSlots): void {
  const owner = useRef(Symbol());
  const actions = useContext(WorkspaceViewRegistryActionsContext);
  useEffect(() => {
    if (!actions) return;
    actions.registerSlots(owner.current, slots);
  }, [actions, slots]);

  useEffect(() => {
    if (!actions) return;
    return () => {
      actions.clearSlots(owner.current);
    };
  }, [actions]);
}
