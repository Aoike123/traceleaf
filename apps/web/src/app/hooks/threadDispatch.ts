import type {
  CliBackend,
  ComboHubRecord,
  EmployeeRecord,
  ExecutionTrack,
  MethodComboBinding,
  PoolEndpoint,
  RoleRoute,
  StudioId,
  ThreadNode,
  ThreadRecord,
  UsagePriority,
} from '../../contracts/os.ts';
import {
  formatBridgeError,
  getTelemetryOverview,
  type RuntimeBridgeInfo,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../../lib/bridge.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import {
  cancelStudioTurn,
  createStudioThread,
  fetchThreadHistory,
  forkThreadWithTree,
  historyViewToTurnMessages,
  sendStudioTurn,
  steerStudioTurn,
  switchThreadBranch,
} from '../../lib/thread-actions.ts';
import { reconcileTurnAckMessages } from '../kernelMessageMapper.ts';
import { buildExecutionTrack, resolveConfigCascade } from './trackResolution.ts';
import {
  type CanonicalTargetTuple,
  validateCanonicalDispatchTarget,
} from './threadQueueState.ts';
import { selectScopedThread } from './threadTargetResolution.ts';
import {
  applyTurnAckToThreads,
  applyThreadLeafUpdate,
  applyThreadStatusUpdate,
  applyCancelToMessages,
  appendSteerMessage,
  buildForkedMessagesPrefix,
} from './threadMessages.ts';

export interface DispatchTurnDeps {
  bridge: RuntimeBridgeInfo;
  endpoints: readonly PoolEndpoint[];
  roleRoutes: readonly RoleRoute[];
  comboHubs: readonly ComboHubRecord[];
  methodComboBindings?: readonly MethodComboBinding[];
  projectMethodId?: string | null;
  employees?: readonly EmployeeRecord[];
  activeEmployee?: EmployeeRecord | null;
  preferredTrackMode?: { mode: ExecutionTrack['track']; backend?: CliBackend | null } | null;
  pendingComboHubId?: string | null;
  pendingUsagePriority?: UsagePriority | null;
  onClearPendingThreadOverrides?: () => void;
  threads: readonly ThreadRecord[];
  threadNodes: readonly ThreadNode[];
  tauriWorkspaces: readonly WorkspaceSummary[];
  tauriThreadsRef: { current: ThreadSummary[] | null };
  activeThreadIdRef: { current: string | null };
  activeVideoProjectId: string;
  activeVideoProjectIdRef: { current: string };
  model: string;
  effort: string;
  worktree: string;
  setActiveThreadId: (id: string | null) => void;
  setThreads: (updater: (prev: ThreadRecord[]) => ThreadRecord[]) => void;
  setThreadNodes: (updater: (prev: ThreadNode[]) => ThreadNode[]) => void;
  setMessagesByThread: (
    updater: (prev: Record<string, ThreadTurnMessage[]>) => Record<string, ThreadTurnMessage[]>,
  ) => void;
  setTauriThreads: (
    updater: (prev: ThreadSummary[] | null) => ThreadSummary[] | null,
  ) => void;
  setTauriTelemetry: (next: TelemetryOverview | null) => void;
  pushMessage: (target: 'ops' | 'code', text: string) => void;
}

export function resolveInitialThreadTrack(params: {
  endpoints: readonly PoolEndpoint[];
  roleRoutes: readonly RoleRoute[];
  comboHubs: readonly ComboHubRecord[];
  methodComboBindings?: readonly MethodComboBinding[];
  projectMethodId?: string | null;
  employees?: readonly EmployeeRecord[];
  activeEmployee?: EmployeeRecord | null;
  roleId: string;
  studioId: StudioId;
  model: string;
  effort: string;
  preferredTrackMode?: { mode: ExecutionTrack['track']; backend?: CliBackend | null } | null;
  pendingComboHubId?: string | null;
  pendingUsagePriority?: UsagePriority | null;
}) {
  const cascade = resolveConfigCascade({
    thread: {
      role_id: params.roleId,
      studio_id: params.studioId,
      combo_hub_id: params.pendingComboHubId ?? null,
      usage_priority: params.pendingUsagePriority ?? undefined,
      usage_priority_explicit: Boolean(params.pendingUsagePriority),
      pinned_pool_id:
        params.pendingUsagePriority?.mode === 'pinned'
          ? params.pendingUsagePriority.pool_id
          : null,
      track: { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null },
    },
    employee: params.activeEmployee ?? null,
    methodId: params.activeEmployee?.method_id ?? params.projectMethodId ?? null,
    projectMethodId: params.projectMethodId ?? null,
    comboHubs: params.comboHubs,
    methodComboBindings: params.methodComboBindings,
    endpoints: params.endpoints,
    roleRoutes: params.roleRoutes,
    requestedModel: params.model || null,
    requestedEffort: params.effort || null,
  });

  if (params.preferredTrackMode && cascade.effectiveUsagePriority.mode !== 'pinned') {
    const built = buildExecutionTrack({
      endpoints: params.endpoints,
      roleRoutes: params.roleRoutes,
      roleId: params.roleId,
      studioId: params.studioId,
      mode: params.preferredTrackMode.mode,
      backend: params.preferredTrackMode.backend ?? null,
      model: params.model || null,
      effort: params.effort || null,
    });
    if (
      built.route.ok &&
      built.route.poolId &&
      (built.track.track !== 'native' || Boolean(built.track.model.trim()))
    ) {
      return { track: built.track, cascade };
    }
  }

  const track =
    cascade.effectiveTrack.track !== 'adaptive' || cascade.effectiveTrack.pool_chain.length > 0
      ? cascade.effectiveTrack
      : buildExecutionTrack({
          endpoints: params.endpoints,
          roleRoutes: params.roleRoutes,
          roleId: params.roleId,
          studioId: params.studioId,
          mode: 'adaptive',
          model: params.model || null,
          effort: params.effort || null,
        }).track;

  return { track, cascade };
}

export interface DispatchTurnInput {
  target: 'ops' | 'code';
  studioId: StudioId;
  roleId: string;
  title: string;
  text: string;
  focusJson: Record<string, unknown>;
  focusLabel?: string;
  preferredThreadId?: string | null;
  isolationRef?: string | null;
  workspaceId?: string;
  pinnedEmployeeId?: string | null;
  preserveForeground?: boolean;
  expectedTarget?: Partial<CanonicalTargetTuple>;
  onThreadResolved?: (info: {
    threadId: string;
    created: boolean;
    workspaceId: string;
    employeeId: string | null;
    isolationRef: string | null;
  }) => void;
  onError?: (message: string) => void;
  onTurnDispatched?: (info: { threadId: string; turnId: string }) => void;
}

export async function dispatchStudioTurnAction(
  p: DispatchTurnDeps,
  req: DispatchTurnInput,
): Promise<boolean> {
  const strictWorkspace = req.studioId === 'code';
  const pinnedEmployee =
    req.pinnedEmployeeId !== undefined
      ? (p.employees?.find((e) => e.id === req.pinnedEmployeeId) ?? null)
      : (p.activeEmployee ?? null);
  const pinnedEmployeeId = req.pinnedEmployeeId !== undefined ? req.pinnedEmployeeId : (pinnedEmployee?.id ?? null);
  const preValidation = validateCanonicalDispatchTarget(req.expectedTarget, {
    studioId: req.studioId,
    workspaceId: req.workspaceId ?? null,
    worktreeId: req.isolationRef ?? null,
    employeeId: pinnedEmployeeId,
    threadId: req.preferredThreadId ?? null,
  });
  if (!preValidation.ok) {
    p.pushMessage(req.target, `派发拦截（目标不一致）: ${preValidation.error}`);
    return false;
  }
  const inScope = (t: ThreadSummary | ThreadRecord) =>
    !t.archived &&
    t.studio_id === req.studioId &&
    (req.workspaceId === undefined || t.workspace_id === req.workspaceId);
  const activeAtDispatch = p.activeThreadIdRef.current;
  const activateThread = (threadId: string) => {
    if (req.preserveForeground) {
      return;
    }
    if (
      req.workspaceId !== undefined &&
      (p.activeVideoProjectIdRef.current !== p.activeVideoProjectId ||
        p.activeThreadIdRef.current !== activeAtDispatch)
    ) {
      return;
    }
    p.activeThreadIdRef.current = threadId;
    p.setActiveThreadId(threadId);
  };
  const buildInitialTrack = (roleId: string, studioId: StudioId) =>
    resolveInitialThreadTrack({
      endpoints: p.endpoints,
      roleRoutes: p.roleRoutes,
      comboHubs: p.comboHubs,
      methodComboBindings: p.methodComboBindings,
      projectMethodId: p.projectMethodId,
      activeEmployee: pinnedEmployee,
      roleId,
      studioId,
      model: p.model,
      effort: p.effort,
      preferredTrackMode: p.preferredTrackMode,
      pendingComboHubId: p.pendingComboHubId,
      pendingUsagePriority: p.pendingUsagePriority,
    });

  if (p.bridge.mode !== 'tauri') {
    p.pushMessage(req.target, '需要 Meridian 桌面端（Tauri 内核）运行');
    return false;
  }

  try {
    if (strictWorkspace && !req.workspaceId) {
      throw new Error('请先选择明确的代码工作区后再派发任务，禁止跨项目回退');
    }
    const existing = selectScopedThread(p.tauriThreadsRef.current ?? [], {
      studioId: req.studioId,
      workspaceId: req.workspaceId,
      preferredThreadId: req.preferredThreadId ?? (req.preserveForeground ? null : p.activeThreadIdRef.current),
      isolationRef: req.isolationRef,
      employeeId: pinnedEmployeeId,
      roleId: req.roleId,
      strictWorkspace,
      employees: p.employees,
    });
    let threadId = existing?.id ?? null;
    let createdNewThread = false;
    let resolvedWorkspaceId = existing?.workspace_id ?? req.workspaceId ?? '';
    if (!threadId) {
      createdNewThread = true;
      const ws =
        req.workspaceId === undefined
          ? p.tauriWorkspaces.find((w) => w.studio_id === req.studioId)
          : p.tauriWorkspaces.find((w) => w.studio_id === req.studioId && w.id === req.workspaceId);
      if (!ws) {
        throw new Error(
          `未找到 ${req.studioId} 工作区 (${req.workspaceId ?? '未指定'})，请先注册工作区后再派发任务`,
        );
      }
      resolvedWorkspaceId = ws.id;
      const { track, cascade } = buildInitialTrack(req.roleId, req.studioId);
      const handle = await createStudioThread({
        workspace_id: ws.id,
        studio_id: req.studioId,
        role_id: req.roleId,
        title: req.title,
        track,
        employee_id: pinnedEmployeeId,
        combo_hub_id: cascade.context.combo_hub_id ?? p.pendingComboHubId ?? null,
        usage_priority: cascade.effectiveUsagePriority ?? null,
        usage_priority_explicit: Boolean(
          p.pendingUsagePriority || cascade.context.usage_priority_source === 'thread',
        ),
        pinned_pool_id: cascade.effectivePinnedPoolId ?? null,
      });
      threadId = handle.thread_id;
      const now = Date.now();
      const createdSummary: ThreadSummary = {
        id: handle.thread_id,
        workspace_id: ws.id,
        studio_id: req.studioId,
        parent_thread_id: null,
        role_id: req.roleId,
        title: req.title,
        active_leaf_id: handle.active_leaf_id,
        track: handle.track,
        ext_session_id: null,
        isolation_ref: req.isolationRef ?? null,
        status: 'idle',
        archived: false,
        created_at_ms: now,
        updated_at_ms: now,
        combo_hub_id: cascade.context.combo_hub_id,
        employee_id: pinnedEmployeeId,
        usage_priority: cascade.effectiveUsagePriority,
        usage_priority_explicit: cascade.context.usage_priority_source === 'thread',
        pinned_pool_id: cascade.effectivePinnedPoolId,
        missing_combo_hub: cascade.context.missing_combo_hub,
      };
      p.setTauriThreads((prev) => [createdSummary, ...(prev ?? [])]);
      p.setThreads((prev) => [{ ...createdSummary, studio_id: req.studioId, status: 'idle' }, ...prev]);
      p.onClearPendingThreadOverrides?.();
    } else if (!inScope(existing!)) {
      throw new Error('目标线程不属于当前选中的工作区');
    }
    const postValidation = validateCanonicalDispatchTarget(req.expectedTarget, {
      studioId: req.studioId,
      workspaceId: resolvedWorkspaceId || null,
      worktreeId: req.isolationRef === existing?.id ? req.isolationRef : existing?.isolation_ref ?? req.isolationRef ?? null,
      employeeId: existing?.employee_id ?? pinnedEmployeeId,
      threadId,
    });
    if (!postValidation.ok) {
      throw new Error(postValidation.error ?? '目标线程归属不匹配');
    }
    req.onThreadResolved?.({
      threadId,
      created: createdNewThread,
      workspaceId: resolvedWorkspaceId,
      employeeId: pinnedEmployeeId,
      isolationRef: req.isolationRef ?? null,
    });
    activateThread(threadId);
    const res = await sendStudioTurn(threadId, { text: req.text, image_paths: [], focus_json: req.focusJson });
    req.onTurnDispatched?.({ threadId: res.thread_id, turnId: res.turn_id });
    p.setMessagesByThread((prev) =>
      reconcileTurnAckMessages(prev, {
        threadId: res.thread_id,
        turnId: res.turn_id,
        userNodeId: res.user_node_id,
        userText: req.text,
        focusLabel: req.focusLabel,
        trackLabel: `${p.model} · ${p.effort}`,
      }),
    );
    p.setTauriThreads((prev) => (prev ? applyTurnAckToThreads(prev, res.thread_id, res.user_node_id) : prev));
    p.setThreads((prev) => applyTurnAckToThreads(prev, res.thread_id, res.user_node_id));
    p.pushMessage(req.target, `已派发至内核线程 ${res.thread_id} (Turn #${res.turn_seq}) · ${p.model} · ${req.text}`);
    void getTelemetryOverview(res.thread_id).then(p.setTauriTelemetry).catch(() => {});
    return true;
  } catch (err) {
    req.onError?.(formatBridgeError(err));
    p.pushMessage(req.target, `派发失败: ${formatBridgeError(err)}`);
    return false;
  }
}

export async function forkThreadAction(
  p: {
    bridge: RuntimeBridgeInfo;
    threads: readonly ThreadRecord[];
    threadNodes: ThreadNode[];
    messagesByThreadRef: { current: Record<string, ThreadTurnMessage[]> };
    activeThreadIdRef: { current: string | null };
    setActiveThreadId: (id: string | null) => void;
    setThreads: (updater: (prev: ThreadRecord[]) => ThreadRecord[]) => void;
    setThreadNodes: (updater: (prev: ThreadNode[]) => ThreadNode[]) => void;
    setBranchLeavesByThread: (
      updater: (prev: Record<string, string[]>) => Record<string, string[]>,
    ) => void;
    setMessagesByThread: (
      updater: (prev: Record<string, ThreadTurnMessage[]>) => Record<string, ThreadTurnMessage[]>,
    ) => void;
    setTauriThreads: (updater: (prev: ThreadSummary[] | null) => ThreadSummary[] | null) => void;
    pushMessage: (target: 'ops' | 'code', text: string) => void;
  },
  threadId: string,
  fromNodeId: string,
  title?: string,
): Promise<ThreadRecord | null> {
  const sourceThread = p.threads.find((t) => t.id === threadId);
  if (!sourceThread) return null;
  const logTarget: 'ops' | 'code' = sourceThread.studio_id === 'code' ? 'code' : 'ops';
  try {
    const result = await forkThreadWithTree({ sourceThread, allNodes: p.threadNodes, fromNodeId, title });
    const forked = result.forkedThread;
    if (!forked) return null;
    const prefix = buildForkedMessagesPrefix(p.messagesByThreadRef.current[threadId] ?? [], forked.id, fromNodeId);
    p.setThreads((prev) => [forked, ...prev]);
    if (result.clonedNodes?.length) p.setThreadNodes((prev) => [...prev, ...result.clonedNodes!]);
    p.setMessagesByThread((prev) => ({ ...prev, [forked.id]: prefix }));
    p.setTauriThreads((prev) => [{ ...forked, status: forked.status }, ...(prev ?? [])]);
    void fetchThreadHistory(forked.id)
      .then((view) => {
        const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
        p.setBranchLeavesByThread((prev) => ({ ...prev, [forked.id]: branchLeaves }));
        if (nodes.length > 0) p.setThreadNodes((prev) => [...prev.filter((n) => n.thread_id !== forked.id), ...nodes]);
        if (activeMessages.length > 0) p.setMessagesByThread((prev) => ({ ...prev, [forked.id]: activeMessages }));
      })
      .catch(() => {});
    p.activeThreadIdRef.current = forked.id;
    p.setActiveThreadId(forked.id);
    p.pushMessage(logTarget, `已分叉新对话分支「${forked.title}」(${forked.id})`);
    return forked;
  } catch (err) {
    p.pushMessage(logTarget, `分叉对话失败: ${formatBridgeError(err)}`);
    return null;
  }
}

export async function switchBranchAction(
  p: {
    bridge: RuntimeBridgeInfo;
    threads: readonly ThreadRecord[];
    threadNodes: readonly ThreadNode[];
    setThreads: (updater: (prev: ThreadRecord[]) => ThreadRecord[]) => void;
    setTauriThreads: (updater: (prev: ThreadSummary[] | null) => ThreadSummary[] | null) => void;
    setBranchLeavesByThread: (
      updater: (prev: Record<string, string[]>) => Record<string, string[]>,
    ) => void;
    setThreadNodes: (updater: (prev: ThreadNode[]) => ThreadNode[]) => void;
    setMessagesByThread: (
      updater: (prev: Record<string, ThreadTurnMessage[]>) => Record<string, ThreadTurnMessage[]>,
    ) => void;
    pushMessage: (target: 'ops' | 'code', text: string) => void;
  },
  threadId: string,
  leafNodeId: string,
): Promise<void> {
  const logTarget: 'ops' | 'code' =
    p.threads.find((t) => t.id === threadId)?.studio_id === 'code' ? 'code' : 'ops';
  try {
    const updated = await switchThreadBranch(threadId, leafNodeId);
    const leaf = updated.active_leaf_id ?? leafNodeId;
    p.setThreads((prev) => applyThreadLeafUpdate(prev, threadId, leaf));
    p.setTauriThreads((prev) => (prev ? applyThreadLeafUpdate(prev, threadId, leaf) : prev));
    const view = await fetchThreadHistory(threadId);
    const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
    p.setBranchLeavesByThread((prev) => ({ ...prev, [threadId]: branchLeaves }));
    p.setThreadNodes((prev) => [...prev.filter((n) => n.thread_id !== threadId), ...nodes]);
    p.setMessagesByThread((prev) => ({ ...prev, [threadId]: activeMessages }));
    p.pushMessage(logTarget, `已切换线程 ${threadId} 活跃分支`);
  } catch (err) {
    p.pushMessage(logTarget, `切换分支失败: ${formatBridgeError(err)}`);
  }
}

export interface SteerTurnResult {
  ok: boolean;
  error?: string;
}

export async function steerTurnAction(
  p: {
    threads: readonly ThreadRecord[];
    setMessagesByThread: (
      updater: (prev: Record<string, ThreadTurnMessage[]>) => Record<string, ThreadTurnMessage[]>,
    ) => void;
    pushMessage: (target: 'ops' | 'code', text: string) => void;
  },
  threadId: string,
  text: string,
): Promise<SteerTurnResult> {
  const trimmed = text.trim();
  if (!trimmed) {
    return { ok: false, error: '实时引导内容不能为空' };
  }
  const logTarget: 'ops' | 'code' =
    p.threads.find((t) => t.id === threadId)?.studio_id === 'code' ? 'code' : 'ops';
  try {
    await steerStudioTurn(threadId, { source: 'user', text: trimmed });
    p.setMessagesByThread((prev) => appendSteerMessage(prev, threadId, trimmed));
    p.pushMessage(logTarget, `已向线程 ${threadId} 发送实时引导: ${trimmed}`);
    return { ok: true };
  } catch (err) {
    const error = formatBridgeError(err);
    p.pushMessage(logTarget, `实时引导失败: ${error}`);
    return { ok: false, error };
  }
}

export async function cancelTurnAction(
  p: {
    threads: readonly ThreadRecord[];
    setThreads: (updater: (prev: ThreadRecord[]) => ThreadRecord[]) => void;
    setTauriThreads: (updater: (prev: ThreadSummary[] | null) => ThreadSummary[] | null) => void;
    setMessagesByThread: (
      updater: (prev: Record<string, ThreadTurnMessage[]>) => Record<string, ThreadTurnMessage[]>,
    ) => void;
    pushMessage: (target: 'ops' | 'code', text: string) => void;
  },
  threadId: string,
): Promise<void> {
  const logTarget: 'ops' | 'code' =
    p.threads.find((t) => t.id === threadId)?.studio_id === 'code' ? 'code' : 'ops';
  try {
    await cancelStudioTurn(threadId);
    p.setThreads((prev) => applyThreadStatusUpdate(prev, threadId, 'idle'));
    p.setTauriThreads((prev) => (prev ? applyThreadStatusUpdate(prev, threadId, 'idle') : prev));
    p.setMessagesByThread((prev) => applyCancelToMessages(prev, threadId));
    p.pushMessage(logTarget, `已请求中断线程 ${threadId} 当前轮次`);
  } catch (err) {
    p.pushMessage(logTarget, `中断轮次失败: ${formatBridgeError(err)}`);
  }
}
