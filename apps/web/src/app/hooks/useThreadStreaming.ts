import type { VideoTurnObserver } from '../../contracts/video-studio.ts';
import {
  useCallback,
  useMemo,
  useRef,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from 'react';
import type {
  AttentionItem,
  CliBackend,
  CodeProjectGroup,
  ComboHubRecord,
  EmployeeRecord,
  ExecutionBaseline,
  ExecutionTrack,
  MethodComboBinding,
  PlaybookLaunchRequest,
  PlaybookRun,
  PoolEndpoint,
  ProfileTierId,
  RoleRoute,
  StudioId,
  StudioSessionCtx,
  ThreadNode,
  ThreadRecord,
  UsagePriority,
} from '../../contracts/os.ts';
import type { VideoFocusSelection } from '../../contracts/video-studio.ts';
import {
  getTelemetryOverview,
  launchPlaybookRun,
  setRunTier,
  type RuntimeBridgeInfo,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../../lib/bridge.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import type { ComposerQueueItem } from '../../shell/Composer.tsx';
import type { AssistantMessage } from '../../shell/right-rail/formatters.ts';
import { createCodeStudioPort } from '../../studios/code/ports/codeStudioPort.ts';
import type { VideoWorkspaceStableActions } from '../contexts/VideoWorkspaceContext.tsx';
import {
  approveVideoPhaseGateAction,
  buildCodeSessionCtx,
  buildCodeThreadRecord,
  buildVideoSessionCtx,
  cancelTurnAction,
  executeCodeTurnSend,
  executeQueuedTurnDispatch,
  executeVideoDirectorTurnSend,
  forkThreadAction,
  resolveAssistantFocus,
  resolveCodeWorkspaceId,
  selectScopedThread,
  steerTurnAction,
  switchBranchAction,
  toAssistantMessages,
  type AssistantFocusMode,
  type QueueMigrationOwnerMatch,
} from './threadStreamingReducer.ts';
import type { QueuedDispatchTarget } from './useTurnQueue.ts';
import {
  buildExecutionTrack,
  clampEffort,
  deriveAvailableModels,
  EFFORT_LADDER,
  resolveConfigCascade,
  resolveRoute,
} from './trackResolution.ts';

export {
  buildExecutionTrack, clampEffort, deriveAvailableModels, EFFORT_LADDER, resolveCodeWorkspaceId, resolveConfigCascade, resolveRoute, selectScopedThread,
};

export interface UseThreadStreamingParams {
  bridge: RuntimeBridgeInfo;
  endpoints: PoolEndpoint[];
  roleRoutes: RoleRoute[];
  comboHubs?: ComboHubRecord[];
  methodComboBindings?: MethodComboBinding[];
  projectMethodId?: string | null;
  employees?: EmployeeRecord[];
  activeEmployee?: EmployeeRecord | null;
  preferredTrackMode?: { mode: ExecutionTrack['track']; backend?: CliBackend | null } | null;
  pendingComboHubId?: string | null;
  pendingUsagePriority?: UsagePriority | null;
  onClearPendingThreadOverrides?: () => void;
  executionBaseline?: ExecutionBaseline;
  threads: ThreadRecord[];
  setThreads: Dispatch<SetStateAction<ThreadRecord[]>>;
  threadNodes: ThreadNode[];
  setThreadNodes: Dispatch<SetStateAction<ThreadNode[]>>;
  setBranchLeavesByThread: Dispatch<SetStateAction<Record<string, string[]>>>;
  setMessagesByThread: Dispatch<SetStateAction<Record<string, ThreadTurnMessage[]>>>;
  messagesByThreadRef: MutableRefObject<Record<string, ThreadTurnMessage[]>>;
  codeProjects: CodeProjectGroup[];
  tauriWorkspaces: WorkspaceSummary[];
  tauriThreadsRef: MutableRefObject<ThreadSummary[] | null>;
  activeThreadIdRef: MutableRefObject<string | null>;
  setActiveThreadId: Dispatch<SetStateAction<string | null>>;
  setTauriThreads: Dispatch<SetStateAction<ThreadSummary[] | null>>;
  setTauriTelemetry: Dispatch<SetStateAction<TelemetryOverview | null>>;
  model: string;
  effort: string;
  worktree: string;
  activeWorktreeId: string | null;
  codeWorkspaceId?: string | null;
  activeVideoProjectId: string;
  activeVideoProjectIdRef: MutableRefObject<string>;
  codeRuns: Record<string, PlaybookRun>;
  setCodeRuns: Dispatch<SetStateAction<Record<string, PlaybookRun>>>;
  setCodeQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  onThreadCreatedMigrateQueue?: (
    fromScopeKey: string,
    threadId: string,
    ownerMatch?: QueueMigrationOwnerMatch,
  ) => void;
  pushMessage: (target: 'ops' | 'code', text: string) => void;
}

export function useThreadStreaming(p: UseThreadStreamingParams) {
  const pRef = useRef(p);
  pRef.current = p;

  const handleForkThread = useCallback(
    (threadId: string, fromNodeId: string, title?: string) =>
      forkThreadAction(pRef.current, threadId, fromNodeId, title),
    [],
  );
  const handleSwitchBranch = useCallback(
    (threadId: string, leafNodeId: string) => switchBranchAction(pRef.current, threadId, leafNodeId),
    [],
  );
  const handleSteerTurn = useCallback(
    (threadId: string, text: string) => steerTurnAction(pRef.current, threadId, text),
    [],
  );
  const handleCancelTurn = useCallback(
    (threadId: string) => cancelTurnAction(pRef.current, threadId),
    [],
  );

  const handleCodeSend = useCallback(
    (text: string, resolved?: (id: string) => void, error?: (message: string) => void) =>
      executeCodeTurnSend(() => pRef.current, text, resolved, error),
    [],
  );

  const handleVideoDirectorSend = useCallback(
    (
      text: string,
      workspaceId: string | undefined,
      focusLabel?: string,
      focusJson?: Record<string, unknown>,
      preferredThreadId?: string | null,
      observer?: VideoTurnObserver,
    ) =>
      executeVideoDirectorTurnSend(
        () => pRef.current,
        text,
        workspaceId,
        focusLabel,
        focusJson,
        preferredThreadId,
        observer,
      ),
    [],
  );

  const dispatchQueuedTurn = useCallback(
    (target: QueuedDispatchTarget) => executeQueuedTurnDispatch(() => pRef.current, target),
    [],
  );

  return useMemo(
    () => ({
      handleCodeSend,
      handleVideoDirectorSend,
      dispatchQueuedTurn,
      handleForkThread,
      handleSwitchBranch,
      handleSteerTurn,
      handleCancelTurn,
    }),
    [
      dispatchQueuedTurn,
      handleCancelTurn,
      handleCodeSend,
      handleForkThread,
      handleSteerTurn,
      handleSwitchBranch,
      handleVideoDirectorSend,
    ],
  );
}

export interface UseKernelRuntimeBindingsParams {
  bridge: RuntimeBridgeInfo;
  endpoints?: PoolEndpoint[];
  roleRoutes?: RoleRoute[];
  comboHubs?: ComboHubRecord[];
  activeEmployeeRoleId?: string | null;
  activeEmployeeId?: string | null;
  model: string;
  effort: string;
  worktree: string;
  lastStudio: StudioId;
  activeWorktreeIdRef: MutableRefObject<string | null>;
  activeThreadIdRef: MutableRefObject<string | null>;
  setActiveThreadId: Dispatch<SetStateAction<string | null>>;
  setThreads: Dispatch<SetStateAction<ThreadRecord[]>>;
  setTauriThreads: Dispatch<SetStateAction<ThreadSummary[] | null>>;
  setMessagesByThread: Dispatch<SetStateAction<Record<string, ThreadTurnMessage[]>>>;
  messagesByThread?: Record<string, ThreadTurnMessage[]>;
  codeProjects: CodeProjectGroup[];
  tauriWorkspaces: WorkspaceSummary[];
  video: VideoWorkspaceStableActions;
  derived: {
    codeWorkspaceId?: string;
    activeCodeThread?: ThreadRecord | ThreadSummary | null;
    activeVideoProject: { workspaceId?: string; rootPath?: string };
    activeVideoThread?: ThreadRecord | ThreadSummary | null;
    currentRun?: PlaybookRun;
    currentStep?: { owner_role: string };
  };
  handleVideoDirectorSend: (
    text: string,
    workspaceId: string | undefined,
    focusLabel?: string,
    focusJson?: Record<string, unknown>,
    preferredThreadId?: string | null,
      observer?: VideoTurnObserver,
  ) => Promise<boolean>;
  handleResolveApproval: (id: string, decision: string, payload?: Record<string, unknown>) => Promise<{ ok: boolean; error?: string }>;
  pushMessage: (target: 'ops' | 'code', text: string) => void;
  pendingItems: AttentionItem[] | undefined;
  resolvedApprovals?: Record<string, string>;
  setCodeRuns: Dispatch<SetStateAction<Record<string, PlaybookRun>>>;
  refreshOperations: () => void;
  setTauriTelemetry: Dispatch<SetStateAction<TelemetryOverview | null>>;
  setQuotaCycles: (cycles: TelemetryOverview['quota_cycles']) => void;
}

export function useKernelRuntimeBindings(p: UseKernelRuntimeBindingsParams) {
  const binding = useRef(p);
  binding.current = p;
  const modelRef = useRef(p.model);
  const effortRef = useRef(p.effort);
  const endpointsRef = useRef(p.endpoints ?? []);
  const roleRoutesRef = useRef(p.roleRoutes ?? []);
  const comboHubsRef = useRef(p.comboHubs ?? []);
  const activeEmployeeRoleIdRef = useRef(p.activeEmployeeRoleId ?? null);
  modelRef.current = p.model;
  effortRef.current = p.effort;
  endpointsRef.current = p.endpoints ?? [];
  roleRoutesRef.current = p.roleRoutes ?? [];
  comboHubsRef.current = p.comboHubs ?? [];
  activeEmployeeRoleIdRef.current = p.activeEmployeeRoleId ?? null;

  const codePort = useMemo(
    () =>
      createCodeStudioPort(p.bridge.kernelConnected, {
        getDefaultTrack: () =>
          buildExecutionTrack({
            endpoints: endpointsRef.current, roleRoutes: roleRoutesRef.current,
            roleId: activeEmployeeRoleIdRef.current || 'rust_architect', studioId: 'code',
            mode: 'adaptive', model: modelRef.current, effort: effortRef.current,
          }).track,
        onThreadCreated: (threadId, ctx) => {
          const track = buildExecutionTrack({
            endpoints: endpointsRef.current, roleRoutes: roleRoutesRef.current,
            roleId: ctx.role_id || activeEmployeeRoleIdRef.current || 'rust_architect', studioId: 'code',
            mode: 'adaptive', model: modelRef.current, effort: effortRef.current,
          }).track;
          const next = buildCodeThreadRecord({
            threadId, ctx, track, fallbackIsolationRef: p.activeWorktreeIdRef.current,
          });
          p.setThreads((prev) => (prev.some((t) => t.id === threadId) ? prev : [next, ...prev]));
          p.setTauriThreads((prev) => ((prev ?? []).some((t) => t.id === threadId) ? (prev ?? []) : [next, ...(prev ?? [])]));
          if (binding.current.derived.codeWorkspaceId === ctx.workspace_id &&
              (binding.current.activeEmployeeId ?? null) === (ctx.focus_json?.employee_id ?? null) &&
              p.activeWorktreeIdRef.current === ctx.focus_json?.worktree) {
            p.activeThreadIdRef.current = threadId;
            p.setActiveThreadId(threadId);
          }
        },
      }),
    [p.activeThreadIdRef, p.activeWorktreeIdRef, p.bridge.kernelConnected, p.setActiveThreadId, p.setTauriThreads, p.setThreads],
  );

  const launchCodeRun = useCallback(
    async (request: PlaybookLaunchRequest) => {
      const run = await launchPlaybookRun(request);
      p.setCodeRuns((prev) => ({ ...prev, [request.worktree_id]: run }));
      p.refreshOperations();
    },
    [p.refreshOperations, p.setCodeRuns],
  );

  const changeRunTier = useCallback(
    async (tier: ProfileTierId | null) => {
      if (!p.derived.currentRun || !p.derived.currentStep) return;
      const updated = await setRunTier(p.derived.currentRun.id, p.derived.currentStep.owner_role, tier);
      if (p.lastStudio === 'code') p.setCodeRuns((prev) => ({ ...prev, [p.worktree]: updated }));
      p.refreshOperations();
    },
    [p.derived.currentRun, p.derived.currentStep, p.lastStudio, p.refreshOperations, p.setCodeRuns, p.worktree],
  );

  const handleAssistantSend = useCallback(
    async (
      text: string,
      focusOverride?: VideoFocusSelection | null,
      focusMode: AssistantFocusMode = 'inherit',
      observer?: VideoTurnObserver,
    ): Promise<boolean> => {
      const latestVideo = p.video.getLatest();
      const focus = resolveAssistantFocus(focusOverride, latestVideo.videoFocusSelection, focusMode);
      return p.handleVideoDirectorSend(
        text,
        p.derived.activeVideoProject.workspaceId,
        focus?.label,
        focus
          ? { kind: focus.kind, id: focus.id, label: focus.label, nodeKind: focus.nodeKind, params: focus.params }
          : undefined,
        p.derived.activeVideoThread?.id ?? null,
        observer,
      );
    },
    [p.derived.activeVideoProject.workspaceId, p.derived.activeVideoThread?.id, p.handleVideoDirectorSend, p.video],
  );

  const approveVideoPhaseGate = useCallback(
    async (nextPhase: string) => {
      const latestVideo = p.video.getLatest();
      return approveVideoPhaseGateAction({
        nextPhase,
        workspaceId: p.derived.activeVideoProject.workspaceId ?? null,
        threadId: p.derived.activeVideoThread?.id ?? null,
        workflow: latestVideo.videoWorkflow,
        pendingItems: p.pendingItems,
        resolvedApprovals: p.resolvedApprovals,
        handleResolveApproval: p.handleResolveApproval,
        setVideoWorkflow: p.video.setVideoWorkflow,
        pushMessage: p.pushMessage,
      });
    },
    [p.derived.activeVideoProject.workspaceId, p.derived.activeVideoThread?.id, p.handleResolveApproval, p.pendingItems, p.pushMessage, p.resolvedApprovals, p.video],
  );

  const clearAssistantMessages = useCallback(() => {
    const vidThreadId = p.derived.activeVideoThread?.id;
    if (vidThreadId) p.setMessagesByThread((prev) => ({ ...prev, [vidThreadId]: [] }));
  }, [p.derived.activeVideoThread?.id, p.setMessagesByThread]);

  const refreshTelemetry = useCallback(() => {
    p.refreshOperations();
    if (p.bridge.mode === 'tauri') {
      void getTelemetryOverview(p.activeThreadIdRef.current)
        .then((next) => {
          p.setTauriTelemetry(next);
          p.setQuotaCycles(next.quota_cycles);
        })
        .catch(() => {});
    }
  }, [p.activeThreadIdRef, p.bridge.mode, p.refreshOperations, p.setQuotaCycles, p.setTauriTelemetry]);

  const codeSessionCtx = useMemo<StudioSessionCtx>(
    () =>
      buildCodeSessionCtx({
        kernelConnected: p.bridge.kernelConnected,
        codeProjects: p.codeProjects,
        tauriWorkspaces: p.tauriWorkspaces,
        worktree: p.worktree,
        codeWorkspaceId: p.derived.codeWorkspaceId,
        activeCodeThread: p.derived.activeCodeThread,
        activeEmployeeRoleId: p.activeEmployeeRoleId,
        activeEmployeeId: p.activeEmployeeId,
      }),
    [p.activeEmployeeId, p.activeEmployeeRoleId, p.bridge.kernelConnected, p.codeProjects, p.derived.activeCodeThread, p.derived.codeWorkspaceId, p.tauriWorkspaces, p.worktree],
  );

  const videoSessionCtx = useMemo<StudioSessionCtx>(
    () =>
      buildVideoSessionCtx({
        activeVideoProject: p.derived.activeVideoProject,
        activeVideoThread: p.derived.activeVideoThread,
        tauriWorkspaces: p.tauriWorkspaces,
        focusSelection: null,
      }),
    [p.derived.activeVideoProject, p.derived.activeVideoThread, p.tauriWorkspaces],
  );

  const assistantMessages = useMemo<AssistantMessage[]>(
    () =>
      toAssistantMessages(
        p.derived.activeVideoThread?.id && p.messagesByThread
          ? p.messagesByThread[p.derived.activeVideoThread.id]
          : undefined,
      ),
    [p.derived.activeVideoThread?.id, p.messagesByThread],
  );

  const codeMessages = useMemo<ThreadTurnMessage[]>(
    () =>
      p.derived.activeCodeThread?.id && p.messagesByThread
        ? p.messagesByThread[p.derived.activeCodeThread.id] ?? []
        : [],
    [p.derived.activeCodeThread?.id, p.messagesByThread],
  );

  return useMemo(
    () => ({
      codePort,
      launchCodeRun,
      changeRunTier,
      handleAssistantSend,
      approveVideoPhaseGate,
      clearAssistantMessages,
      refreshTelemetry,
      codeSessionCtx,
      videoSessionCtx,
      assistantMessages,
      codeMessages,
    }),
    [
      approveVideoPhaseGate,
      assistantMessages,
      changeRunTier,
      codeMessages,
      codePort,
      codeSessionCtx,
      clearAssistantMessages,
      handleAssistantSend,
      launchCodeRun,
      refreshTelemetry,
      videoSessionCtx,
    ],
  );
}
