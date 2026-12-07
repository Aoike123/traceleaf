import {
  createContext,
  useContext,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type ReactNode,
  type SetStateAction,
} from 'react';
import type {
  ContextBreakdown,
  LlmCallTelemetry,
  PlaybookLaunchRequest,
  ProfileTierId,
  SpaceId,
  StudioId,
  StudioSessionCtx,
  ThreadNode,
  ThreadRecord,
  VideoProjectEntry,
} from '../../contracts/os.ts';
import type { VideoFocusSelection } from '../../contracts/video-studio.ts';
import type { TelemetryOverview, ThreadSummary, WorkspaceSummary } from '../../lib/bridge.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import type { ComposerQueueItem } from '../../shell/Composer.tsx';
import type { AssistantMessage } from '../../shell/right-rail/formatters.ts';
import type { CodeStudioPort } from '../../studios/code/ports/codeStudioPort.ts';
import { useKernelRuntimeBindings } from '../hooks/useThreadStreaming.ts';
import { useWorkspaceCatalogSync } from '../hooks/useWorkspaceCatalogSync.ts';
import { useDerivedTelemetry } from '../useDerivedTelemetry.ts';
import { useTauriKernelSync } from '../useTauriKernelSync.ts';
import { useWorkbenchActions } from '../useWorkbenchActions.ts';
import { useOperationsCatalog } from './OperationsCatalogContext.tsx';
import { useShellNavigation } from './ShellNavigationContext.tsx';
import { useVideoWorkspace } from './VideoWorkspaceContext.tsx';

export interface KernelSessionContextValue {
  codePort: CodeStudioPort;
  tauriThreads: ThreadSummary[] | null;
  threads: ThreadRecord[];
  branchLeavesByThread: Record<string, string[]>;
  activeThreadId: string | null;
  activeWorktreeId: string | null;
  worktree: string;
  selectThread: (threadId: string, studioId?: StudioId | SpaceId) => void;
  forkThread: (threadId: string, fromNodeId: string, title?: string) => Promise<ThreadRecord | null>;
  switchBranch: (threadId: string, leafNodeId: string) => Promise<void>;
  steerTurn: (threadId: string, text: string) => Promise<boolean>;
  cancelTurn: (threadId: string) => Promise<void>;
  registerWorkspace: (
    studioId: StudioId,
    rootPath: string,
    displayName?: string,
  ) => Promise<WorkspaceSummary | null>;
  handleSelectVideoProject: (project: VideoProjectEntry) => void;
  handleSelectWorktree: (worktreeId: string, target: SpaceId) => void;
  createVideoProject: (label: string) => void;
  createWorktree: (label: string, groupId?: string) => void;
  ceoQueue: ComposerQueueItem[];
  setCeoQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  codeQueue: ComposerQueueItem[];
  setCodeQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  codeMessages: ThreadTurnMessage[];
  codeSessionCtx: StudioSessionCtx;
  videoSessionCtx: StudioSessionCtx;
  assistantMessages: AssistantMessage[];
  clearAssistantMessages: () => void;
  handleAssistantSend: (text: string, focus?: VideoFocusSelection | null) => Promise<boolean>;
  approveVideoPhaseGate: (nextPhase: string) => Promise<void>;
  refreshTelemetry: () => void;
  actions: ReturnType<typeof useWorkbenchActions>;
  derived: ReturnType<typeof useDerivedTelemetry>;
  launchCodeRun: (request: PlaybookLaunchRequest) => Promise<void>;
  changeRunTier: (tier: ProfileTierId | null) => Promise<void>;
}

const KernelSessionContext = createContext<KernelSessionContextValue | null>(null);

export function KernelSessionProvider({ children }: { children: ReactNode }) {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const video = useVideoWorkspace();

  const [tauriTelemetry, setTauriTelemetry] = useState<TelemetryOverview | null>(null);
  const [threads, setThreads] = useState<ThreadRecord[]>([]);
  const [threadNodes, setThreadNodes] = useState<ThreadNode[]>([]);
  const [branchLeavesByThread, setBranchLeavesByThread] = useState<Record<string, string[]>>({});
  const [messagesByThread, setMessagesByThread] = useState<Record<string, ThreadTurnMessage[]>>({});
  const [tauriThreads, setTauriThreads] = useState<ThreadSummary[] | null>(null);
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [tauriRuntimeCalls, setTauriRuntimeCalls] = useState<LlmCallTelemetry[]>([]);
  const [tauriContextByThread, setTauriContextByThread] = useState<Record<string, ContextBreakdown>>({});
  const [activeWorktreeId, setActiveWorktreeId] = useState<string | null>(null);
  const [refreshTick, setRefreshTick] = useState(0);
  const [ceoQueue, setCeoQueue] = useState<ComposerQueueItem[]>([]);
  const [codeQueue, setCodeQueue] = useState<ComposerQueueItem[]>([]);

  const activeThreadIdRef = useRef<string | null>(null);
  const tauriThreadsRef = useRef<ThreadSummary[] | null>(null);
  const messagesByThreadRef = useRef<Record<string, ThreadTurnMessage[]>>({});
  const activeWorktreeIdRef = useRef(activeWorktreeId);
  activeThreadIdRef.current = activeThreadId;
  tauriThreadsRef.current = tauriThreads;
  messagesByThreadRef.current = messagesByThread;
  activeWorktreeIdRef.current = activeWorktreeId;

  const catalog = useWorkspaceCatalogSync({
    ...ops,
    bridge: ops.bridge,
    threads,
    tauriThreads,
    tauriWorkspaces: ops.tauriWorkspaces,
    videoProjects: ops.videoProjects,
    codeProjects: ops.codeProjects,
    activeVideoProjectId: video.activeVideoProjectId,
    activeThreadIdRef,
    setActiveThreadId,
    setActiveWorktreeId,
    setThreads,
    setThreadNodes,
    setBranchLeavesByThread,
    setMessagesByThread,
    setRunningTaskIds: nav.setRunningTaskIds,
    setCeoQueue,
    setExpandedProjectIds: nav.setExpandedProjectIds,
    selectSpace: nav.selectSpace,
    video,
  });

  useTauriKernelSync({
    bridge: ops.bridge,
    activeThreadId,
    activeThreadIdRef,
    tauriThreadsRef,
    setActiveThreadId,
    setTauriTelemetry,
    setTauriThreads,
    setTauriWorkspaces: ops.setTauriWorkspaces,
    setTauriRuntimeCalls,
    setTauriContextByThread,
    setThreads,
    setThreadNodes,
    setBranchLeavesByThread,
    setMessagesByThread,
    setEndpoints: ops.setEndpoints,
    setRoleRoutes: ops.setRoleRoutes,
    setPoolStrategies: ops.setPoolStrategies,
    setQuotaCycles: ops.setQuotaCycles,
    setResolvedApprovals: ops.setResolvedApprovals,
    setOperationsRevision: ops.refreshOperations,
    setCeoLog: ops.setCeoLog,
    setCodeLog: ops.setCodeLog,
  });

  const worktree = activeWorktreeId ?? 'wt-os-pool';
  const baseActions = useWorkbenchActions({
    ...ops,
    threads,
    setThreads,
    threadNodes,
    setThreadNodes,
    setBranchLeavesByThread,
    setMessagesByThread,
    messagesByThreadRef,
    tauriThreadsRef,
    activeThreadIdRef,
    setActiveThreadId,
    setTauriThreads,
    setTauriTelemetry,
    model: nav.model,
    effort: nav.effort,
    route: nav.route,
    worktree,
    activeWorktreeId,
    activeVideoProjectId: video.activeVideoProjectId,
    activeVideoProjectIdRef: video.activeVideoProjectIdRef,
    setCeoQueue,
    setCodeQueue,
  });

  const derived = useDerivedTelemetry({
    ...ops,
    threads,
    tauriTelemetry,
    tauriThreads,
    tauriRuntimeCalls,
    tauriContextByThread,
    activeThreadId,
    runningTaskIds: nav.runningTaskIds,
    activeVideoProjectId: video.activeVideoProjectId,
    worktree,
    lastStudio: nav.lastStudio,
    cleanedIds: nav.cleanedIds,
    refreshTick,
  });

  const bindings = useKernelRuntimeBindings({
    bridge: ops.bridge,
    model: nav.model,
    effort: nav.effort,
    worktree,
    lastStudio: nav.lastStudio,
    activeWorktreeIdRef,
    activeThreadIdRef,
    setActiveThreadId,
    setThreads,
    setTauriThreads,
    setMessagesByThread,
    messagesByThread,
    codeProjects: ops.codeProjects,
    tauriWorkspaces: ops.tauriWorkspaces,
    video,
    derived,
    handleVideoDirectorSend: baseActions.handleVideoDirectorSend,
    handleResolveApproval: baseActions.handleResolveApproval,
    pushMessage: baseActions.pushMessage,
    pendingItems: ops.pendingItems,
    setCodeRuns: ops.setCodeRuns,
    refreshOperations: ops.refreshOperations,
    setRefreshTick,
    setTauriTelemetry,
    setQuotaCycles: ops.setQuotaCycles,
  });

  const value = useMemo<KernelSessionContextValue>(() => ({
    ...bindings,
    tauriThreads,
    threads,
    branchLeavesByThread,
    activeThreadId,
    activeWorktreeId,
    worktree,
    ...catalog,
    forkThread: baseActions.handleForkThread,
    switchBranch: baseActions.handleSwitchBranch,
    steerTurn: baseActions.handleSteerTurn,
    cancelTurn: baseActions.handleCancelTurn,
    registerWorkspace: baseActions.handleRegisterWorkspace,
    ceoQueue,
    setCeoQueue,
    codeQueue,
    setCodeQueue,
    actions: baseActions,
    derived,
  }), [activeThreadId, activeWorktreeId, baseActions, bindings, branchLeavesByThread, catalog, ceoQueue, codeQueue, derived, tauriThreads, threads, worktree]);

  return <KernelSessionContext.Provider value={value}>{children}</KernelSessionContext.Provider>;
}

export function useKernelSession(): KernelSessionContextValue {
  const ctx = useContext(KernelSessionContext);
  if (!ctx) throw new Error('useKernelSession must be used inside KernelSessionProvider');
  return ctx;
}

export function useOptionalKernelSession(): KernelSessionContextValue | null {
  return useContext(KernelSessionContext);
}
