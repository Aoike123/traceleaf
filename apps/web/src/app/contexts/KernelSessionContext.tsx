import type { VideoTurnObserver } from '../../contracts/video-studio.ts';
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
  ContextBreakdown,
  DepartmentRecord,
  EmployeeRecord,
  ExecutionTrack,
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
import {
  applyProjectMethodBindingCache,
  resolveActiveWorkspaceId,
  syncProjectMethodBindingForWorkspace,
} from '../hooks/projectMethodBinding.ts';
import {
  deriveAvailableModels,
  resolveConfigCascade,
  type ResolvedCascadeResult,
} from '../hooks/trackResolution.ts';
import {
  type AssistantFocusMode,
  type SteerTurnResult,
} from '../hooks/threadStreamingReducer.ts';
import { useKernelRuntimeBindings } from '../hooks/useThreadStreaming.ts';
import { syncHostStudioDescriptors } from '../registerBuiltinStudios.tsx';
import {
  useTurnQueue,
  type CompletedTurnSignal,
  type QueueItemPinMeta,
} from '../hooks/useTurnQueue.ts';
import {
  useWorkspaceCatalogSync,
  type AtomicJumpTarget,
} from '../hooks/useWorkspaceCatalogSync.ts';
import { useDerivedTelemetry } from '../useDerivedTelemetry.ts';
import { useTauriKernelSync } from '../useTauriKernelSync.ts';
import { useWorkbenchActions } from '../useWorkbenchActions.ts';
import { useOperationsCatalog } from './OperationsCatalogContext.tsx';
import { useShellNavigation } from './ShellNavigationContext.tsx';
import { useThreadMessagesActions } from './ThreadMessagesContext.tsx';
import { useVideoProjectContext, useVideoWorkspaceActions } from './VideoWorkspaceContext.tsx';

export interface KernelSessionContextValue {
  codePort: CodeStudioPort;
  tauriThreads: ThreadSummary[] | null;
  threads: ThreadRecord[];
  branchLeavesByThread: Record<string, string[]>;
  activeThreadId: string | null;
  activeWorktreeId: string | null;
  activeWorkspaceId: string | null;
  projectMethodId: string | null;
  worktree: string;
  selectThread: (threadId: string, studioId?: StudioId | SpaceId) => void;
  jumpToTarget: (target: AtomicJumpTarget) => void;
  forkThread: (threadId: string, fromNodeId: string, title?: string) => Promise<ThreadRecord | null>;
  switchBranch: (threadId: string, leafNodeId: string) => Promise<void>;
  steerTurn: (threadId: string, text: string) => Promise<SteerTurnResult>;
  cancelTurn: (threadId: string) => Promise<void>;
  registerWorkspace: (
    studioId: StudioId,
    rootPath: string,
    displayName?: string,
  ) => Promise<WorkspaceSummary | null>;
  handleSelectVideoProject: (project: VideoProjectEntry) => void;
  handleSelectWorktree: (worktreeId: string, target: SpaceId, workspaceId?: string | null) => void;
  createVideoProject: (label: string) => void;
  createWorktree: (label: string, groupId?: string) => Promise<void>;
  codeQueue: ComposerQueueItem[];
  setCodeQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  getTurnQueue: (scopeKey: string) => ComposerQueueItem[];
  enqueueTurn: (scopeKey: string, text: string, pinMeta?: QueueItemPinMeta) => void;
  removeTurnQueueItem: (scopeKey: string, itemId: string) => void;
  retryTurnQueueHead: (scopeKey: string, fallbackStudio: StudioId) => Promise<boolean>;
  dispatchTurnQueueHead: (scopeKey: string, fallbackStudio: StudioId) => Promise<boolean>;
  activeDepartment: DepartmentRecord | null;
  activeEmployee: EmployeeRecord | null;
  selectEmployee: (employeeOrId: string | EmployeeRecord) => void;
  availableModels: string[];
  activeThread: ThreadRecord | null;
  activeCascade: ResolvedCascadeResult;
  inheritedCascade: ResolvedCascadeResult;
  codeMessages: ThreadTurnMessage[];
  codeSessionCtx: StudioSessionCtx;
  videoSessionCtx: StudioSessionCtx;
  assistantMessages: AssistantMessage[];
  clearAssistantMessages: () => void;
  handleAssistantSend: (
    text: string,
    focus?: VideoFocusSelection | null,
    focusMode?: AssistantFocusMode,
    observer?: VideoTurnObserver,
  ) => Promise<boolean>;
  approveVideoPhaseGate: (nextPhase: string) => Promise<{ ok: boolean; error?: string }>;
  refreshTelemetry: () => void;
  actions: ReturnType<typeof useWorkbenchActions>;
  derived: ReturnType<typeof useDerivedTelemetry>;
  launchCodeRun: (request: PlaybookLaunchRequest) => Promise<void>;
  changeRunTier: (tier: ProfileTierId | null) => Promise<void>;
}

export interface KernelSessionActionsValue {
  selectThread: KernelSessionContextValue['selectThread'];
  jumpToTarget: KernelSessionContextValue['jumpToTarget'];
  forkThread: KernelSessionContextValue['forkThread'];
  switchBranch: KernelSessionContextValue['switchBranch'];
  steerTurn: KernelSessionContextValue['steerTurn'];
  cancelTurn: KernelSessionContextValue['cancelTurn'];
  registerWorkspace: KernelSessionContextValue['registerWorkspace'];
  handleSelectVideoProject: KernelSessionContextValue['handleSelectVideoProject'];
  handleSelectWorktree: KernelSessionContextValue['handleSelectWorktree'];
  createVideoProject: KernelSessionContextValue['createVideoProject'];
  createWorktree: KernelSessionContextValue['createWorktree'];
  enqueueTurn: KernelSessionContextValue['enqueueTurn'];
  removeTurnQueueItem: KernelSessionContextValue['removeTurnQueueItem'];
  retryTurnQueueHead: KernelSessionContextValue['retryTurnQueueHead'];
  dispatchTurnQueueHead: KernelSessionContextValue['dispatchTurnQueueHead'];
  selectEmployee: KernelSessionContextValue['selectEmployee'];
  clearAssistantMessages: KernelSessionContextValue['clearAssistantMessages'];
  handleAssistantSend: KernelSessionContextValue['handleAssistantSend'];
  approveVideoPhaseGate: KernelSessionContextValue['approveVideoPhaseGate'];
  refreshTelemetry: KernelSessionContextValue['refreshTelemetry'];
  launchCodeRun: KernelSessionContextValue['launchCodeRun'];
  changeRunTier: KernelSessionContextValue['changeRunTier'];
  actions: KernelSessionContextValue['actions'];
}

const KernelSessionContext = createContext<KernelSessionContextValue | null>(null);
const KernelSessionActionsContext = createContext<KernelSessionActionsValue | null>(null);

export function KernelSessionProvider({ children }: { children: ReactNode }) {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const videoProject = useVideoProjectContext();
  const videoActions = useVideoWorkspaceActions();
  const { messagesByThreadRef, setMessagesByThread } = useThreadMessagesActions();

  const [tauriTelemetry, setTauriTelemetry] = useState<TelemetryOverview | null>(null);
  const [threads, setThreads] = useState<ThreadRecord[]>([]);
  const [threadNodes, setThreadNodes] = useState<ThreadNode[]>([]);
  const [branchLeavesByThread, setBranchLeavesByThread] = useState<Record<string, string[]>>({});
  const [tauriThreads, setTauriThreads] = useState<ThreadSummary[] | null>(null);
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [tauriRuntimeCalls, setTauriRuntimeCalls] = useState<LlmCallTelemetry[]>([]);
  const [tauriContextByThread, setTauriContextByThread] = useState<Record<string, ContextBreakdown>>({});
  const [selectedCodeWorkspaceId, setSelectedCodeWorkspaceId] = useState<string | null>(null);
  const [activeWorktreeId, setActiveWorktreeId] = useState<string | null>(null);
  const [codeQueue, setCodeQueue] = useState<ComposerQueueItem[]>([]);
  const [completedTurnSignals, setCompletedTurnSignals] = useState<CompletedTurnSignal[]>([]);
  const consumeTurnSignals = useCallback((sequences: Set<number>) => {
    setCompletedTurnSignals(previous => previous.filter(event => !sequences.has(event.seq)));
  }, []);
  const turnCompletionSeqRef = useRef(0);

  const activeThreadIdRef = useRef<string | null>(null);
  const tauriThreadsRef = useRef<ThreadSummary[] | null>(null);
  const activeWorktreeIdRef = useRef(activeWorktreeId);
  activeThreadIdRef.current = activeThreadId;
  tauriThreadsRef.current = tauriThreads;
  activeWorktreeIdRef.current = activeWorktreeId;

  const activeEmployee = useMemo<EmployeeRecord | null>(() => {
    if (ops.employees.length === 0) return null;
    const candidates = ops.employees.filter(emp =>
      emp.view_kind !== 'code' || !selectedCodeWorkspaceId || !emp.workspace_id || emp.workspace_id === selectedCodeWorkspaceId);
    if (nav.activeEmployeeId) {
      const matched = candidates.find((e) => e.id === nav.activeEmployeeId);
      if (matched) return matched;
    }
    return (
      candidates.find((e) => e.view_kind === nav.lastStudio) ??
      null
    );
  }, [nav.activeEmployeeId, nav.lastStudio, ops.employees, selectedCodeWorkspaceId]);

  const activeDepartment = useMemo<DepartmentRecord | null>(() => {
    if (ops.departments.length === 0) return null;
    const deptId = activeEmployee?.department_id ?? nav.activeDepartmentId;
    return (deptId ? ops.departments.find((d) => d.id === deptId) : undefined) ?? ops.departments[0] ?? null;
  }, [activeEmployee?.department_id, nav.activeDepartmentId, ops.departments]);

  const clearOverlay = useCallback(() => nav.setActiveOverlay(null), [nav.setActiveOverlay]);

  const catalog = useWorkspaceCatalogSync({
    ...ops,
    bridge: ops.bridge,
    threads,
    tauriThreads,
    tauriWorkspaces: ops.tauriWorkspaces,
    videoProjects: ops.videoProjects,
    codeProjects: ops.codeProjects,
    activeThreadIdRef,
    setActiveThreadId,
    setActiveWorktreeId,
    setThreads,
    setTauriThreads,
    branchRouting: { endpoints: ops.endpoints, roleRoutes: ops.roleRoutes, comboHubs: ops.comboHubs,
      methodComboBindings: ops.methodComboBindings, model: nav.model, effort: nav.effort,
      projectMethodId: selectedCodeWorkspaceId ? ops.projectMethodBindings[selectedCodeWorkspaceId] : null,
      preferredTrackMode: nav.preferredTrackMode, pendingComboHubId: nav.pendingComboHubId,
      pendingUsagePriority: nav.pendingUsagePriority },
    setExpandedProjectIds: nav.setExpandedProjectIds,
    selectSpace: nav.selectSpace,
    employees: ops.employees,
    activeEmployee,
    setActiveEmployeeId: nav.setActiveEmployeeId,
    setActiveDepartmentId: nav.setActiveDepartmentId,
    setActiveOverlay: clearOverlay,
    selectedCodeWorkspaceId,
    setSelectedCodeWorkspaceId,
    video: videoActions,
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
    setDepartments: ops.setDepartments,
    setEmployees: ops.setEmployees,
    setComboHubs: ops.setComboHubs,
    setMethodComboBindings: ops.setMethodComboBindings,
    setRecentMediaJobs: ops.setRecentMediaJobs,
    setStudioDescriptors: ops.setStudioDescriptors,
    setMediaDriverDescriptors: ops.setMediaDriverDescriptors,
    setLlmProtocolDescriptors: ops.setLlmProtocolDescriptors,
    setCliProtocolDescriptors: ops.setCliProtocolDescriptors,
    setBootstrapCliPresets: ops.setBootstrapCliPresets,
    setResolvedApprovals: ops.setResolvedApprovals,
    setOperationsRevision: ops.refreshOperations,
    setBridgeStatus: ops.setBridgeStatus,
    setBridgeError: ops.setBridgeError,
    setOpsLog: ops.setOpsLog,
    setCodeLog: ops.setCodeLog,
    onTurnCompleted: ({ threadId, turnId, status }) => {
      const signal = { threadId, turnId, status, seq: ++turnCompletionSeqRef.current };
      setCompletedTurnSignals(previous => [...previous, signal]);
    },
  });

  const worktree = activeWorktreeId ?? '';
  const activeStudioId: StudioId = activeEmployee?.view_kind ?? nav.lastStudio;
  const selectedThreadForWorkspace = useMemo(
    () => (activeThreadId ? threads.find((t) => t.id === activeThreadId) ?? null : null),
    [activeThreadId, threads],
  );
  const activeVideoProjectForWorkspace = useMemo(
    () =>
      ops.videoProjects.find((p) => p.id === videoProject.activeVideoProjectId) ??
      ops.videoProjects[0] ??
      null,
    [ops.videoProjects, videoProject.activeVideoProjectId],
  );
  const activeWorkspaceId = useMemo(
    () =>
      resolveActiveWorkspaceId({
        selectedCodeWorkspaceId,
        studioId: activeStudioId,
        activeThread: selectedThreadForWorkspace,
        activeEmployee,
        activeVideoProject: activeVideoProjectForWorkspace,
        worktreeLabel: worktree,
        codeProjects: ops.codeProjects,
        tauriWorkspaces: ops.tauriWorkspaces,
      }),
    [
      activeEmployee,
      activeStudioId,
      selectedCodeWorkspaceId,
      activeVideoProjectForWorkspace,
      ops.codeProjects,
      ops.tauriWorkspaces,
      selectedThreadForWorkspace,
      worktree,
    ],
  );
  const projectMethodId = activeWorkspaceId
    ? (ops.projectMethodBindings[activeWorkspaceId] ?? null)
    : null;

  useEffect(() => {
    if (!activeWorkspaceId) return;
    let cancelled = false;
    void syncProjectMethodBindingForWorkspace(activeWorkspaceId).then((res) => {
      if (cancelled || !res) return;
      ops.setProjectMethodBindings((prev) =>
        applyProjectMethodBindingCache(prev, res.workspaceId, res.methodId),
      );
    });
    return () => {
      cancelled = true;
    };
  }, [activeWorkspaceId, ops.operationsRevision, ops.setProjectMethodBindings]);

  const migrateQueueScopeRef = useRef<
    (fromScopeKey: string, threadId: string, ownerMatch?: import('../hooks/threadStreamingReducer.ts').QueueMigrationOwnerMatch) => void
  >(() => {});
  const onThreadCreatedMigrateQueue = useCallback(
    (
      fromScopeKey: string,
      threadId: string,
      ownerMatch?: import('../hooks/threadStreamingReducer.ts').QueueMigrationOwnerMatch,
    ) => migrateQueueScopeRef.current(fromScopeKey, threadId, ownerMatch),
    [],
  );

  const clearPendingThreadOverrides = useCallback(() => {
    nav.setPendingComboHubId(null);
    nav.setPendingUsagePriority(null);
  }, [nav]);

  useEffect(() => {
    syncHostStudioDescriptors(ops.studioDescriptors);
  }, [ops.studioDescriptors]);

  useEffect(() => {
    nav.setPendingComboHubId(null);
    nav.setPendingUsagePriority(null);
  }, [activeEmployee?.id, nav.setPendingComboHubId, nav.setPendingUsagePriority]);

  const baseActions = useWorkbenchActions({
    ...ops,
    codeWorkspaceId: activeStudioId === 'code' ? activeWorkspaceId : null,
    projectMethodId,
    employees: ops.employees,
    activeEmployee,
    preferredTrackMode: nav.preferredTrackMode,
    pendingComboHubId: nav.pendingComboHubId,
    pendingUsagePriority: nav.pendingUsagePriority,
    onClearPendingThreadOverrides: clearPendingThreadOverrides,
    executionBaseline: nav.executionBaseline,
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
    worktree,
    activeWorktreeId,
    activeVideoProjectId: videoProject.activeVideoProjectId,
    activeVideoProjectIdRef: videoProject.activeVideoProjectIdRef,
    setCodeQueue,
    onThreadCreatedMigrateQueue,
  });

  const turnQueue = useTurnQueue({
    threads,
    messagesByThreadRef,
    completedTurnSignals,
    consumeTurnSignals,
    dispatchQueuedTurn: baseActions.dispatchQueuedTurn,
  });
  migrateQueueScopeRef.current = turnQueue.migrateQueueScope;

  const derived = useDerivedTelemetry({
    ...ops,
    activeProjectMethodId: projectMethodId,
    threads,
    tauriTelemetry,
    tauriThreads,
    tauriRuntimeCalls,
    tauriContextByThread,
    activeThreadId,
    activeEmployeeId: activeEmployee?.id ?? null,
    activeEmployeeRoleId: activeEmployee?.role_id ?? null,
    activeCodeWorkspaceId: activeStudioId === 'code' ? activeWorkspaceId ?? undefined : undefined,
    employees: ops.employees,
    activeVideoProjectId: videoProject.activeVideoProjectId,
    worktree,
    lastStudio: nav.lastStudio,
  });

  const availableModels = useMemo(
    () => deriveAvailableModels(ops.endpoints, ops.comboHubs),
    [ops.comboHubs, ops.endpoints],
  );

  const activeThread = useMemo<ThreadRecord | null>(() => {
    if (activeThreadId) {
      const hit = threads.find((t) => t.id === activeThreadId && !t.archived);
      if (
        hit &&
        hit.studio_id === activeStudioId &&
        (!activeWorkspaceId || hit.workspace_id === activeWorkspaceId) &&
        (!activeEmployee?.id || hit.employee_id === activeEmployee.id) &&
        (activeStudioId !== 'code' ||
          !worktree ||
          hit.isolation_ref === worktree ||
          hit.id === worktree)
      ) {
        return hit;
      }
    }
    if (activeStudioId === 'video') return derived.activeVideoThread;
    if (activeStudioId === 'code') return derived.activeCodeThread;
    return (
      threads.find(
        (t) =>
          !t.archived &&
          t.studio_id === activeStudioId &&
          (!activeWorkspaceId || t.workspace_id === activeWorkspaceId) &&
          (!activeEmployee?.id || t.employee_id === activeEmployee.id),
      ) ?? null
    );
  }, [
    activeEmployee?.id,
    activeStudioId,
    activeThreadId,
    activeWorkspaceId,
    derived.activeCodeThread,
    derived.activeVideoThread,
    threads,
    worktree,
  ]);

  const cascadeThreadInput = useMemo(() => {
    if (activeThread) return activeThread;
    if (nav.pendingComboHubId || nav.pendingUsagePriority) {
      return {
        role_id: activeEmployee?.role_id ?? 'rust_architect',
        studio_id: activeEmployee?.view_kind ?? nav.lastStudio,
        combo_hub_id: nav.pendingComboHubId,
        usage_priority: nav.pendingUsagePriority ?? undefined,
        usage_priority_explicit: Boolean(nav.pendingUsagePriority),
        pinned_pool_id:
          nav.pendingUsagePriority?.mode === 'pinned'
            ? nav.pendingUsagePriority.pool_id
            : null,
        track: { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null } as ExecutionTrack,
      };
    }
    return null;
  }, [
    activeEmployee?.role_id,
    activeEmployee?.view_kind,
    activeThread,
    nav.lastStudio,
    nav.pendingComboHubId,
    nav.pendingUsagePriority,
  ]);

  const inheritedCascade = useMemo<ResolvedCascadeResult>(
    () =>
      resolveConfigCascade({
        thread: null,
        employee: activeEmployee,
        methodId: activeEmployee?.method_id ?? derived.currentRun?.method_id ?? null,
        projectMethodId,
        comboHubs: ops.comboHubs,
        methodComboBindings: ops.methodComboBindings,
        endpoints: ops.endpoints,
        roleRoutes: ops.roleRoutes,
        globalExecutionBaseline: nav.executionBaseline,
      }),
    [
      activeEmployee,
      derived.currentRun?.method_id,
      nav.executionBaseline,
      ops.comboHubs,
      ops.endpoints,
      ops.methodComboBindings,
      ops.roleRoutes,
      projectMethodId,
    ],
  );

  const activeCascade = useMemo<ResolvedCascadeResult>(
    () =>
      resolveConfigCascade({
        thread: cascadeThreadInput,
        employee: activeEmployee,
        methodId: activeEmployee?.method_id ?? derived.currentRun?.method_id ?? null,
        projectMethodId,
        comboHubs: ops.comboHubs,
        methodComboBindings: ops.methodComboBindings,
        endpoints: ops.endpoints,
        roleRoutes: ops.roleRoutes,
        globalExecutionBaseline: nav.executionBaseline,
        requestedModel: nav.model || null,
        requestedEffort: nav.effort,
      }),
    [
      activeEmployee,
      cascadeThreadInput,
      derived.currentRun?.method_id,
      nav.effort,
      nav.executionBaseline,
      nav.model,
      ops.comboHubs,
      ops.endpoints,
      ops.methodComboBindings,
      ops.roleRoutes,
      projectMethodId,
    ],
  );

  const bindings = useKernelRuntimeBindings({
    bridge: ops.bridge,
    endpoints: ops.endpoints,
    roleRoutes: ops.roleRoutes,
    comboHubs: ops.comboHubs,
    activeEmployeeRoleId: activeEmployee?.role_id ?? null,
    activeEmployeeId: activeEmployee?.id ?? null,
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
    codeProjects: ops.codeProjects,
    tauriWorkspaces: ops.tauriWorkspaces,
    video: videoActions,
    derived,
    handleVideoDirectorSend: baseActions.handleVideoDirectorSend,
    handleResolveApproval: baseActions.handleResolveApproval,
    pushMessage: baseActions.pushMessage,
    pendingItems: ops.pendingItems,
    resolvedApprovals: ops.resolvedApprovals,
    setCodeRuns: ops.setCodeRuns,
    refreshOperations: ops.refreshOperations,
    setTauriTelemetry,
    setQuotaCycles: ops.setQuotaCycles,
  });

  const selectEmployee = useCallback(
    (employeeOrId: string | EmployeeRecord) => {
      const emp =
        typeof employeeOrId === 'string'
          ? ops.employees.find((e) => e.id === employeeOrId)
          : employeeOrId;
      if (!emp) return;
      catalog.jumpToTarget({
        studioId: emp.view_kind,
        employeeId: emp.id,
        employee: emp,
        workspaceId: emp.workspace_id,
      });
    },
    [catalog, ops.employees],
  );

  const createVideoProject = useCallback(async (directory: string) => {
    const workspace = await baseActions.handleRegisterWorkspace('video', directory);
    if (workspace) catalog.jumpToTarget({ studioId: 'video', workspaceId: workspace.id });
  }, [baseActions.handleRegisterWorkspace, catalog.jumpToTarget]);

  const value = useMemo<KernelSessionContextValue>(() => ({
    ...bindings,
    tauriThreads,
    threads,
    branchLeavesByThread,
    activeThreadId,
    activeWorktreeId,
    activeWorkspaceId,
    projectMethodId,
    worktree,
    ...catalog,
    createVideoProject,
    forkThread: baseActions.handleForkThread,
    switchBranch: baseActions.handleSwitchBranch,
    steerTurn: baseActions.handleSteerTurn,
    cancelTurn: baseActions.handleCancelTurn,
    registerWorkspace: baseActions.handleRegisterWorkspace,
    codeQueue,
    setCodeQueue,
    getTurnQueue: turnQueue.getTurnQueue,
    enqueueTurn: turnQueue.enqueueTurn,
    removeTurnQueueItem: turnQueue.removeTurnQueueItem,
    retryTurnQueueHead: turnQueue.retryTurnQueueHead,
    dispatchTurnQueueHead: turnQueue.dispatchQueueHead,
    activeDepartment,
    activeEmployee,
    selectEmployee,
    availableModels,
    activeThread,
    activeCascade,
    inheritedCascade,
    actions: baseActions,
    derived,
  }), [createVideoProject, activeCascade, activeDepartment, activeEmployee, activeThread, activeThreadId, activeWorkspaceId, activeWorktreeId, availableModels, baseActions, bindings, branchLeavesByThread, catalog, codeQueue, derived, inheritedCascade, projectMethodId, selectEmployee, tauriThreads, threads, turnQueue.dispatchQueueHead, turnQueue.enqueueTurn, turnQueue.getTurnQueue, turnQueue.removeTurnQueueItem, turnQueue.retryTurnQueueHead, worktree]);

  const actionsValue = useMemo<KernelSessionActionsValue>(() => ({
    selectThread: catalog.selectThread,
    jumpToTarget: catalog.jumpToTarget,
    forkThread: baseActions.handleForkThread,
    switchBranch: baseActions.handleSwitchBranch,
    steerTurn: baseActions.handleSteerTurn,
    cancelTurn: baseActions.handleCancelTurn,
    registerWorkspace: baseActions.handleRegisterWorkspace,
    handleSelectVideoProject: catalog.handleSelectVideoProject,
    handleSelectWorktree: catalog.handleSelectWorktree,
    createVideoProject,
    createWorktree: catalog.createWorktree,
    enqueueTurn: turnQueue.enqueueTurn,
    removeTurnQueueItem: turnQueue.removeTurnQueueItem,
    retryTurnQueueHead: turnQueue.retryTurnQueueHead,
    dispatchTurnQueueHead: turnQueue.dispatchQueueHead,
    selectEmployee,
    clearAssistantMessages: bindings.clearAssistantMessages,
    handleAssistantSend: bindings.handleAssistantSend,
    approveVideoPhaseGate: bindings.approveVideoPhaseGate,
    refreshTelemetry: bindings.refreshTelemetry,
    launchCodeRun: bindings.launchCodeRun,
    changeRunTier: bindings.changeRunTier,
    actions: baseActions,
  }), [baseActions, bindings.approveVideoPhaseGate, bindings.changeRunTier, bindings.clearAssistantMessages, bindings.handleAssistantSend, bindings.launchCodeRun, bindings.refreshTelemetry, createVideoProject, catalog.createWorktree, catalog.handleSelectVideoProject, catalog.handleSelectWorktree, catalog.jumpToTarget, catalog.selectThread, selectEmployee, turnQueue.dispatchQueueHead, turnQueue.enqueueTurn, turnQueue.removeTurnQueueItem, turnQueue.retryTurnQueueHead]);

  return (
    <KernelSessionActionsContext.Provider value={actionsValue}>
      <KernelSessionContext.Provider value={value}>{children}</KernelSessionContext.Provider>
    </KernelSessionActionsContext.Provider>
  );
}

export function useKernelSession(): KernelSessionContextValue {
  const ctx = useContext(KernelSessionContext);
  if (!ctx) throw new Error('useKernelSession must be used inside KernelSessionProvider');
  return ctx;
}

export function useOptionalKernelSession(): KernelSessionContextValue | null {
  return useContext(KernelSessionContext);
}

export function useKernelSessionActions(): KernelSessionActionsValue {
  const ctx = useContext(KernelSessionActionsContext);
  if (!ctx) throw new Error('useKernelSessionActions must be used inside KernelSessionProvider');
  return ctx;
}

export function useOptionalKernelSessionActions(): KernelSessionActionsValue | null {
  return useContext(KernelSessionActionsContext);
}
