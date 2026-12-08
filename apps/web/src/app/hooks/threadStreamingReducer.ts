/**
 * Pure thread selection, workspace resolution, session context builders,
 * and streaming/preview message state transitions.
 * Extracted from `useThreadStreaming.ts` (R4 split).
 */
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
  StudioId,
  StudioSessionCtx,
  ThreadNode,
  ThreadRecord,
  UsagePriority,
  VideoProjectEntry,
  WorkflowRecord,
} from '../../contracts/os.ts';
import type { Dispatch, MutableRefObject, SetStateAction } from 'react';
import type { QueuedDispatchTarget } from './useTurnQueue.ts';
import {
  formatBridgeError,
  getTelemetryOverview,
  type RuntimeBridgeInfo,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../../lib/bridge.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import type { ComposerQueueItem } from '../../shell/Composer.tsx';
import {
  cancelStudioTurn,
  createStudioThread,
  fetchThreadHistory,
  forkThreadWithTree,
  historyViewToTurnMessages,
  resolveThreadLineage,
  sendStudioTurn,
  steerStudioTurn,
  switchThreadBranch,
} from '../../lib/thread-actions.ts';
import type { AssistantMessage } from '../../shell/right-rail/formatters.ts';
import { reconcileTurnAckMessages } from '../kernelMessageMapper.ts';
import { buildExecutionTrack, resolveConfigCascade } from './trackResolution.ts';

export type AssistantFocusMode = 'inherit' | 'explicitNone';

export function resolveAssistantFocus<T>(
  focusOverride: T | null | undefined,
  currentSelection: T | null | undefined,
  focusMode: AssistantFocusMode = 'inherit',
): T | null {
  if (focusMode === 'explicitNone') return null;
  if (focusOverride !== undefined) return focusOverride;
  return currentSelection ?? null;
}

export type TurnQueueMap = Record<string, ComposerQueueItem[]>;

export interface QueueItemPinMeta {
  id?: string;
  threadId?: string | null;
  workspaceId?: string | null;
  employeeId?: string | null;
  studioId?: StudioId;
  roleId?: string | null;
  isolationRef?: string | null;
}

export function enqueueThreadQueueItem(
  queues: TurnQueueMap,
  scopeKey: string,
  text: string,
  idOrMeta?: string | QueueItemPinMeta,
  maybeMeta?: QueueItemPinMeta,
): TurnQueueMap {
  const trimmed = text.trim();
  if (!trimmed || !scopeKey) return queues;
  const meta: QueueItemPinMeta =
    typeof idOrMeta === 'string' ? { ...(maybeMeta ?? {}), id: idOrMeta } : (idOrMeta ?? {});
  const id =
    meta.id ?? `q_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
  const current = queues[scopeKey] ?? [];
  const item: ComposerQueueItem = {
    id,
    text: trimmed,
    status: 'queued',
    ...(meta.threadId !== undefined ? { threadId: meta.threadId } : {}),
    ...(meta.workspaceId !== undefined ? { workspaceId: meta.workspaceId } : {}),
    ...(meta.employeeId !== undefined ? { employeeId: meta.employeeId } : {}),
    ...(meta.studioId !== undefined ? { studioId: meta.studioId } : {}),
    ...(meta.roleId !== undefined ? { roleId: meta.roleId } : {}),
    ...(meta.isolationRef !== undefined ? { isolationRef: meta.isolationRef } : {}),
  };
  return {
    ...queues,
    [scopeKey]: [...current, item],
  };
}

export function removeThreadQueueItem(
  queues: TurnQueueMap,
  scopeKey: string,
  itemId: string,
): TurnQueueMap {
  const current = queues[scopeKey];
  if (!current || current.length === 0) return queues;
  const next = current.filter((item) => item.id !== itemId);
  if (next.length === current.length) return queues;
  if (next.length === 0) {
    const copy = { ...queues };
    delete copy[scopeKey];
    return copy;
  }
  return { ...queues, [scopeKey]: next };
}

export function markQueueHeadDispatching(
  queues: TurnQueueMap,
  scopeKey: string,
  itemId: string,
): TurnQueueMap {
  const current = queues[scopeKey];
  if (!current || current.length === 0 || current[0]!.id !== itemId) return queues;
  return {
    ...queues,
    [scopeKey]: [{ ...current[0]!, status: 'dispatching', error: undefined }, ...current.slice(1)],
  };
}

export function ackQueueHeadDispatch(
  queues: TurnQueueMap,
  scopeKey: string,
  itemId: string,
): TurnQueueMap {
  const current = queues[scopeKey];
  if (!current || current.length === 0 || current[0]!.id !== itemId) return queues;
  const rest = current.slice(1);
  if (rest.length === 0) {
    const copy = { ...queues };
    delete copy[scopeKey];
    return copy;
  }
  return { ...queues, [scopeKey]: rest };
}

export function failQueueHeadDispatch(
  queues: TurnQueueMap,
  scopeKey: string,
  itemId: string,
  error: string,
): TurnQueueMap {
  const current = queues[scopeKey];
  if (!current || current.length === 0 || current[0]!.id !== itemId) return queues;
  return {
    ...queues,
    [scopeKey]: [{ ...current[0]!, status: 'failed', error }, ...current.slice(1)],
  };
}

export interface CanonicalTargetTuple {
  studioId: StudioId;
  workspaceId: string | null;
  worktreeId: string | null;
  employeeId: string | null;
  threadId: string | null;
}

export function validateCanonicalDispatchTarget(
  expected: Partial<CanonicalTargetTuple> | undefined,
  actual: Partial<CanonicalTargetTuple>,
): { ok: boolean; error?: string } {
  if (!expected) return { ok: true };
  if (expected.studioId && actual.studioId && expected.studioId !== actual.studioId) {
    return { ok: false, error: `工作区类型不匹配（预期 ${expected.studioId}，实际 ${actual.studioId}）` };
  }
  if (
    expected.workspaceId !== undefined &&
    expected.workspaceId !== null &&
    actual.workspaceId !== undefined &&
    actual.workspaceId !== null &&
    expected.workspaceId !== actual.workspaceId
  ) {
    return {
      ok: false,
      error: `目标项目不匹配（预期 ${expected.workspaceId}，实际 ${actual.workspaceId}）`,
    };
  }
  if (
    expected.worktreeId !== undefined &&
    expected.worktreeId !== null &&
    actual.worktreeId !== undefined &&
    actual.worktreeId !== null &&
    expected.worktreeId !== actual.worktreeId
  ) {
    return {
      ok: false,
      error: `目标 Worktree 不匹配（预期 ${expected.worktreeId}，实际 ${actual.worktreeId}）`,
    };
  }
  if (
    expected.employeeId !== undefined &&
    expected.employeeId !== null &&
    actual.employeeId !== undefined &&
    actual.employeeId !== null &&
    expected.employeeId !== actual.employeeId
  ) {
    return {
      ok: false,
      error: `目标数字员工不匹配（预期 ${expected.employeeId}，实际 ${actual.employeeId}）`,
    };
  }
  if (
    expected.threadId !== undefined &&
    expected.threadId !== null &&
    actual.threadId !== undefined &&
    actual.threadId !== null &&
    expected.threadId !== actual.threadId
  ) {
    return {
      ok: false,
      error: `目标线程不匹配（预期 ${expected.threadId}，实际 ${actual.threadId}）`,
    };
  }
  return { ok: true };
}

export function buildPreThreadQueueKey(
  workspaceId: string | null | undefined,
  employeeId: string | null | undefined,
  worktreeId?: string | null,
): string {
  return `pre:${workspaceId?.trim() || ''}:${employeeId?.trim() || ''}:${worktreeId?.trim() ?? ''}`;
}

export interface QueueMigrationOwnerMatch {
  workspaceId?: string | null;
  employeeId?: string | null;
  isolationRef?: string | null;
}

export function migrateThreadQueueScope(
  queues: TurnQueueMap,
  fromScopeKey: string,
  toScopeKey: string,
  ownerMatch?: QueueMigrationOwnerMatch,
): TurnQueueMap {
  if (!fromScopeKey || !toScopeKey || fromScopeKey === toScopeKey) return queues;
  const pending = queues[fromScopeKey];
  if (!pending || pending.length === 0) return queues;
  const copy = { ...queues };
  const matched: ComposerQueueItem[] = [];
  const retained: ComposerQueueItem[] = [];
  for (const item of pending) {
    const okWorkspace =
      !ownerMatch?.workspaceId || !item.workspaceId || item.workspaceId === ownerMatch.workspaceId;
    const okEmployee =
      !ownerMatch?.employeeId || !item.employeeId || item.employeeId === ownerMatch.employeeId;
    const okIsolation =
      !ownerMatch?.isolationRef || !item.isolationRef || item.isolationRef === ownerMatch.isolationRef;
    if (okWorkspace && okEmployee && okIsolation) {
      matched.push(item.threadId ? item : { ...item, threadId: toScopeKey });
    } else {
      retained.push(item);
    }
  }
  if (matched.length === 0) return queues;
  if (retained.length === 0) {
    delete copy[fromScopeKey];
  } else {
    copy[fromScopeKey] = retained;
  }
  copy[toScopeKey] = [...(copy[toScopeKey] ?? []), ...matched];
  return copy;
}

export function getNextAutoDispatchItem(
  queue: readonly ComposerQueueItem[] | undefined,
  isThreadRunning: boolean,
): ComposerQueueItem | null {
  if (isThreadRunning || !queue || queue.length === 0) return null;
  const head = queue[0]!;
  if (head.status === 'dispatching' || head.status === 'failed') return null;
  return head;
}

export function resolveCodeWorkspaceId(params: {
  worktreeLabel: string;
  codeProjects: CodeProjectGroup[];
  tauriWorkspaces: WorkspaceSummary[];
  activeThread?: ThreadSummary | ThreadRecord | null;
  explicitWorkspaceId?: string | null;
  activeEmployeeWorkspaceId?: string | null;
}): string | undefined {
  if (params.explicitWorkspaceId?.trim()) {
    return params.explicitWorkspaceId.trim();
  }
  if (
    params.activeThread &&
    params.activeThread.studio_id === 'code' &&
    params.activeThread.workspace_id &&
    (!params.activeThread.isolation_ref || params.activeThread.isolation_ref === params.worktreeLabel)
  ) {
    return params.activeThread.workspace_id;
  }
  const matchingGroups = params.codeProjects.filter((g) =>
    g.worktrees.some((wt) => wt.id === params.worktreeLabel),
  );
  if (matchingGroups.length === 1 && matchingGroups[0]?.workspaceId) {
    return matchingGroups[0].workspaceId;
  }
  if (matchingGroups.length > 1) {
    if (params.activeEmployeeWorkspaceId?.trim()) {
      const empMatches = matchingGroups.filter(
        (g) => g.workspaceId === params.activeEmployeeWorkspaceId?.trim(),
      );
      if (empMatches.length === 1 && empMatches[0]?.workspaceId) {
        return empMatches[0].workspaceId;
      }
    }
    return undefined;
  }
  const codeWorkspaces = params.tauriWorkspaces.filter((w) => w.studio_id === 'code');
  if (codeWorkspaces.length === 1) return codeWorkspaces[0]!.id;
  return undefined;
}

export function isLegacySystemInboxThread(thread: { id: string; role_id?: string }): boolean {
  return thread.role_id === 'ceo' || thread.id.startsWith('os-pool:media-inbox:');
}

export function selectScopedThread<
  T extends Pick<ThreadSummary, 'id' | 'studio_id' | 'workspace_id' | 'archived' | 'isolation_ref'> & {
    employee_id?: string | null;
    role_id?: string;
  },
>(
  list: readonly T[],
  params: {
    studioId: StudioId;
    workspaceId?: string;
    preferredThreadId?: string | null;
    isolationRef?: string | null;
    employeeId?: string | null;
    roleId?: string | null;
    strictWorkspace?: boolean;
    employees?: readonly EmployeeRecord[];
    allowLegacyFallback?: boolean;
  },
): T | null {
  if (params.strictWorkspace && !params.workspaceId) {
    return null;
  }
  const inScope = (thread: T) =>
    !thread.archived &&
    !isLegacySystemInboxThread(thread) &&
    thread.studio_id === params.studioId &&
    (params.workspaceId === undefined || thread.workspace_id === params.workspaceId);

  const employeeId = params.employeeId?.trim() || null;
  const legacyUniqueMatch = (() => {
    if (params.allowLegacyFallback === false) return false;
    if (!employeeId) return true;
    if (!params.employees) return true;
    const roleMatches = params.employees.filter(
      (emp) =>
        emp.view_kind === params.studioId &&
        (!params.roleId || emp.role_id === params.roleId) &&
        (emp.workspace_id == null ||
          params.workspaceId === undefined ||
          emp.workspace_id === params.workspaceId),
    );
    return roleMatches.length === 1 && roleMatches[0]?.id === employeeId;
  })();
  const matchesEmployeeExact = (thread: T) =>
    inScope(thread) && (!employeeId || thread.employee_id === employeeId);
  const matchesLegacyFallback = (thread: T) =>
    inScope(thread) &&
    (!employeeId ||
      (legacyUniqueMatch &&
        (thread.employee_id == null || thread.employee_id === '') &&
        (!params.roleId || !thread.role_id || thread.role_id === params.roleId)));

  const hasExactEmployeeThread = Boolean(employeeId && list.some(matchesEmployeeExact));

  const matchesIsolation = (thread: T) =>
    !params.isolationRef ||
    thread.isolation_ref === params.isolationRef ||
    thread.id === params.isolationRef;

  const preferred = params.preferredThreadId
    ? list.find((t) => {
        if (t.id !== params.preferredThreadId) return false;
        if (!matchesIsolation(t)) return false;
        if (employeeId) {
          if (t.employee_id) return t.employee_id === employeeId && inScope(t);
          return !hasExactEmployeeThread && matchesLegacyFallback(t);
        }
        return inScope(t);
      })
    : undefined;
  if (preferred) return preferred;

  if (params.isolationRef) {
    const exactIsolation =
      list.find((t) => matchesEmployeeExact(t) && matchesIsolation(t)) ??
      (!hasExactEmployeeThread
        ? list.find((t) => matchesLegacyFallback(t) && matchesIsolation(t))
        : undefined);
    return exactIsolation ?? null;
  }

  return (
    list.find(matchesEmployeeExact) ??
    (!hasExactEmployeeThread ? list.find(matchesLegacyFallback) : undefined) ??
    null
  );
}

export interface AtomicJumpTargetInput {
  studioId: StudioId;
  employeeId?: string | null;
  employee?: EmployeeRecord | null;
  workspaceId?: string | null;
  threadId?: string | null;
  videoProject?: VideoProjectEntry;
  worktreeId?: string | null;
}

export interface AtomicJumpBindingResult {
  employee: EmployeeRecord | null;
  departmentId: string | null;
  workspaceId: string | null;
  videoProject: VideoProjectEntry | null;
  worktreeId: string | null;
  threadId: string | null;
}

export function resolveAtomicJumpBinding(params: {
  target: AtomicJumpTargetInput;
  employees: readonly EmployeeRecord[];
  activeEmployee: EmployeeRecord | null;
  codeProjects: readonly CodeProjectGroup[];
  videoProjects: readonly VideoProjectEntry[];
  threads: readonly ThreadRecord[];
}): AtomicJumpBindingResult {
  const { target, employees, activeEmployee, codeProjects, videoProjects, threads } = params;
  const explicitThread = target.threadId
    ? threads.find((t) => t.id === target.threadId && !t.archived)
    : undefined;

  const targetEmpId = target.employee?.id ?? target.employeeId ?? explicitThread?.employee_id ?? null;
  const resolvedEmployee =
    target.employee ??
    (targetEmpId ? employees.find((e) => e.id === targetEmpId) : undefined) ??
    (activeEmployee &&
    activeEmployee.view_kind === target.studioId &&
    (!target.workspaceId || !activeEmployee.workspace_id || activeEmployee.workspace_id === target.workspaceId)
      ? activeEmployee
      : undefined) ??
    (target.workspaceId
      ? employees.find((e) => e.view_kind === target.studioId && e.workspace_id === target.workspaceId)
      : undefined) ??
    employees.find((e) => e.view_kind === target.studioId) ??
    null;

  const targetWorktreeGroup = (() => {
    if (!target.worktreeId) return undefined;
    const preferredWs =
      target.workspaceId ??
      explicitThread?.workspace_id ??
      target.employee?.workspace_id ??
      (activeEmployee?.view_kind === target.studioId ? activeEmployee.workspace_id : null) ??
      null;
    if (preferredWs) {
      const exact = codeProjects.find(
        (g) =>
          g.workspaceId === preferredWs && g.worktrees.some((wt) => wt.id === target.worktreeId),
      );
      if (exact) return exact;
    }
    const matches = codeProjects.filter((g) =>
      g.worktrees.some((wt) => wt.id === target.worktreeId),
    );
    return matches.length === 1 ? matches[0] : undefined;
  })();

  const resolvedWorkspaceId =
    target.workspaceId ??
    explicitThread?.workspace_id ??
    target.videoProject?.workspaceId ??
    targetWorktreeGroup?.workspaceId ??
    resolvedEmployee?.workspace_id ??
    null;

  const matchedVideoProject =
    target.videoProject ??
    (target.studioId === 'video' && resolvedWorkspaceId
      ? videoProjects.find((p) => p.workspaceId === resolvedWorkspaceId || p.id === resolvedWorkspaceId) ?? null
      : null);

  const resolvedWorktreeId =
    target.studioId === 'code'
      ? target.worktreeId ??
        explicitThread?.isolation_ref ??
        codeProjects.find((g) => !resolvedWorkspaceId || g.workspaceId === resolvedWorkspaceId)?.worktrees[0]?.id ??
        null
      : null;

  const scopedThread = selectScopedThread(threads, {
    studioId: target.studioId,
    workspaceId: resolvedWorkspaceId ?? undefined,
    preferredThreadId: target.threadId,
    isolationRef: resolvedWorktreeId,
    employeeId: resolvedEmployee?.id ?? null,
    roleId: resolvedEmployee?.role_id ?? null,
    strictWorkspace: target.studioId === 'code',
    employees,
  });

  const resolvedThreadId =
    explicitThread &&
    explicitThread.studio_id === target.studioId &&
    (!resolvedWorkspaceId || explicitThread.workspace_id === resolvedWorkspaceId) &&
    (!resolvedEmployee?.id ||
      !explicitThread.employee_id ||
      explicitThread.employee_id === resolvedEmployee.id) &&
    (!resolvedWorktreeId ||
      explicitThread.isolation_ref === resolvedWorktreeId ||
      explicitThread.id === resolvedWorktreeId)
      ? explicitThread.id
      : scopedThread?.id ?? null;

  return {
    employee: resolvedEmployee,
    departmentId: resolvedEmployee?.department_id ?? null,
    workspaceId: resolvedWorkspaceId,
    videoProject: matchedVideoProject,
    worktreeId: resolvedWorktreeId,
    threadId: resolvedThreadId,
  };
}

export function buildPreviewTurnPair(params: {
  threadId: string;
  studioId: StudioId;
  roleId: string;
  title: string;
  text: string;
  model: string;
  effort: string;
  worktree: string;
  focusLabel?: string;
  isolationRef?: string | null;
  parentLeafId?: string | null;
  baseTurnSeq: number;
  nowMs?: number;
}): {
  userMsg: ThreadTurnMessage;
  assistantMsg: ThreadTurnMessage;
  userNode: ThreadNode;
  assistantNode: ThreadNode;
} {
  const now = params.nowMs ?? Date.now();
  const userNodeId = `node_u_${now.toString(36)}`;
  const assistantNodeId = `node_a_${(now + 1).toString(36)}`;

  const userMsg: ThreadTurnMessage = {
    id: userNodeId,
    threadId: params.threadId,
    nodeId: userNodeId,
    role: 'user',
    text: params.text,
    workedSteps: [],
    focusLabel: params.focusLabel,
    trackLabel: `${params.model || '自适应'} · ${params.effort}`,
    createdAtMs: now,
  };

  const assistantReplyText =
    params.studioId === 'code'
      ? `已在隔离副本「${params.isolationRef ?? params.worktree}」登记任务指令（预览模式，连接桌面端内核后将实时执行并流式返回工具结果）。`
      : `已带入${params.focusLabel ? `「${params.focusLabel}」` : '当前项目'}上下文（预览模式，连接桌面端内核后将驱动实时工具执行）。`;

  const assistantMsg: ThreadTurnMessage = {
    id: assistantNodeId,
    threadId: params.threadId,
    nodeId: assistantNodeId,
    role: 'assistant',
    text: assistantReplyText,
    reasoningText: `上下文检查：studio=${params.studioId}，role=${params.roleId}${params.focusLabel ? `，focus=${params.focusLabel}` : ''}。当前为浏览器预览模式。`,
    workedSteps: [
      {
        id: `ws_${now}`,
        kind: 'reasoning',
        title: '上下文装载与路由校验',
        detail: `${params.model || '自适应'} (${params.effort}) · ${params.focusLabel ?? params.title}`,
        duration_ms: 48,
        ok: true,
      },
    ],
    trackLabel: `Preview · ${params.model || '自适应'}`,
    streaming: false,
    status: 'completed',
    createdAtMs: now + 1,
  };

  const userNode: ThreadNode = {
    id: userNodeId,
    thread_id: params.threadId,
    parent_node_id: params.parentLeafId ?? null,
    turn_seq: params.baseTurnSeq,
    kind: 'message',
    payload: { role: 'user', text: params.text, focus_label: params.focusLabel },
    created_at_ms: now,
  };

  const assistantNode: ThreadNode = {
    id: assistantNodeId,
    thread_id: params.threadId,
    parent_node_id: userNodeId,
    turn_seq: params.baseTurnSeq,
    kind: 'message',
    payload: {
      role: 'assistant',
      text: assistantReplyText,
      worked_steps: assistantMsg.workedSteps,
      track_label: assistantMsg.trackLabel,
    },
    created_at_ms: now + 1,
  };

  return { userMsg, assistantMsg, userNode, assistantNode };
}

export function applyTurnAckToThreads<
  T extends Pick<ThreadSummary, 'id' | 'status' | 'active_leaf_id' | 'updated_at_ms'>,
>(list: readonly T[], threadId: string, userNodeId: string, nowMs: number = Date.now()): T[] {
  return list.map((t) =>
    t.id === threadId
      ? {
          ...t,
          status: t.status === 'done' || t.status === 'error' ? t.status : 'running',
          active_leaf_id: t.active_leaf_id ?? userNodeId,
          updated_at_ms: nowMs,
        }
      : t,
  );
}

export function applyThreadLeafUpdate<T extends Pick<ThreadSummary, 'id' | 'active_leaf_id'>>(
  list: readonly T[],
  threadId: string,
  leafNodeId: string,
): T[] {
  return list.map((t) => (t.id === threadId ? { ...t, active_leaf_id: leafNodeId } : t));
}

export function applyThreadStatusUpdate<T extends Pick<ThreadSummary, 'id' | 'status'>>(
  list: readonly T[],
  threadId: string,
  status: ThreadRecord['status'],
): T[] {
  return list.map((t) => (t.id === threadId ? { ...t, status } : t));
}

export function applyCancelToMessages(
  prev: Record<string, ThreadTurnMessage[]>,
  threadId: string,
): Record<string, ThreadTurnMessage[]> {
  return {
    ...prev,
    [threadId]: (prev[threadId] ?? []).map((m) =>
      m.streaming ? { ...m, streaming: false, status: 'cancelled' } : m,
    ),
  };
}

export function appendSteerMessage(
  prev: Record<string, ThreadTurnMessage[]>,
  threadId: string,
  text: string,
  nowMs: number = Date.now(),
): Record<string, ThreadTurnMessage[]> {
  const id = `steer_${nowMs.toString(36)}`;
  return {
    ...prev,
    [threadId]: [
      ...(prev[threadId] ?? []),
      {
        id,
        threadId,
        nodeId: id,
        role: 'user',
        text: `[实时引导] ${text}`,
        workedSteps: [],
        createdAtMs: nowMs,
      },
    ],
  };
}

export function buildForkedMessagesPrefix(
  existingMsgs: readonly ThreadTurnMessage[],
  forkedThreadId: string,
  fromNodeId: string,
): ThreadTurnMessage[] {
  const cutIdx = existingMsgs.findIndex((m) => m.nodeId === fromNodeId || m.id === fromNodeId);
  return (cutIdx >= 0 ? existingMsgs.slice(0, cutIdx + 1) : existingMsgs).map((m, idx) => ({
    ...m,
    id: `${forkedThreadId}_m${idx + 1}`,
    threadId: forkedThreadId,
  }));
}

export function lineageNodesToTurnMessages(lineage: readonly ThreadNode[]): ThreadTurnMessage[] {
  return lineage.map((n) => ({
    id: n.id,
    threadId: n.thread_id,
    nodeId: n.id,
    role: n.payload.role,
    text: n.payload.text,
    workedSteps: n.payload.worked_steps ?? [],
    focusLabel: n.payload.focus_label,
    trackLabel: n.payload.track_label,
    costUsd: n.payload.cost_usd,
    tokensSummary: n.payload.tokens_summary,
    streaming: false,
    status: 'completed',
    createdAtMs: n.created_at_ms,
  }));
}

export function buildCodeThreadRecord(params: {
  threadId: string;
  ctx: StudioSessionCtx;
  track: ExecutionTrack;
  fallbackIsolationRef: string | null;
  nowMs?: number;
}): ThreadRecord {
  const now = params.nowMs ?? Date.now();
  const reqWt =
    typeof params.ctx.focus_json?.worktree === 'string' && params.ctx.focus_json.worktree.trim()
      ? params.ctx.focus_json.worktree
      : null;
  return {
    id: params.threadId,
    workspace_id: params.ctx.workspace_id,
    studio_id: 'code',
    parent_thread_id: null,
    role_id: params.ctx.role_id,
    title: `Code · ${params.ctx.workspace_id}`,
    active_leaf_id: null,
    track: params.track,
    ext_session_id: null,
    isolation_ref: reqWt ?? params.fallbackIsolationRef,
    status: 'idle',
    archived: false,
    created_at_ms: now,
    updated_at_ms: now,
  };
}

export function buildCodeSessionCtx(params: {
  kernelConnected: boolean;
  codeProjects: readonly CodeProjectGroup[];
  tauriWorkspaces: readonly WorkspaceSummary[];
  worktree: string;
  codeWorkspaceId?: string;
  activeCodeThread?: (Pick<ThreadSummary, 'id' | 'role_id'> & { workspace_id?: string }) | null;
  activeEmployeeRoleId?: string | null;
}): StudioSessionCtx {
  const preferredWs = params.codeWorkspaceId?.trim() || params.activeCodeThread?.workspace_id || '';
  const grp =
    (preferredWs
      ? params.codeProjects.find((g) => g.workspaceId === preferredWs)
      : undefined) ??
    (() => {
      const matches = params.codeProjects.filter((g) =>
        g.worktrees.some((wt) => wt.id === params.worktree),
      );
      return matches.length === 1 ? matches[0] : undefined;
    })();
  const wt = grp?.worktrees.find((w) => w.id === params.worktree);
  const resolvedWorkspaceId = preferredWs || grp?.workspaceId || '';
  return {
    studio_id: 'code',
    workspace_id: resolvedWorkspaceId,
    root_path:
      wt?.rootPath ??
      grp?.rootPath ??
      (resolvedWorkspaceId
        ? params.tauriWorkspaces.find((w) => w.id === resolvedWorkspaceId)?.root_path
        : undefined) ??
      '',
    thread_id: params.kernelConnected ? (params.activeCodeThread?.id ?? '') : params.worktree,
    role_id: params.activeCodeThread?.role_id ?? params.activeEmployeeRoleId ?? 'rust_architect',
    focus_json: {
      worktree: params.worktree,
      ...(resolvedWorkspaceId ? { workspace_id: resolvedWorkspaceId } : {}),
    },
  };
}

export function buildVideoSessionCtx(params: {
  activeVideoProject: { workspaceId?: string; rootPath?: string };
  activeVideoThread?: Pick<ThreadSummary, 'id' | 'role_id'> | null;
  tauriWorkspaces: readonly WorkspaceSummary[];
  focusSelection: { kind: string; id: string; label: string } | null;
}): StudioSessionCtx {
  return {
    studio_id: 'video',
    workspace_id: params.activeVideoProject.workspaceId ?? '',
    root_path:
      params.activeVideoProject.rootPath ??
      params.tauriWorkspaces.find((w) => w.id === params.activeVideoProject.workspaceId)
        ?.root_path ??
      '',
    thread_id: params.activeVideoThread?.id ?? '',
    role_id: params.activeVideoThread?.role_id ?? 'video_director',
    focus_json: params.focusSelection
      ? {
          kind: params.focusSelection.kind,
          id: params.focusSelection.id,
          label: params.focusSelection.label,
        }
      : null,
  };
}

export function toAssistantMessages(list: readonly ThreadTurnMessage[] | undefined): AssistantMessage[] {
  if (!list) return [];
  return list.map(
    ({
      id,
      nodeId,
      turnId,
      role,
      text,
      reasoningText,
      workedSteps,
      focusLabel,
      trackLabel,
      costUsd,
      tokensSummary,
      streaming,
      status,
    }) => ({
      id,
      nodeId,
      turnId,
      role,
      text,
      reasoningText,
      workedSteps,
      focusLabel,
      trackLabel,
      costUsd,
      tokensSummary,
      streaming,
      status,
    }),
  );
}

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
    const now = Date.now();
    if (strictWorkspace && !req.workspaceId) {
      p.pushMessage(req.target, '派发失败: 请先在左侧选择明确的代码工作区');
      return false;
    }
    const matched = selectScopedThread(p.threads, {
      studioId: req.studioId,
      workspaceId: req.workspaceId,
      preferredThreadId: req.preferredThreadId ?? (req.preserveForeground ? null : p.activeThreadIdRef.current),
      isolationRef: req.isolationRef,
      employeeId: pinnedEmployeeId,
      roleId: req.roleId,
      strictWorkspace,
      employees: p.employees,
    });
    let threadId = matched?.id ?? null;
    let createdNewThread = false;
    let resolvedWorkspaceId = matched?.workspace_id ?? req.workspaceId ?? '';
    if (!threadId) {
      createdNewThread = true;
      const wsId = req.workspaceId ?? (req.studioId === 'code' ? 'ws_code_meridian' : 'ws_vid_mv');
      resolvedWorkspaceId = wsId;
      const initial = buildInitialTrack(req.roleId, req.studioId);
      const created = await createStudioThread({
        workspace_id: wsId,
        studio_id: req.studioId,
        role_id: req.roleId,
        title: req.title,
        track: initial.track,
        employee_id: pinnedEmployeeId,
        combo_hub_id: initial.cascade.context.combo_hub_id ?? p.pendingComboHubId ?? null,
        usage_priority: initial.cascade.effectiveUsagePriority ?? null,
        usage_priority_explicit: Boolean(
          p.pendingUsagePriority || initial.cascade.context.usage_priority_source === 'thread',
        ),
        pinned_pool_id: initial.cascade.effectivePinnedPoolId ?? null,
      });
      threadId = created.thread_id;
      p.setThreads((prev) => [
        {
          id: threadId!,
          workspace_id: wsId,
          studio_id: req.studioId,
          parent_thread_id: null,
          role_id: req.roleId,
          title: req.title,
          active_leaf_id: null,
          track: created.track,
          ext_session_id: null,
          isolation_ref: req.isolationRef ?? null,
          status: 'idle',
          archived: false,
          created_at_ms: now,
          updated_at_ms: now,
          employee_id: pinnedEmployeeId,
          combo_hub_id: initial.cascade.context.combo_hub_id,
          usage_priority: initial.cascade.effectiveUsagePriority,
          usage_priority_explicit: initial.cascade.context.usage_priority_source === 'thread',
          pinned_pool_id: initial.cascade.effectivePinnedPoolId,
        },
        ...prev,
      ]);
      p.onClearPendingThreadOverrides?.();
    }
    const postValidation = validateCanonicalDispatchTarget(req.expectedTarget, {
      studioId: req.studioId,
      workspaceId: resolvedWorkspaceId || null,
      worktreeId: matched?.isolation_ref ?? req.isolationRef ?? null,
      employeeId: matched?.employee_id ?? pinnedEmployeeId,
      threadId,
    });
    if (!postValidation.ok) {
      p.pushMessage(req.target, `派发拦截（线程目标冲突）: ${postValidation.error}`);
      return false;
    }
    req.onThreadResolved?.({
      threadId,
      created: createdNewThread,
      workspaceId: resolvedWorkspaceId,
      employeeId: pinnedEmployeeId,
      isolationRef: req.isolationRef ?? null,
    });
    activateThread(threadId);
    const pair = buildPreviewTurnPair({
      threadId,
      studioId: req.studioId,
      roleId: req.roleId,
      title: req.title,
      text: req.text,
      model: p.model,
      effort: p.effort,
      worktree: p.worktree,
      focusLabel: req.focusLabel,
      isolationRef: req.isolationRef,
      parentLeafId: p.threads.find((t) => t.id === threadId)?.active_leaf_id ?? null,
      baseTurnSeq: p.threadNodes.length + 1,
      nowMs: now,
    });
    req.onTurnDispatched?.({ threadId, turnId: pair.assistantNode.id });
    p.setMessagesByThread((prev) => ({
      ...prev,
      [threadId!]: [...(prev[threadId!] ?? []), pair.userMsg, pair.assistantMsg],
    }));
    p.setThreadNodes((prev) => [...prev, pair.userNode, pair.assistantNode]);
    p.setThreads((prev) => applyThreadLeafUpdate(prev, threadId!, pair.assistantNode.id));
    p.pushMessage(req.target, `已在本地会话 ${threadId} 登记 · ${p.model} · ${req.text}`);
    return true;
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
      worktreeId: existing?.isolation_ref ?? req.isolationRef ?? null,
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
    if (p.bridge.mode === 'tauri') {
      p.setTauriThreads((prev) => [{ ...forked, status: forked.status }, ...(prev ?? [])]);
      void fetchThreadHistory(forked.id)
        .then((view) => {
          const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
          p.setBranchLeavesByThread((prev) => ({ ...prev, [forked.id]: branchLeaves }));
          if (nodes.length > 0) p.setThreadNodes((prev) => [...prev.filter((n) => n.thread_id !== forked.id), ...nodes]);
          if (activeMessages.length > 0) p.setMessagesByThread((prev) => ({ ...prev, [forked.id]: activeMessages }));
        })
        .catch(() => {});
    }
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
    if (p.bridge.mode === 'tauri') {
      const view = await fetchThreadHistory(threadId);
      const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
      p.setBranchLeavesByThread((prev) => ({ ...prev, [threadId]: branchLeaves }));
      p.setThreadNodes((prev) => [...prev.filter((n) => n.thread_id !== threadId), ...nodes]);
      p.setMessagesByThread((prev) => ({ ...prev, [threadId]: activeMessages }));
    } else {
      const lineage = resolveThreadLineage(
        p.threadNodes.filter((n) => n.thread_id === threadId),
        leafNodeId,
      );
      if (lineage.length > 0) {
        p.setMessagesByThread((prev) => ({ ...prev, [threadId]: lineageNodesToTurnMessages(lineage) }));
      }
    }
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
  try {
    return await dispatchStudioTurnAction(dispatchDeps, {
      target: 'ops',
      studioId: 'video',
      roleId: cur.activeEmployee?.view_kind === 'video' ? cur.activeEmployee.role_id : 'video_director',
      title: `Video · ${cur.activeVideoProjectId}`,
      text,
      focusJson: {
        project_id: cur.activeVideoProjectId,
        model: cur.model,
        effort: cur.effort,
        source: 'video_assistant',
        ...(focusJson ?? {}),
      },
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
    focusJson: { model: cur.model, effort: cur.effort, source: 'turn_queue' },
    preferredThreadId: th ? th.id : null,
    isolationRef,
    workspaceId,
    pinnedEmployeeId,
    preserveForeground: true,
    expectedTarget: {
      studioId: target.studioId,
      workspaceId: target.workspaceId,
      worktreeId: target.isolationRef,
      employeeId: target.employeeId,
      threadId: target.threadId,
    },
  });
}
