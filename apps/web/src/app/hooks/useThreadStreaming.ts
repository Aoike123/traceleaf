import { useCallback, useMemo, useRef, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';
import type {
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
  formatBridgeError,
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
import type { VideoWorkspaceContextValue } from '../contexts/VideoWorkspaceContext.tsx';
import {
  buildCodeSessionCtx,
  buildCodeThreadRecord,
  buildVideoSessionCtx,
  cancelTurnAction,
  dispatchStudioTurnAction,
  forkThreadAction,
  resolveAssistantFocus,
  resolveCodeWorkspaceId,
  selectScopedThread,
  steerTurnAction,
  switchBranchAction,
  toAssistantMessages,
  type AssistantFocusMode,
} from './threadStreamingReducer.ts';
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
  activeVideoProjectId: string;
  activeVideoProjectIdRef: MutableRefObject<string>;
  codeRuns: Record<string, PlaybookRun>;
  setCodeRuns: Dispatch<SetStateAction<Record<string, PlaybookRun>>>;
  setCodeQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  onThreadCreatedMigrateQueue?: (fromScopeKey: string, threadId: string) => void;
  pushMessage: (target: 'ops' | 'code', text: string) => void;
}

export function useThreadStreaming(p: UseThreadStreamingParams) {
  const dispatchDeps = {
    ...p,
    comboHubs: p.comboHubs ?? [],
    methodComboBindings: p.methodComboBindings ?? [],
    projectMethodId: p.projectMethodId ?? null,
  };

  const handleForkThread = (threadId: string, fromNodeId: string, title?: string) =>
    forkThreadAction(p, threadId, fromNodeId, title);
  const handleSwitchBranch = (threadId: string, leafNodeId: string) =>
    switchBranchAction(p, threadId, leafNodeId);
  const handleSteerTurn = (threadId: string, text: string) =>
    steerTurnAction(p, threadId, text);
  const handleCancelTurn = (threadId: string) => cancelTurnAction(p, threadId);

  const handleCodeSend = async (text: string) => {
    const previousRun = p.codeRuns[p.worktree];
    const worktreeLabel = p.activeWorktreeId ?? p.worktree;
    const activeThread = (p.tauriThreadsRef.current ?? []).find((t) => t.id === p.activeThreadIdRef.current);
    const workspaceId = resolveCodeWorkspaceId({ worktreeLabel, codeProjects: p.codeProjects, tauriWorkspaces: p.tauriWorkspaces, activeThread });
    const sent = await dispatchStudioTurnAction(dispatchDeps, {
      target: 'code',
      studioId: 'code',
      roleId: p.activeEmployee?.view_kind === 'code' ? p.activeEmployee.role_id : 'rust_architect',
      title: `Code · ${worktreeLabel}`,
      text,
      focusJson: { worktree: worktreeLabel, model: p.model, effort: p.effort, source: 'code_studio' },
      focusLabel: worktreeLabel,
      isolationRef: worktreeLabel,
      workspaceId,
    });
    if (!sent) return false;
    if (p.activeThreadIdRef.current) {
      p.onThreadCreatedMigrateQueue?.(`code:${worktreeLabel}`, p.activeThreadIdRef.current);
    }
    p.setCodeRuns((prev) => {
      if (!previousRun || prev[p.worktree]?.id !== previousRun.id) return prev;
      const next = { ...prev };
      delete next[p.worktree];
      return next;
    });
    return true;
  };

  const handleVideoDirectorSend = async (
    text: string, workspaceId: string | undefined, focusLabel?: string, focusJson?: Record<string, unknown>, preferredThreadId?: string | null,
  ): Promise<boolean> => {
    if (!workspaceId) {
      p.pushMessage('ops', '派发失败: 请先注册当前视频项目的工作区');
      return false;
    }
    try {
      const sent = await dispatchStudioTurnAction(dispatchDeps, {
        target: 'ops',
        studioId: 'video',
        roleId: p.activeEmployee?.view_kind === 'video' ? p.activeEmployee.role_id : 'video_director',
        title: `Video · ${p.activeVideoProjectId}`,
        text,
        focusJson: { project_id: p.activeVideoProjectId, model: p.model, effort: p.effort, source: 'video_assistant', ...(focusJson ?? {}) },
        focusLabel,
        preferredThreadId,
        workspaceId,
      });
      if (sent && p.activeThreadIdRef.current) {
        p.onThreadCreatedMigrateQueue?.(`video:${workspaceId}`, p.activeThreadIdRef.current);
      }
      return sent;
    } catch (err) {
      p.pushMessage('ops', `派发失败: ${formatBridgeError(err)}`);
      return false;
    }
  };

  const dispatchQueuedTurn = async (threadId: string, studioId: StudioId, text: string): Promise<boolean> => {
    const th = p.threads.find((t) => t.id === threadId) ?? p.tauriThreadsRef.current?.find((t) => t.id === threadId);
    const workspaceId = th?.workspace_id ?? (studioId === 'code'
      ? resolveCodeWorkspaceId({ worktreeLabel: p.activeWorktreeId ?? p.worktree, codeProjects: p.codeProjects, tauriWorkspaces: p.tauriWorkspaces })
      : undefined);
    return dispatchStudioTurnAction(dispatchDeps, {
      target: studioId === 'code' ? 'code' : 'ops',
      studioId,
      roleId: th?.role_id ?? (studioId === 'code' ? 'rust_architect' : 'video_director'),
      title: th?.title ?? `${studioId} · ${threadId}`,
      text,
      focusJson: { model: p.model, effort: p.effort, source: 'turn_queue' },
      preferredThreadId: th ? th.id : null,
      isolationRef: th?.isolation_ref ?? (studioId === 'code' ? (p.activeWorktreeId ?? p.worktree) : null),
      workspaceId,
    });
  };

  return { handleCodeSend, handleVideoDirectorSend, dispatchQueuedTurn, handleForkThread, handleSwitchBranch, handleSteerTurn, handleCancelTurn };
}

export interface UseKernelRuntimeBindingsParams {
  bridge: RuntimeBridgeInfo;
  endpoints?: PoolEndpoint[];
  roleRoutes?: RoleRoute[];
  comboHubs?: ComboHubRecord[];
  activeEmployeeRoleId?: string | null;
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
  video: VideoWorkspaceContextValue;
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
  ) => Promise<boolean>;
  handleResolveApproval: (id: string, decision: string, payload?: Record<string, unknown>) => void;
  pushMessage: (target: 'ops' | 'code', text: string) => void;
  pendingItems: Array<{ id: string; studio_id: string; kind: string }> | undefined;
  setCodeRuns: Dispatch<SetStateAction<Record<string, PlaybookRun>>>;
  refreshOperations: () => void;
  setRefreshTick: Dispatch<SetStateAction<number>>;
  setTauriTelemetry: Dispatch<SetStateAction<TelemetryOverview | null>>;
  setQuotaCycles: (cycles: TelemetryOverview['quota_cycles']) => void;
}

export function useKernelRuntimeBindings(p: UseKernelRuntimeBindingsParams) {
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
            endpoints: endpointsRef.current,
            roleRoutes: roleRoutesRef.current,
            roleId: activeEmployeeRoleIdRef.current || 'rust_architect',
            studioId: 'code',
            mode: 'adaptive',
            model: modelRef.current,
            effort: effortRef.current,
          }).track,
        onThreadCreated: (threadId, ctx) => {
          const track = buildExecutionTrack({
            endpoints: endpointsRef.current,
            roleRoutes: roleRoutesRef.current,
            roleId: ctx.role_id || activeEmployeeRoleIdRef.current || 'rust_architect',
            studioId: 'code',
            mode: 'adaptive',
            model: modelRef.current,
            effort: effortRef.current,
          }).track;
          const next = buildCodeThreadRecord({
            threadId,
            ctx,
            track,
            fallbackIsolationRef: p.activeWorktreeIdRef.current,
          });
          p.setThreads((prev) => (prev.some((t) => t.id === threadId) ? prev : [next, ...prev]));
          if (p.bridge.mode === 'tauri') {
            p.setTauriThreads((prev) => {
              const list = prev ?? [];
              return list.some((t) => t.id === threadId) ? list : [next, ...list];
            });
          }
          if (!ctx.focus_json?.worktree || p.activeWorktreeIdRef.current === ctx.focus_json.worktree) {
            p.activeThreadIdRef.current = threadId;
            p.setActiveThreadId(threadId);
          }
        },
      }),
    [p.activeThreadIdRef, p.activeWorktreeIdRef, p.bridge.kernelConnected, p.bridge.mode, p.setActiveThreadId, p.setTauriThreads, p.setThreads],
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
    ): Promise<boolean> => {
      const focus = resolveAssistantFocus(focusOverride, p.video.videoFocusSelection, focusMode);
      return p.handleVideoDirectorSend(
        text,
        p.derived.activeVideoProject.workspaceId,
        focus?.label,
        focus
          ? { kind: focus.kind, id: focus.id, label: focus.label, nodeKind: focus.nodeKind, params: focus.params }
          : undefined,
        p.derived.activeVideoThread?.id ?? null,
      );
    },
    [p.derived.activeVideoProject.workspaceId, p.derived.activeVideoThread?.id, p.handleVideoDirectorSend, p.video.videoFocusSelection],
  );

  const approveVideoPhaseGate = useCallback(
    async (nextPhase: string) => {
      p.video.setVideoWorkflow((prev) =>
        prev
          ? {
              ...prev,
              active_phase: nextPhase,
              high_water_phase: nextPhase,
              steps: prev.steps.map((s) =>
                s.phase === prev.active_phase
                  ? { ...s, status: 'done' }
                  : s.phase === nextPhase
                    ? { ...s, status: 'in_progress' }
                    : s,
              ),
            }
          : prev,
      );
      const pendingGate = (p.pendingItems ?? []).find((item) => item.studio_id === 'video' && item.kind === 'phase_gate');
      if (pendingGate) {
        p.handleResolveApproval(pendingGate.id, '已批准进入下一阶段', {
          approved: true,
          decision: 'approve_phase_gate',
          to_phase: nextPhase,
        });
      }
      p.pushMessage('ops', `视频流程已确认进入阶段：${nextPhase}`);
    },
    [p.handleResolveApproval, p.pendingItems, p.pushMessage, p.video],
  );

  const clearAssistantMessages = useCallback(() => {
    const vidThreadId = p.derived.activeVideoThread?.id;
    if (vidThreadId) p.setMessagesByThread((prev) => ({ ...prev, [vidThreadId]: [] }));
  }, [p.derived.activeVideoThread?.id, p.setMessagesByThread]);

  const refreshTelemetry = useCallback(() => {
    p.refreshOperations();
    p.setRefreshTick((n) => n + 1);
    if (p.bridge.mode === 'tauri') {
      void getTelemetryOverview(p.activeThreadIdRef.current)
        .then((next) => {
          p.setTauriTelemetry(next);
          p.setQuotaCycles(next.quota_cycles);
        })
        .catch(() => {});
    }
  }, [p.activeThreadIdRef, p.bridge.mode, p.refreshOperations, p.setQuotaCycles, p.setRefreshTick, p.setTauriTelemetry]);

  const codeSessionCtx = useMemo<StudioSessionCtx>(
    () =>
      buildCodeSessionCtx({
        kernelConnected: p.bridge.mode === 'tauri',
        codeProjects: p.codeProjects,
        tauriWorkspaces: p.tauriWorkspaces,
        worktree: p.worktree,
        codeWorkspaceId: p.derived.codeWorkspaceId,
        activeCodeThread: p.derived.activeCodeThread,
        activeEmployeeRoleId: p.activeEmployeeRoleId,
      }),
    [p.activeEmployeeRoleId, p.bridge.mode, p.codeProjects, p.derived.activeCodeThread, p.derived.codeWorkspaceId, p.tauriWorkspaces, p.worktree],
  );

  const videoSessionCtx = useMemo<StudioSessionCtx>(
    () =>
      buildVideoSessionCtx({
        activeVideoProject: p.derived.activeVideoProject,
        activeVideoThread: p.derived.activeVideoThread,
        tauriWorkspaces: p.tauriWorkspaces,
        focusSelection: p.video.videoFocusSelection,
      }),
    [p.derived.activeVideoProject, p.derived.activeVideoThread, p.tauriWorkspaces, p.video.videoFocusSelection],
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

  return {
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
  };
}
