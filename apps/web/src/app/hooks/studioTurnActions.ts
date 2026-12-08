import type { VideoTurnObserver } from '../../contracts/video-studio.ts';
import type {
  AttentionItem,
  CliBackend,
  CodeProjectGroup,
  ComboHubRecord,
  EmployeeRecord,
  ExecutionBaseline,
  ExecutionTrack,
  MethodComboBinding,
  PlaybookRun,
  PoolEndpoint,
  RoleRoute,
  ThreadNode,
  ThreadRecord,
  UsagePriority,
  WorkflowRecord,
} from '../../contracts/os.ts';
import type { Dispatch, MutableRefObject, SetStateAction } from 'react';
import type { QueuedDispatchTarget } from './useTurnQueue.ts';
import {
  formatBridgeError,
  type RuntimeBridgeInfo,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../../lib/bridge.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import {
  validateCanonicalDispatchTarget,
  buildPreThreadQueueKey,
  type QueueMigrationOwnerMatch,
} from './threadQueueState.ts';
import { resolveCodeWorkspaceId } from './threadTargetResolution.ts';
import { dispatchStudioTurnAction } from './threadDispatch.ts';

export function findMatchingPhaseGateAttention(params: {
  pendingItems: readonly AttentionItem[] | undefined;
  resolvedApprovals?: Record<string, string>;
  workspaceId?: string | null;
  threadId?: string | null;
  scope?: 'project' | 'thread';
  currentPhase?: string | null;
  nextPhase: string;
}): AttentionItem | null {
  const {
    pendingItems,
    resolvedApprovals = {},
    workspaceId,
    threadId,
    scope,
    currentPhase,
    nextPhase,
  } = params;
  if (!pendingItems || pendingItems.length === 0) return null;
  const wsId = workspaceId?.trim() || '';
  const tid = threadId?.trim() || '';
  const curPhase = currentPhase?.trim() || '';
  const targetExpected = nextPhase.trim();
  if (!wsId || !targetExpected) return null;
  const effectiveScope = scope ?? (tid ? 'thread' : 'project');

  return (
    pendingItems.find((item) => {
      if (item.studio_id !== 'video' || item.kind !== 'phase_gate' || item.status !== 'pending') {
        return false;
      }
      if (resolvedApprovals[item.id]) return false;
      if (item.workspace_id !== wsId) return false;
      if (effectiveScope === 'thread') {
        if (!tid || item.thread_id !== tid) return false;
      } else if (item.thread_id) {
        return false;
      }
      const payload =
        item.payload_json && typeof item.payload_json === 'object' ? item.payload_json : {};
      const toPhase = typeof payload.to_phase === 'string' ? payload.to_phase.trim() : '';
      const phaseField = typeof payload.phase === 'string' ? payload.phase.trim() : '';
      const fromPhase = typeof payload.from_phase === 'string' ? payload.from_phase.trim() : '';
      const resolvedTargetPhase = toPhase || phaseField;
      if (!resolvedTargetPhase || resolvedTargetPhase !== targetExpected) return false;
      if (curPhase && fromPhase && fromPhase !== curPhase) return false;
      return true;
    }) ?? null
  );
}

export async function approveVideoPhaseGateAction(params: {
  nextPhase: string;
  workspaceId?: string | null;
  threadId?: string | null;
  scope?: 'project' | 'thread';
  workflow: WorkflowRecord | null;
  pendingItems: readonly AttentionItem[] | undefined;
  resolvedApprovals?: Record<string, string>;
  handleResolveApproval: (
    id: string,
    decision: string,
    payload?: Record<string, unknown>,
  ) => Promise<{ ok: boolean; error?: string }>;
  setVideoWorkflow: (updater: (prev: WorkflowRecord | null) => WorkflowRecord | null) => void;
  pushMessage: (target: 'ops' | 'code', text: string) => void;
}): Promise<{ ok: boolean; attentionId?: string; staleIgnored?: boolean; error?: string }> {
  const {
    nextPhase,
    workspaceId,
    threadId,
    scope,
    workflow,
    pendingItems,
    resolvedApprovals,
    handleResolveApproval,
    setVideoWorkflow,
    pushMessage,
  } = params;
  const activePhase = workflow?.active_phase ?? null;
  const capturedFlowVersion = workflow?.flow_version ?? null;
  const effectiveWsId = (workspaceId ?? workflow?.workspace_id ?? '').trim() || null;
  if (!effectiveWsId) {
    const error = '未指定明确的 Video 工作区，拒绝匹配阶段门禁';
    pushMessage('ops', error);
    return { ok: false, error };
  }
  const pendingGate = findMatchingPhaseGateAttention({
    pendingItems,
    resolvedApprovals,
    workspaceId: effectiveWsId,
    threadId,
    scope,
    currentPhase: activePhase,
    nextPhase,
  });
  if (!pendingGate) {
    const error = `未找到匹配的待审批阶段门禁记录（目标阶段：${nextPhase}），已保持当前阶段`;
    pushMessage('ops', error);
    return { ok: false, error };
  }

  const res = await handleResolveApproval(pendingGate.id, '已批准进入下一阶段', {
    approved: true,
    decision: 'approve_phase_gate',
    to_phase: nextPhase,
    ...(activePhase ? { from_phase: activePhase } : {}),
    workspace_id: effectiveWsId,
    ...(threadId ? { thread_id: threadId } : {}),
    ...(capturedFlowVersion != null ? { flow_version: capturedFlowVersion } : {}),
  });
  if (!res.ok) {
    const error = res.error || `阶段门禁审批失败（${pendingGate.id}），已保持当前阶段`;
    pushMessage('ops', error);
    return { ok: false, attentionId: pendingGate.id, error };
  }

  let applied = false;
  setVideoWorkflow((prev) => {
    if (!prev) return prev;
    if (prev.workspace_id !== effectiveWsId) return prev;
    if (activePhase && prev.active_phase !== activePhase) return prev;
    if (
      capturedFlowVersion != null &&
      prev.flow_version != null &&
      prev.flow_version !== capturedFlowVersion
    ) {
      return prev;
    }
    applied = true;
    return {
      ...prev,
      active_phase: nextPhase,
      high_water_phase: nextPhase,
      flow_version: (prev.flow_version ?? 0) + 1,
      steps: prev.steps.map((s) =>
        s.phase === prev.active_phase
          ? { ...s, status: 'done' }
          : s.phase === nextPhase
            ? { ...s, status: 'in_progress' }
            : s,
      ),
    };
  });
  if (!applied) {
    pushMessage('ops', `收到过期的阶段确认回执（目标：${nextPhase}），工作区状态已变更并跳过应用`);
    return { ok: true, attentionId: pendingGate.id, staleIgnored: true };
  }
  pushMessage('ops', `视频流程已确认进入阶段：${nextPhase}`);
  return { ok: true, attentionId: pendingGate.id };
}

export interface StudioSendExecutionParams {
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
  onThreadCreatedMigrateQueue?: (
    fromScopeKey: string,
    threadId: string,
    ownerMatch?: QueueMigrationOwnerMatch,
  ) => void;
  pushMessage: (target: 'ops' | 'code', text: string) => void;
}

export async function executeCodeTurnSend(
  getLatest: () => StudioSendExecutionParams,
  text: string,
  onResolved?: (threadId: string) => void,
  onError?: (message: string) => void,
): Promise<boolean> {
  const cur = getLatest();
  const dispatchDeps = {
    ...cur,
    comboHubs: cur.comboHubs ?? [],
    methodComboBindings: cur.methodComboBindings ?? [],
    projectMethodId: cur.projectMethodId ?? null,
  };
  const previousRun = cur.codeRuns[cur.worktree];
  const worktreeLabel = cur.activeWorktreeId ?? cur.worktree;
  const pinnedEmployeeId = cur.activeEmployee?.view_kind === 'code' ? cur.activeEmployee.id : null;
  const activeThread = (cur.tauriThreadsRef.current ?? []).find(
    (t) => t.id === cur.activeThreadIdRef.current,
  );
  const workspaceId = resolveCodeWorkspaceId({
    worktreeLabel,
    explicitWorkspaceId: cur.codeWorkspaceId,
    codeProjects: cur.codeProjects,
    tauriWorkspaces: cur.tauriWorkspaces,
    activeThread,
    activeEmployeeWorkspaceId:
      cur.activeEmployee?.view_kind === 'code' ? cur.activeEmployee.workspace_id : null,
  });
  const preScopeKey = buildPreThreadQueueKey(workspaceId, pinnedEmployeeId, worktreeLabel);
  const sent = await dispatchStudioTurnAction(dispatchDeps, {
    target: 'code',
    studioId: 'code',
    roleId: cur.activeEmployee?.view_kind === 'code' ? cur.activeEmployee.role_id : 'rust_architect',
    title: `Code · ${worktreeLabel}`,
    onError,
    text,
    focusJson: {
      worktree: worktreeLabel,
      workspace_id: workspaceId ?? null,
      model: cur.model,
      effort: cur.effort,
      source: 'code_studio',
    },
    focusLabel: worktreeLabel,
    isolationRef: worktreeLabel,
    workspaceId,
    pinnedEmployeeId,
    expectedTarget: {
      studioId: 'code',
      workspaceId: workspaceId ?? null,
      worktreeId: worktreeLabel,
      employeeId: pinnedEmployeeId,
    },
    onThreadResolved: ({ threadId, workspaceId: resolvedWs, employeeId: resolvedEmp, isolationRef }) => {
      onResolved?.(threadId);
      getLatest().onThreadCreatedMigrateQueue?.(preScopeKey, threadId, {
        workspaceId: resolvedWs,
        employeeId: resolvedEmp,
        isolationRef,
      });
    },
  });
  if (!sent) return false;
  getLatest().setCodeRuns((prev) => {
    if (!previousRun || prev[cur.worktree]?.id !== previousRun.id) return prev;
    const next = { ...prev };
    delete next[cur.worktree];
    return next;
  });
  return true;
}

export async function executeVideoDirectorTurnSend(
  getLatest: () => StudioSendExecutionParams,
  text: string,
  workspaceId: string | undefined,
  focusLabel?: string,
  focusJson?: Record<string, unknown>,
  preferredThreadId?: string | null,
  observer?: VideoTurnObserver,
): Promise<boolean> {
  const cur = getLatest();
  if (!workspaceId) {
    cur.pushMessage('ops', '派发失败: 请先注册当前视频项目的工作区');
    return false;
  }
  const dispatchDeps = {
    ...cur,
    comboHubs: cur.comboHubs ?? [],
    methodComboBindings: cur.methodComboBindings ?? [],
    projectMethodId: cur.projectMethodId ?? null,
  };
  const pinnedEmployeeId = cur.activeEmployee?.view_kind === 'video' ? cur.activeEmployee.id : null;
  const preScopeKey = buildPreThreadQueueKey(workspaceId, pinnedEmployeeId, null);
  const pinnedFocus = {
    project_id: cur.activeVideoProjectId,
    model: cur.model,
    effort: cur.effort,
    source: 'video_assistant',
    ...(focusJson ?? {}),
  };
  try {
    return await dispatchStudioTurnAction(dispatchDeps, {
      target: 'ops',
      studioId: 'video',
      roleId: cur.activeEmployee?.view_kind === 'video' ? cur.activeEmployee.role_id : 'video_director',
      title: `Video · ${cur.activeVideoProjectId}`,
      text,
      focusJson: pinnedFocus,
      onError: observer?.onError,
      focusLabel,
      preferredThreadId,
      workspaceId,
      pinnedEmployeeId,
      expectedTarget: {
        studioId: 'video',
        workspaceId,
        employeeId: pinnedEmployeeId,
        threadId: preferredThreadId ?? undefined,
      },
      onThreadResolved: ({ threadId, workspaceId: resolvedWs, employeeId: resolvedEmp }) => {
        observer?.onResolved(threadId, pinnedFocus);
        getLatest().onThreadCreatedMigrateQueue?.(preScopeKey, threadId, {
          workspaceId: resolvedWs,
          employeeId: resolvedEmp,
        });
      },
    });
  } catch (err) {
    getLatest().pushMessage('ops', `派发失败: ${formatBridgeError(err)}`);
    return false;
  }
}

export async function executeQueuedTurnDispatch(
  getLatest: () => StudioSendExecutionParams,
  target: QueuedDispatchTarget,
): Promise<boolean> {
  const cur = getLatest();
  const dispatchDeps = {
    ...cur,
    comboHubs: cur.comboHubs ?? [],
    methodComboBindings: cur.methodComboBindings ?? [],
    projectMethodId: cur.projectMethodId ?? null,
  };
  const targetTid = target.threadId ?? target.scopeKey;
  const th =
    cur.threads.find((t) => t.id === targetTid) ??
    cur.tauriThreadsRef.current?.find((t) => t.id === targetTid);
  const studioId = target.studioId ?? th?.studio_id ?? 'code';
  const isolationRef = target.isolationRef ?? th?.isolation_ref ?? null;
  const workspaceId =
    target.workspaceId ??
    th?.workspace_id ??
    (studioId === 'code'
      ? resolveCodeWorkspaceId({
          worktreeLabel: isolationRef ?? cur.worktree,
          codeProjects: cur.codeProjects,
          tauriWorkspaces: cur.tauriWorkspaces,
        })
      : undefined);
  const pinnedEmployeeId = target.employeeId ?? th?.employee_id ?? null;
  const queueTargetCheck = validateCanonicalDispatchTarget(
    {
      studioId: target.studioId,
      workspaceId: target.workspaceId,
      worktreeId: target.isolationRef,
      employeeId: target.employeeId,
      threadId: target.threadId,
    },
    {
      studioId,
      workspaceId: workspaceId ?? null,
      worktreeId: isolationRef,
      employeeId: pinnedEmployeeId,
      threadId: th?.id ?? null,
    },
  );
  if (!queueTargetCheck.ok) {
    cur.pushMessage(studioId === 'code' ? 'code' : 'ops', `队列项派发拦截: ${queueTargetCheck.error}`);
    return false;
  }
  return dispatchStudioTurnAction(dispatchDeps, {
    target: studioId === 'code' ? 'code' : 'ops',
    studioId,
    roleId: target.roleId ?? th?.role_id ?? (studioId === 'code' ? 'rust_architect' : 'video_director'),
    title: th?.title ?? `${studioId} · ${targetTid}`,
    text: target.text,
    focusJson: target.focusJson ?? { model: cur.model, effort: cur.effort, source: 'turn_queue' },
    preferredThreadId: th ? th.id : null,
    isolationRef,
    workspaceId,
    pinnedEmployeeId,
    preserveForeground: true,
    onTurnDispatched: target.onAccepted,
    expectedTarget: {
      studioId: target.studioId,
      workspaceId: target.workspaceId,
      worktreeId: target.isolationRef,
      employeeId: target.employeeId,
      threadId: target.threadId,
    },
  });
}
