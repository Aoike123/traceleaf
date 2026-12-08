import type {
  CodeProjectGroup,
  ExecutionTrack,
  StudioSessionCtx,
  ThreadNode,
  ThreadRecord,
} from '../../contracts/os.ts';
import { type ThreadSummary, type WorkspaceSummary } from '../../lib/bridge.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import type { AssistantMessage } from '../../shell/right-rail/formatters.ts';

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
    employee_id: typeof params.ctx.focus_json?.employee_id === 'string' ? params.ctx.focus_json.employee_id : null,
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
  activeEmployeeId?: string | null;
}): StudioSessionCtx {
  const preferredWs = params.codeWorkspaceId?.trim() || params.activeCodeThread?.workspace_id || '';
  const matches = params.codeProjects.filter(group => group.worktrees.some(w => w.id === params.worktree));
  const grp = preferredWs
    ? params.codeProjects.find(group => group.workspaceId === preferredWs)
    : matches.length === 1 ? matches[0] : undefined;
  const thread = params.activeCodeThread;
  const scopedThread = thread?.workspace_id && preferredWs && thread.workspace_id !== preferredWs ? null : thread;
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
    thread_id: scopedThread?.id ?? '',
    role_id: scopedThread?.role_id ?? params.activeEmployeeRoleId ?? 'rust_architect',
    focus_json: {
      worktree: params.worktree,
      ...(params.activeEmployeeId ? { employee_id: params.activeEmployeeId } : {}),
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
