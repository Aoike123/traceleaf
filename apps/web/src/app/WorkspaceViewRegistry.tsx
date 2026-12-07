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

interface WorkspaceViewRegistryValue {
  slots: WorkspaceSlots;
  registerSlots: (next: WorkspaceSlots) => void;
  clearSlots: () => void;
}

const WorkspaceViewRegistryContext = createContext<WorkspaceViewRegistryValue | null>(null);

export function WorkspaceViewRegistryProvider({ children }: { children: ReactNode }) {
  const [slots, setSlots] = useState<WorkspaceSlots>({});
  const registerSlots = useCallback((next: WorkspaceSlots) => {
    setSlots(next);
  }, []);
  const clearSlots = useCallback(() => {
    setSlots({});
  }, []);

  const value = useMemo<WorkspaceViewRegistryValue>(
    () => ({ slots, registerSlots, clearSlots }),
    [slots, registerSlots, clearSlots],
  );

  return (
    <WorkspaceViewRegistryContext.Provider value={value}>
      {children}
    </WorkspaceViewRegistryContext.Provider>
  );
}

export function useWorkspaceSlots(): WorkspaceSlots {
  const ctx = useContext(WorkspaceViewRegistryContext);
  return ctx?.slots ?? {};
}

/**
 * Registers `leftSlot`, `rightSlot`, and `overviewSummary` while the active studio is mounted.
 * Pass memoized `slots` so updates only propagate when slot inputs change.
 */
export function useRegisterWorkspaceView(slots: WorkspaceSlots): void {
  const ctx = useContext(WorkspaceViewRegistryContext);
  useEffect(() => {
    if (!ctx) return;
    ctx.registerSlots(slots);
  }, [ctx, slots]);

  useEffect(() => {
    if (!ctx) return;
    return () => {
      ctx.clearSlots();
    };
  }, [ctx]);
}
