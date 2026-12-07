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
  leftSlot?: ReactNode;
  rightSlot?: ReactNode;
  overviewSummary?: WorkspaceOverviewSummary | null;
}

interface WorkspaceViewRegistryActions {
  registerSlots: (next: WorkspaceSlots) => void;
  clearSlots: () => void;
}

const WorkspaceViewRegistrySlotsContext = createContext<WorkspaceSlots>({});
const WorkspaceViewRegistryActionsContext = createContext<WorkspaceViewRegistryActions | null>(null);

export function WorkspaceViewRegistryProvider({ children }: { children: ReactNode }) {
  const [slots, setSlots] = useState<WorkspaceSlots>({});
  const registerSlots = useCallback((next: WorkspaceSlots) => {
    setSlots(next);
  }, []);
  const clearSlots = useCallback(() => {
    setSlots({});
  }, []);

  const actionsValue = useMemo<WorkspaceViewRegistryActions>(
    () => ({ registerSlots, clearSlots }),
    [registerSlots, clearSlots],
  );

  return (
    <WorkspaceViewRegistryActionsContext.Provider value={actionsValue}>
      <WorkspaceViewRegistrySlotsContext.Provider value={slots}>
        {children}
      </WorkspaceViewRegistrySlotsContext.Provider>
    </WorkspaceViewRegistryActionsContext.Provider>
  );
}

export function useWorkspaceSlots(): WorkspaceSlots {
  return useContext(WorkspaceViewRegistrySlotsContext);
}

/**
 * Registers `leftSlot`, `rightSlot`, and `overviewSummary` while the active studio is mounted.
 * Pass memoized `slots` so updates only propagate when slot inputs change.
 */
export function useRegisterWorkspaceView(slots: WorkspaceSlots): void {
  const actions = useContext(WorkspaceViewRegistryActionsContext);
  useEffect(() => {
    if (!actions) return;
    actions.registerSlots(slots);
  }, [actions, slots]);

  useEffect(() => {
    if (!actions) return;
    return () => {
      actions.clearSlots();
    };
  }, [actions]);
}
