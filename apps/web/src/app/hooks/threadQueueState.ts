import type { StudioId } from '../../contracts/os.ts';
import type { ComposerQueueItem } from '../../shell/Composer.tsx';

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
