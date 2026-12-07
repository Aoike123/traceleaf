/**
 * Pure mappers and idempotent turn-message reconciliation helpers for Tauri kernel sync.
 * Extracted from `useTauriKernelSync.ts` (R4 split).
 */
import type { ThreadRecord } from '../contracts/os.ts';
import type { TelemetryOverview, ThreadSummary } from '../lib/bridge.ts';
import type { ThreadTurnMessage } from '../lib/telemetry-models.ts';

const TERMINAL_TURN_STATUSES = new Set<ThreadTurnMessage['status']>([
  'completed',
  'failed',
  'cancelled',
  'interrupted',
]);

export function toThreadRecord(summary: ThreadSummary): ThreadRecord {
  const status: ThreadRecord['status'] =
    summary.status === 'running' ||
    summary.status === 'blocked' ||
    summary.status === 'done' ||
    summary.status === 'error'
      ? summary.status
      : 'idle';
  return {
    id: summary.id,
    workspace_id: summary.workspace_id,
    studio_id: summary.studio_id,
    parent_thread_id: summary.parent_thread_id,
    role_id: summary.role_id,
    title: summary.title,
    active_leaf_id: summary.active_leaf_id,
    track: summary.track,
    ext_session_id: summary.ext_session_id,
    isolation_ref: summary.isolation_ref,
    status,
    archived: summary.archived,
    created_at_ms: summary.created_at_ms,
    updated_at_ms: summary.updated_at_ms,
    ...(summary.combo_hub_id !== undefined ? { combo_hub_id: summary.combo_hub_id } : {}),
    ...(summary.employee_id !== undefined ? { employee_id: summary.employee_id } : {}),
    ...(summary.usage_priority !== undefined ? { usage_priority: summary.usage_priority } : {}),
    ...(summary.usage_priority_explicit !== undefined
      ? { usage_priority_explicit: summary.usage_priority_explicit }
      : {}),
    ...(summary.pinned_pool_id !== undefined ? { pinned_pool_id: summary.pinned_pool_id } : {}),
    ...(summary.missing_combo_hub !== undefined
      ? { missing_combo_hub: summary.missing_combo_hub }
      : {}),
  };
}

export function formatTrackLabel(track: ThreadRecord['track']): string {
  if (track.track === 'adaptive') {
    return `自适应轮转 · ${track.model ?? track.pool_chain[0] ?? '默认池'}`;
  }
  if (track.track === 'external_cli') {
    return `Track B · ${track.backend} (${track.model ?? track.pool_id})`;
  }
  return `Track A · NativeLoop (${track.model})`;
}

export function isTerminalTurnStatus(status: ThreadTurnMessage['status'] | undefined): boolean {
  return status !== undefined && TERMINAL_TURN_STATUSES.has(status);
}

/**
 * Idempotently updates or creates the assistant turn entry keyed by `(threadId, turnId)`.
 * Never allows a non-terminal update (`turn_started`) to revert an already terminal turn.
 */
export function reconcileTurnMessage(
  prev: Record<string, ThreadTurnMessage[]>,
  threadId: string,
  turnId: string,
  trackLabel: string | undefined,
  updater: (existing: ThreadTurnMessage) => ThreadTurnMessage,
  options?: { allowReopenTerminal?: boolean },
): Record<string, ThreadTurnMessage[]> {
  const list = prev[threadId] ?? [];
  const idx = list.findIndex((m) => m.turnId === turnId && m.role === 'assistant');
  if (idx >= 0) {
    const existing = list[idx]!;
    if (!options?.allowReopenTerminal && isTerminalTurnStatus(existing.status)) {
      return prev;
    }
    const nextList = [...list];
    nextList[idx] = updater(existing);
    return { ...prev, [threadId]: nextList };
  }
  const created = updater({
    id: `turn_${turnId}`,
    threadId,
    turnId,
    nodeId: turnId,
    role: 'assistant',
    text: '',
    reasoningText: '',
    workedSteps: [],
    trackLabel,
    streaming: true,
    status: 'streaming',
    createdAtMs: Date.now(),
  });
  return { ...prev, [threadId]: [...list, created] };
}

/**
 * Idempotently reconciles an immediate `sendTurn` IPC acknowledgement against
 * live runtime events that may have already arrived out of order.
 */
export function reconcileTurnAckMessages(
  prev: Record<string, ThreadTurnMessage[]>,
  params: {
    threadId: string;
    turnId: string;
    userNodeId: string;
    userText: string;
    focusLabel?: string;
    trackLabel: string;
    nowMs?: number;
  },
): Record<string, ThreadTurnMessage[]> {
  const now = params.nowMs ?? Date.now();
  const existing = prev[params.threadId] ?? [];
  const next = [...existing];

  const hasUserMsg = next.some(
    (m) =>
      m.role === 'user' &&
      (m.nodeId === params.userNodeId ||
        m.id === params.userNodeId ||
        (m.turnId !== undefined && m.turnId === params.turnId)),
  );
  if (!hasUserMsg) {
    next.push({
      id: params.userNodeId,
      threadId: params.threadId,
      turnId: params.turnId,
      nodeId: params.userNodeId,
      role: 'user',
      text: params.userText,
      workedSteps: [],
      focusLabel: params.focusLabel,
      trackLabel: params.trackLabel,
      createdAtMs: now,
    });
  }

  const hasAssistant = next.some(
    (m) => m.role === 'assistant' && m.turnId === params.turnId,
  );
  if (!hasAssistant) {
    next.push({
      id: `turn_${params.turnId}`,
      threadId: params.threadId,
      turnId: params.turnId,
      nodeId: params.turnId,
      role: 'assistant',
      text: '',
      reasoningText: '',
      workedSteps: [],
      trackLabel: params.trackLabel,
      streaming: true,
      status: 'streaming',
      createdAtMs: now + 1,
    });
  }

  return { ...prev, [params.threadId]: next };
}

/**
 * Merges incoming telemetry snapshots without allowing background threads to overwrite
 * the active thread's scoped session metrics.
 */
export function mergeScopedTelemetryOverview(
  current: TelemetryOverview | null,
  incoming: Partial<TelemetryOverview> | null | undefined,
  activeThreadId: string | null,
): TelemetryOverview | null {
  if (
    !incoming ||
    typeof incoming !== 'object' ||
    typeof incoming.total_cost_usd !== 'number' ||
    typeof incoming.total_output_tokens !== 'number' ||
    typeof incoming.total_reasoning_tokens !== 'number'
  ) {
    return current;
  }

  const incomingThreadId = incoming.session_thread_id ?? null;
  if (!activeThreadId || incomingThreadId === activeThreadId) {
    return incoming as TelemetryOverview;
  }

  // Different thread: preserve active thread's session breakdown while refreshing company totals.
  if (!current) return null;
  return {
    ...current,
    llm_call_count: incoming.llm_call_count ?? current.llm_call_count,
    media_job_count: incoming.media_job_count ?? current.media_job_count,
    total_input_tokens: incoming.total_input_tokens ?? current.total_input_tokens,
    total_cache_read_tokens: incoming.total_cache_read_tokens ?? current.total_cache_read_tokens,
    total_cache_write_tokens: incoming.total_cache_write_tokens ?? current.total_cache_write_tokens,
    total_output_tokens: incoming.total_output_tokens,
    total_reasoning_tokens: incoming.total_reasoning_tokens,
    total_llm_cost_usd: incoming.total_llm_cost_usd ?? current.total_llm_cost_usd,
    total_media_cost_usd: incoming.total_media_cost_usd ?? current.total_media_cost_usd,
    total_cost_usd: incoming.total_cost_usd,
    ambiguous_media_jobs: incoming.ambiguous_media_jobs ?? current.ambiguous_media_jobs,
    quota_cycles: Array.isArray(incoming.quota_cycles)
      ? incoming.quota_cycles
      : current.quota_cycles,
  };
}
