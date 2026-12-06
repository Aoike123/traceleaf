import type {
  AttentionItem,
  AttentionKind,
  ContextBreakdown,
  ExecutionTrack,
  LlmCallTelemetry,
  PoolEndpoint,
  QuotaCycleSnapshot,
  RoleRoute,
  StudioId,
} from '../contracts/os.ts';
import type {
  ApprovalCardFixture,
  HistoryFixture,
  HistoryModelRow,
  HistoryPeriodId,
  ModelSpeedFixture,
  OverviewFixture,
  SpaceId,
  TokenRowFixture,
} from './workspace-fixtures.ts';

declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
      transformCallback?: (callback?: (response: unknown) => void, once?: boolean) => number;
      unregisterCallback?: (id: number) => void;
    };
  }
}

export interface RuntimeBridgeInfo {
  kernelConnected: boolean;
  mode: 'tauri' | 'preview';
}

export type KernelEventName =
  | 'os://attention-updated'
  | 'os://telemetry-updated'
  | 'os://runtime-event';

export interface StudioManifest {
  id: string;
  label: string;
  icon: string;
  concurrency_mode: 'git_worktree' | 'resource_lease';
  cost_unit_label: string | null;
}

export interface WorkspaceSummary {
  id: string;
  studio_id: string;
  root_path: string;
  display_name: string;
  fingerprint: string | null;
  created_at_ms: number;
  last_opened_ms: number;
}

export interface ThreadSummary {
  id: string;
  workspace_id: string;
  studio_id: string;
  parent_thread_id: string | null;
  role_id: string;
  title: string;
  active_leaf_id: string | null;
  track: ExecutionTrack;
  ext_session_id: string | null;
  isolation_ref: string | null;
  status: string;
  archived: boolean;
  created_at_ms: number;
  updated_at_ms: number;
}

export type PoolEndpointView = PoolEndpoint;

export interface RoleRouteView extends RoleRoute {
  primary_track: ExecutionTrack | null;
  updated_at_ms: number;
}

export interface SetRoleRouteRequest {
  role_id: string;
  studio_id: StudioId | string;
  primary_pool_id: string;
  fallback_pool_ids?: string[];
  primary_track?: ExecutionTrack | null;
}

export interface TelemetryOverview {
  llm_call_count: number;
  media_job_count: number;
  total_input_tokens: number;
  total_cache_read_tokens: number;
  total_cache_write_tokens: number;
  total_output_tokens: number;
  total_reasoning_tokens: number;
  total_llm_cost_usd: number;
  total_media_cost_usd: number;
  total_cost_usd: number;
  ambiguous_media_jobs: number;
  quota_cycles: QuotaCycleSnapshot[];
  session_thread_id?: string | null;
  session_llm_call_count?: number;
  session_media_job_count?: number;
  session_input_tokens?: number;
  session_cache_read_tokens?: number;
  session_cache_write_tokens?: number;
  session_output_tokens?: number;
  session_reasoning_tokens?: number;
  session_llm_cost_usd?: number;
  session_media_cost_usd?: number;
  session_cost_usd?: number;
}

export interface CreateThreadSpec {
  workspace_id: string;
  studio_id: StudioId | string;
  role_id: string;
  title: string;
  track: ExecutionTrack;
  parent_thread_id?: string | null;
}

export interface ThreadHandle {
  thread_id: string;
  active_leaf_id: string | null;
  track: ExecutionTrack;
}

export interface TurnInput {
  text: string;
  image_paths?: string[];
  focus_json?: unknown | null;
}

export type DeltaChannel = 'text' | 'reasoning';
export type TurnFinishStatus = 'completed' | 'cancelled' | 'failed';

export type RuntimeEvent =
  | {
      type: 'turn_started';
      thread_id: string;
      turn_id: string;
      parent_node_id: string | null;
      track: ExecutionTrack;
    }
  | {
      type: 'context_snapshot';
      thread_id: string;
      turn_id: string;
      exact: boolean;
      breakdown: ContextBreakdown;
    }
  | {
      type: 'stream_delta';
      thread_id: string;
      turn_id: string;
      channel: DeltaChannel;
      text: string;
    }
  | {
      type: 'tool_call_started';
      thread_id: string;
      turn_id: string;
      call_id: string;
      tool: string;
      args_preview: string;
    }
  | {
      type: 'tool_call_finished';
      thread_id: string;
      turn_id: string;
      call_id: string;
      tool: string;
      ok: boolean;
      duration_ms: number;
      wrote_targets: string[];
    }
  | {
      type: 'approval_requested';
      attention_id: string;
      thread_id: string;
      tool: string;
      command_or_args: unknown;
    }
  | {
      type: 'ask_user_requested';
      attention_id: string;
      thread_id: string;
      questions: unknown;
    }
  | {
      type: 'pool_failover';
      thread_id: string;
      from_endpoint: string;
      to_endpoint: string;
      reason: string;
    }
  | {
      type: 'usage_recorded';
      call: LlmCallTelemetry;
    }
  | {
      type: 'turn_completed';
      thread_id: string;
      turn_id: string;
      node_id: string;
      status: TurnFinishStatus;
    };

export interface SendTurnResult {
  thread_id: string;
  turn_id: string;
  user_node_id: string;
  turn_seq: number;
  event: RuntimeEvent;
}

export interface TauriOverviewFixture extends OverviewFixture {
  contextBreakdown: ContextBreakdown;
}

export interface TauriHistoryPeriodStats {
  tokens: number;
  conversations: number;
  inputTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  cacheReadTokens: number;
  calls: number;
  costUsd: number;
  weeklyQuotaPct: number;
  poolQuota: Array<{ label: string; pct: number }>;
  activeDays: number;
}

export interface TauriHistoryFixture extends Omit<HistoryFixture, 'periods'> {
  periods: Record<HistoryPeriodId, TauriHistoryPeriodStats>;
}

export interface BootstrapState {
  app_version: string;
  db_path: string;
  studios: StudioManifest[];
  workspaces: WorkspaceSummary[];
  threads: ThreadSummary[];
  attention_pending_count: number;
  pool_endpoints: PoolEndpointView[];
  role_routes: RoleRouteView[];
  telemetry: TelemetryOverview;
}

export interface CeoApprovalCard extends ApprovalCardFixture {
  kind?: AttentionKind;
  primaryDecision?: string;
  secondaryDecision?: string;
  primaryResolution?: Record<string, unknown>;
  secondaryResolution?: Record<string, unknown>;
  spaceLabel?: string;
}

export interface TauriCostMetrics {
  liveCostUsd: number;
  llmCostUsd: number;
  mediaCostUsd: number;
  callCount: number;
  mediaJobCount: number;
  inputTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  sessionTokens: number;
  sessionCostUsd: number;
  ambiguousMediaJobs: number;
}

const EMPTY_TELEMETRY_OVERVIEW: TelemetryOverview = {
  llm_call_count: 0,
  media_job_count: 0,
  total_input_tokens: 0,
  total_cache_read_tokens: 0,
  total_cache_write_tokens: 0,
  total_output_tokens: 0,
  total_reasoning_tokens: 0,
  total_llm_cost_usd: 0,
  total_media_cost_usd: 0,
  total_cost_usd: 0,
  ambiguous_media_jobs: 0,
  quota_cycles: [],
};

const EMPTY_BOOTSTRAP_STATE: BootstrapState = {
  app_version: '0.1.0',
  db_path: 'preview',
  studios: [],
  workspaces: [],
  threads: [],
  attention_pending_count: 0,
  pool_endpoints: [],
  role_routes: [],
  telemetry: EMPTY_TELEMETRY_OVERVIEW,
};

export function detectBridgeMode(): RuntimeBridgeInfo {
  const hasTauri =
    typeof window !== 'undefined' &&
    typeof window.__TAURI_INTERNALS__?.invoke === 'function';
  return {
    kernelConnected: hasTauri,
    mode: hasTauri ? 'tauri' : 'preview',
  };
}

export async function invokeKernel<T>(
  command: string,
  args: Record<string, unknown>,
  previewFallback: () => T | Promise<T>,
): Promise<T> {
  const tauriInvoke =
    typeof window !== 'undefined' ? window.__TAURI_INTERNALS__?.invoke : undefined;
  if (typeof tauriInvoke === 'function') {
    return tauriInvoke<T>(command, args);
  }
  return previewFallback();
}

export function fetchBootstrapState(
  previewFallback: () => BootstrapState | Promise<BootstrapState> = () => EMPTY_BOOTSTRAP_STATE,
): Promise<BootstrapState> {
  return invokeKernel<BootstrapState>('get_bootstrap_state', {}, previewFallback);
}

export function listAttentionQueue(
  includeResolved = false,
  previewFallback: () => AttentionItem[] | Promise<AttentionItem[]> = () => [],
): Promise<AttentionItem[]> {
  return invokeKernel<AttentionItem[]>(
    'list_attention_queue',
    { includeResolved },
    previewFallback,
  );
}

export function resolveAttentionItem(
  id: string,
  resolution: Record<string, unknown>,
  previewFallback?: () => AttentionItem | Promise<AttentionItem>,
): Promise<AttentionItem> {
  const fallback =
    previewFallback ??
    (() => ({
      id,
      studio_id: 'video' as const,
      workspace_id: 'preview',
      thread_id: 'preview',
      kind: 'approval' as const,
      priority: 0,
      summary: '',
      payload_json: { resolution },
      status: 'resolved' as const,
      created_at_ms: Date.now(),
      resolution,
    }));
  return invokeKernel<AttentionItem>('resolve_attention_item', { id, resolution }, fallback);
}

export function getTelemetryOverview(
  threadIdOrFallback?: string | null | (() => TelemetryOverview | Promise<TelemetryOverview>),
  previewFallback: () => TelemetryOverview | Promise<TelemetryOverview> = () =>
    EMPTY_TELEMETRY_OVERVIEW,
): Promise<TelemetryOverview> {
  const threadId = typeof threadIdOrFallback === 'string' && threadIdOrFallback.trim().length > 0
    ? threadIdOrFallback
    : null;
  const fallback = typeof threadIdOrFallback === 'function' ? threadIdOrFallback : previewFallback;
  const args: Record<string, unknown> = threadId ? { threadId } : {};
  return invokeKernel<TelemetryOverview>('get_telemetry_overview', args, fallback);
}

export function createThread(
  spec: CreateThreadSpec,
  previewFallback?: () => ThreadHandle | Promise<ThreadHandle>,
): Promise<ThreadHandle> {
  const normalized: CreateThreadSpec = {
    workspace_id: spec.workspace_id,
    studio_id: spec.studio_id,
    role_id: spec.role_id,
    title: spec.title,
    track: spec.track,
    parent_thread_id: spec.parent_thread_id ?? null,
  };
  const fallback =
    previewFallback ??
    (() => ({
      thread_id: `thr_preview_${Date.now()}`,
      active_leaf_id: null,
      track: normalized.track,
    }));
  return invokeKernel<ThreadHandle>('create_thread', { spec: normalized }, fallback);
}

export function sendTurn(
  threadId: string,
  input: TurnInput,
  previewFallback?: () => SendTurnResult | Promise<SendTurnResult>,
): Promise<SendTurnResult> {
  const normalizedInput = {
    text: input.text,
    image_paths: input.image_paths ?? [],
    focus_json: input.focus_json ?? null,
  };
  const fallback =
    previewFallback ??
    (() => {
      const turnId = `turn_preview_${Date.now()}`;
      return {
        thread_id: threadId,
        turn_id: turnId,
        user_node_id: `node_preview_${Date.now()}`,
        turn_seq: 1,
        event: {
          type: 'turn_started' as const,
          thread_id: threadId,
          turn_id: turnId,
          parent_node_id: null,
          track: {
            track: 'native' as const,
            pool_id: 'pool_api_sticky',
            model: 'gpt-5.4',
            reasoning_effort: null,
          },
        },
      };
    });
  return invokeKernel<SendTurnResult>(
    'send_turn',
    { threadId, input: normalizedInput },
    fallback,
  );
}

export function listPoolEndpoints(
  previewFallback: () => PoolEndpointView[] | Promise<PoolEndpointView[]> = () => [],
): Promise<PoolEndpointView[]> {
  return invokeKernel<PoolEndpointView[]>('list_pool_endpoints', {}, previewFallback);
}

export function listRoleRoutes(
  previewFallback: () => RoleRouteView[] | Promise<RoleRouteView[]> = () => [],
): Promise<RoleRouteView[]> {
  return invokeKernel<RoleRouteView[]>('list_role_routes', {}, previewFallback);
}

export function setRoleRoute(
  route: SetRoleRouteRequest,
  previewFallback?: () => RoleRouteView | Promise<RoleRouteView>,
): Promise<RoleRouteView> {
  const normalized: SetRoleRouteRequest = {
    role_id: route.role_id,
    studio_id: route.studio_id,
    primary_pool_id: route.primary_pool_id,
    fallback_pool_ids: route.fallback_pool_ids ?? [],
    ...(route.primary_track !== undefined ? { primary_track: route.primary_track } : {}),
  };
  const fallback =
    previewFallback ??
    (() => ({
      role_id: normalized.role_id,
      studio_id: normalized.studio_id === 'code' ? 'code' : 'video',
      primary_pool_id: normalized.primary_pool_id,
      fallback_pool_ids: normalized.fallback_pool_ids ?? [],
      primary_track: normalized.primary_track ?? null,
      updated_at_ms: Date.now(),
    }));
  return invokeKernel<RoleRouteView>('set_role_route', { route: normalized }, fallback);
}

export function subscribeKernelEvent<T = unknown>(
  event: KernelEventName | string,
  handler: (payload: T) => void,
): () => void {
  if (typeof window === 'undefined') {
    return () => {};
  }
  const internals = window.__TAURI_INTERNALS__;
  if (
    typeof internals?.invoke !== 'function' ||
    typeof internals?.transformCallback !== 'function'
  ) {
    return () => {};
  }

  let disposed = false;
  let eventId: number | null = null;
  const handlerId = internals.transformCallback((raw: unknown) => {
    if (disposed) return;
    const payload =
      raw && typeof raw === 'object' && 'payload' in raw
        ? (raw as { payload: T }).payload
        : (raw as T);
    handler(payload);
  }, false);

  void internals
    .invoke<number>('plugin:event|listen', {
      event,
      target: { kind: 'Any' },
      handler: handlerId,
    })
    .then((id) => {
      if (disposed) {
        void internals.invoke?.('plugin:event|unlisten', { event, eventId: id }).catch(() => {});
        internals.unregisterCallback?.(handlerId);
      } else {
        eventId = id;
      }
    })
    .catch(() => {
      internals.unregisterCallback?.(handlerId);
    });

  return () => {
    if (disposed) return;
    disposed = true;
    if (eventId !== null) {
      void internals.invoke?.('plugin:event|unlisten', { event, eventId }).catch(() => {});
    }
    internals.unregisterCallback?.(handlerId);
  };
}

function formatWaitedAge(createdAtMs: number, nowMs: number): string {
  const diffSec = Math.max(0, Math.floor((nowMs - createdAtMs) / 1000));
  if (diffSec < 60) return `已等待 ${diffSec}s`;
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `已等待 ${diffMin}m`;
  const diffHr = Math.floor(diffMin / 60);
  return `已等待 ${diffHr}h`;
}

function studioDisplayMeta(studioId: string): {
  department: string;
  space: SpaceId;
  spaceLabel: string;
} {
  if (studioId === 'code') {
    return { department: '代码开发', space: 'code', spaceLabel: '前往代码工作台' };
  }
  return { department: '视频生产', space: 'video', spaceLabel: '前往视频画布' };
}

function readPayloadString(payload: Record<string, unknown>, keys: string[]): string | null {
  for (const key of keys) {
    const val = payload[key];
    if (typeof val === 'string' && val.trim().length > 0) {
      return val.trim();
    }
  }
  return null;
}

function formatPayloadCommand(item: AttentionItem): string {
  const payload =
    item.payload_json && typeof item.payload_json === 'object' ? item.payload_json : {};
  const parts: string[] = [`studio: ${item.studio_id}`, `thread: ${item.thread_id}`];
  const interestingKeys = [
    'driver_id',
    'pool_id',
    'endpoint_id',
    'job_id',
    'job',
    'node_id',
    'worktree',
    'from_phase',
    'to_phase',
  ];
  for (const key of interestingKeys) {
    const val = payload[key];
    if (typeof val === 'string' && val.trim().length > 0) {
      parts.push(`${key}: ${val.trim()}`);
    }
  }
  if (item.kind === 'ambiguous_alert') {
    parts.push('state: ambiguous (fail-closed)');
  }
  return parts.join('  ·  ');
}

export function mapAttentionToApprovalCards(
  items: AttentionItem[],
  nowMs: number = Date.now(),
): CeoApprovalCard[] {
  return items
    .filter((item) => item.status === 'pending')
    .map((item) => {
      const payload =
        item.payload_json && typeof item.payload_json === 'object' ? item.payload_json : {};
      const { department, space, spaceLabel } = studioDisplayMeta(item.studio_id);
      const waitedLabel = `${formatWaitedAge(item.created_at_ms, nowMs)} · ${department}`;
      const command = formatPayloadCommand(item);

      if (item.kind === 'ambiguous_alert') {
        const detail =
          readPayloadString(payload, ['action', 'detail', 'reason']) ??
          '已触发 fail-closed 熔断：严禁自动执行或切换算力池，请先在供应商控制台人工核对账单与任务状态后再确认处置。';
        return {
          id: item.id,
          kind: item.kind,
          title: item.summary,
          waitedLabel,
          department,
          reason: detail,
          command,
          primaryLabel: '确认已人工核对（已完成）',
          primaryDecision: '已人工核对供应商状态并确认完成',
          primaryResolution: {
            approved: true,
            verified: true,
            outcome: 'human_verified_completed',
          },
          primarySpace: space,
          spaceLabel,
          secondaryLabel: '确认已人工核对（未生效作废）',
          secondaryDecision: '已人工核对未生效并确认作废',
          secondaryResolution: {
            approved: false,
            verified: true,
            outcome: 'human_verified_void',
          },
        };
      }

      if (item.kind === 'phase_gate') {
        const fromPhase = readPayloadString(payload, ['from_phase']);
        const toPhase = readPayloadString(payload, ['to_phase']);
        const reason =
          readPayloadString(payload, ['reason', 'detail']) ??
          (fromPhase && toPhase
            ? `阶段门禁待 CEO 确认放行：${fromPhase} → ${toPhase}`
            : item.summary);
        return {
          id: item.id,
          kind: item.kind,
          title: item.summary,
          waitedLabel,
          department,
          reason,
          command,
          primaryLabel: '批准推进阶段',
          primaryDecision: '已批准阶段门禁放行',
          primaryResolution: { approved: true, decision: 'approve_phase_gate' },
          primarySpace: space,
          spaceLabel,
          secondaryLabel: '退回修改',
          secondaryDecision: '已退回当前阶段继续修订',
          secondaryResolution: { approved: false, decision: 'reject_phase_gate' },
        };
      }

      if (item.kind === 'merge_conflict') {
        const worktree = readPayloadString(payload, ['worktree']);
        const reason =
          readPayloadString(payload, ['reason', 'detail']) ??
          (worktree
            ? `Worktree ${worktree} 存在合流冲突或人工审阅请求，需确认后继续。`
            : item.summary);
        return {
          id: item.id,
          kind: item.kind,
          title: item.summary,
          waitedLabel,
          department,
          reason,
          command,
          primaryLabel: '确认已审阅并放行',
          primaryDecision: '已审阅代码并批准合流',
          primaryResolution: { approved: true, decision: 'approve_merge' },
          primarySpace: space,
          spaceLabel,
          secondaryLabel: '暂缓合流',
          secondaryDecision: '已标记暂缓合流待修改',
          secondaryResolution: { approved: false, decision: 'defer_merge' },
        };
      }

      const reason =
        readPayloadString(payload, ['reason', 'action', 'detail']) ?? item.summary;
      return {
        id: item.id,
        kind: item.kind,
        title: item.summary,
        waitedLabel,
        department,
        reason,
        command,
        primaryLabel: '批准放行',
        primaryDecision: '已核对并批准放行',
        primaryResolution: { approved: true, decision: 'approved' },
        primarySpace: space,
        spaceLabel,
        secondaryLabel: '暂缓处理',
        secondaryDecision: '已驳回并暂缓执行',
        secondaryResolution: { approved: false, decision: 'rejected' },
      };
    });
}

export function deriveTauriCostMetrics(telemetry: TelemetryOverview): TauriCostMetrics {
  const inputTokens = Math.max(0, telemetry.total_input_tokens);
  const outputTokens = Math.max(0, telemetry.total_output_tokens);
  const reasoningTokens = Math.max(0, telemetry.total_reasoning_tokens);
  const cacheReadTokens = Math.max(0, telemetry.total_cache_read_tokens);
  const cacheWriteTokens = Math.max(0, telemetry.total_cache_write_tokens);
  const llmCostUsd = Math.max(0, telemetry.total_llm_cost_usd);
  const mediaCostUsd = Math.max(0, telemetry.total_media_cost_usd);
  const totalCostUsd = Math.max(0, telemetry.total_cost_usd);
  const sessionTokens = inputTokens + outputTokens + reasoningTokens + cacheWriteTokens;

  return {
    liveCostUsd: totalCostUsd,
    llmCostUsd,
    mediaCostUsd,
    callCount: Math.max(0, telemetry.llm_call_count),
    mediaJobCount: Math.max(0, telemetry.media_job_count),
    inputTokens,
    outputTokens,
    reasoningTokens,
    cacheReadTokens,
    cacheWriteTokens,
    sessionTokens,
    sessionCostUsd: totalCostUsd,
    ambiguousMediaJobs: Math.max(0, telemetry.ambiguous_media_jobs),
  };
}

const EMPTY_CONTEXT_BREAKDOWN: ContextBreakdown = {
  context_window: 0,
  total_tokens: 0,
  system_prompt: 0,
  studio_guide: 0,
  studio_state: 0,
  tools_schema: 0,
  skills_sop: 0,
  subagents: 0,
  chat_history: 0,
  tool_results: 0,
};

function dedupeCalls(calls: LlmCallTelemetry[]): LlmCallTelemetry[] {
  const seen = new Set<string>();
  const out: LlmCallTelemetry[] = [];
  for (const call of calls) {
    if (seen.has(call.dedupe_key)) continue;
    seen.add(call.dedupe_key);
    out.push(call);
  }
  return out;
}

function buildTokenRowsFromBreakdown(breakdown: ContextBreakdown): TokenRowFixture[] {
  const windowTokens = Math.max(0, breakdown.context_window);
  if (windowTokens === 0) return [];
  const used = Math.max(0, breakdown.total_tokens);
  const free = Math.max(0, windowTokens - used);
  const pct = (n: number) => Number(((Math.max(0, n) / windowTokens) * 100).toFixed(1));
  return [
    {
      id: 'user',
      label: '用户消息',
      tokens: Math.max(0, breakdown.chat_history),
      share: pct(breakdown.chat_history),
      color: 'var(--c-user)',
      shape: 'dot',
      group: 0,
    },
    {
      id: 'agent',
      label: '智能体回复',
      tokens: Math.max(0, breakdown.subagents),
      share: pct(breakdown.subagents),
      color: 'var(--c-agent)',
      shape: 'dot',
      group: 0,
    },
    {
      id: 'tool',
      label: '工具调用',
      tokens: Math.max(0, breakdown.tool_results),
      share: pct(breakdown.tool_results),
      color: 'var(--c-tool)',
      shape: 'dot',
      group: 0,
    },
    {
      id: 'system',
      label: '系统提示词',
      tokens: Math.max(0, breakdown.system_prompt + breakdown.studio_guide + breakdown.studio_state),
      share: pct(breakdown.system_prompt + breakdown.studio_guide + breakdown.studio_state),
      color: 'var(--c-system)',
      shape: 'square',
      group: 1,
    },
    {
      id: 'systool',
      label: '系统工具',
      tokens: Math.max(0, breakdown.tools_schema),
      share: pct(breakdown.tools_schema),
      color: 'var(--c-system)',
      shape: 'square',
      group: 1,
    },
    {
      id: 'custom',
      label: '规则与技能',
      tokens: Math.max(0, breakdown.skills_sop),
      share: pct(breakdown.skills_sop),
      color: 'var(--c-custom)',
      shape: 'square',
      group: 1,
    },
    {
      id: 'free',
      label: '剩余空间',
      tokens: free,
      share: pct(free),
      color: 'transparent',
      shape: 'ring',
      group: 2,
    },
  ];
}

export function buildTauriOverviewFixture(
  telemetry: TelemetryOverview | null | undefined,
  options?: {
    activeThread?: ThreadSummary | null;
    threadCalls?: LlmCallTelemetry[];
    contextBreakdown?: ContextBreakdown | null;
  },
): TauriOverviewFixture {
  const uniqueCalls = dedupeCalls(options?.threadCalls ?? []);
  const hasSessionFields =
    telemetry != null &&
    (telemetry.session_llm_call_count !== undefined ||
      telemetry.session_input_tokens !== undefined ||
      telemetry.session_output_tokens !== undefined ||
      telemetry.session_reasoning_tokens !== undefined ||
      telemetry.session_cache_read_tokens !== undefined ||
      telemetry.session_cache_write_tokens !== undefined ||
      telemetry.session_cost_usd !== undefined ||
      telemetry.session_llm_cost_usd !== undefined ||
      telemetry.session_media_cost_usd !== undefined);

  let callCount = 0;
  let inputTokens = 0;
  let outputTokens = 0;
  let reasoningTokens = 0;
  let cacheReadTokens = 0;
  let cacheWriteTokens = 0;
  let sessionCostUsd = 0;

  if (hasSessionFields && telemetry) {
    callCount = Math.max(0, telemetry.session_llm_call_count ?? 0);
    inputTokens = Math.max(0, telemetry.session_input_tokens ?? 0);
    outputTokens = Math.max(0, telemetry.session_output_tokens ?? 0);
    reasoningTokens = Math.max(0, telemetry.session_reasoning_tokens ?? 0);
    cacheReadTokens = Math.max(0, telemetry.session_cache_read_tokens ?? 0);
    cacheWriteTokens = Math.max(0, telemetry.session_cache_write_tokens ?? 0);
    sessionCostUsd = Math.max(
      0,
      telemetry.session_cost_usd ??
        (telemetry.session_llm_cost_usd ?? 0) + (telemetry.session_media_cost_usd ?? 0),
    );
  } else if (uniqueCalls.length > 0) {
    callCount = uniqueCalls.length;
    for (const c of uniqueCalls) {
      inputTokens += Math.max(0, c.input_tokens);
      outputTokens += Math.max(0, c.output_tokens);
      reasoningTokens += Math.max(0, c.reasoning_tokens);
      cacheReadTokens += Math.max(0, c.cache_read_tokens);
      cacheWriteTokens += Math.max(0, c.cache_write_tokens);
      sessionCostUsd += Math.max(0, c.cost_usd ?? 0);
    }
  }

  const sessionTokens = inputTokens + outputTokens + reasoningTokens + cacheWriteTokens;

  const tpsSamples = uniqueCalls
    .map((c) => c.stream_tok_per_sec)
    .filter((v): v is number => typeof v === 'number' && Number.isFinite(v) && v >= 0);
  const ttftSamples = uniqueCalls
    .map((c) => c.ttft_ms)
    .filter((v): v is number => typeof v === 'number' && Number.isFinite(v) && v >= 0);

  const streamTokPerSec = tpsSamples.length > 0 ? tpsSamples[tpsSamples.length - 1]! : 0;
  const avgTokPerSec =
    tpsSamples.length > 0 ? tpsSamples.reduce((a, b) => a + b, 0) / tpsSamples.length : 0;
  const sortedTps = [...tpsSamples].sort((a, b) => a - b);
  const medianTokPerSec =
    sortedTps.length > 0 ? Math.round(sortedTps[Math.floor(sortedTps.length / 2)]!) : 0;
  const endToEndTokPerSec = avgTokPerSec;
  const ttftSec =
    ttftSamples.length > 0
      ? ttftSamples.reduce((a, b) => a + b, 0) / ttftSamples.length / 1000
      : 0;
  const cacheHitPct =
    inputTokens + cacheReadTokens > 0
      ? Math.round((cacheReadTokens / (inputTokens + cacheReadTokens)) * 100)
      : 0;

  const maxTps = tpsSamples.length > 0 ? Math.max(...tpsSamples, 1) : 1;
  const trend = tpsSamples
    .slice(-8)
    .map((v) => Math.max(4, Math.min(30, Math.round((v / maxTps) * 28))));

  const byModel = new Map<
    string,
    {
      calls: number;
      tpsSum: number;
      tpsCount: number;
      ttftSumMs: number;
      ttftCount: number;
      outputTokens: number;
      reasoningTokens: number;
    }
  >();
  for (const c of uniqueCalls) {
    if (typeof c.stream_tok_per_sec !== 'number' && typeof c.ttft_ms !== 'number') {
      continue;
    }
    const entry = byModel.get(c.model) ?? {
      calls: 0,
      tpsSum: 0,
      tpsCount: 0,
      ttftSumMs: 0,
      ttftCount: 0,
      outputTokens: 0,
      reasoningTokens: 0,
    };
    entry.calls += 1;
    entry.outputTokens += Math.max(0, c.output_tokens);
    entry.reasoningTokens += Math.max(0, c.reasoning_tokens);
    if (typeof c.stream_tok_per_sec === 'number' && Number.isFinite(c.stream_tok_per_sec)) {
      entry.tpsSum += c.stream_tok_per_sec;
      entry.tpsCount += 1;
    }
    if (typeof c.ttft_ms === 'number' && Number.isFinite(c.ttft_ms)) {
      entry.ttftSumMs += c.ttft_ms;
      entry.ttftCount += 1;
    }
    byModel.set(c.model, entry);
  }

  const modelSpeeds: ModelSpeedFixture[] = Array.from(byModel.entries()).map(([model, agg]) => ({
    id: `ms_${model}`,
    model,
    tokPerSec: agg.tpsCount > 0 ? agg.tpsSum / agg.tpsCount : 0,
    ttftSec: agg.ttftCount > 0 ? agg.ttftSumMs / agg.ttftCount / 1000 : 0,
    calls: agg.calls,
    outputTokens: agg.outputTokens,
    reasoningTokens: agg.reasoningTokens > 0 ? agg.reasoningTokens : null,
  }));

  const contextBreakdown = options?.contextBreakdown ?? EMPTY_CONTEXT_BREAKDOWN;
  const contextWindow = Math.max(0, contextBreakdown.context_window);
  const usedTokens = Math.max(0, contextBreakdown.total_tokens);
  const budgetUsedPct =
    contextWindow > 0 ? Number(((usedTokens / contextWindow) * 100).toFixed(1)) : 0;

  const activeTrack = options?.activeThread?.track;
  const trackModelLabel =
    activeTrack?.track === 'native'
      ? activeTrack.model
      : activeTrack?.track === 'external_cli'
        ? activeTrack.model ?? activeTrack.backend
        : null;
  const latestCallModel =
    uniqueCalls.length > 0 ? uniqueCalls[uniqueCalls.length - 1]!.model : null;

  return {
    modelLabel: trackModelLabel ?? latestCallModel ?? '暂无活动会话',
    contextWindow,
    usedTokens,
    requestBudget: contextWindow,
    budgetUsedPct,
    callCount,
    streamTokPerSec,
    avgTokPerSec,
    medianTokPerSec,
    endToEndTokPerSec,
    ttftSec,
    cacheHitPct,
    trend,
    sessionTokens,
    sessionCostUsd,
    weeklyQuotaPct: 0,
    inputTokens,
    outputTokens,
    reasoningTokens,
    cacheReadTokens,
    tokenRows: buildTokenRowsFromBreakdown(contextBreakdown),
    modelSpeeds,
    contextBreakdown,
  };
}

export function buildTauriHistoryFixture(
  telemetry: TelemetryOverview | null | undefined,
  options?: {
    threads?: ThreadSummary[] | null;
    calls?: LlmCallTelemetry[];
  },
): TauriHistoryFixture {
  const t = telemetry ?? EMPTY_TELEMETRY_OVERVIEW;
  const inputTokens = Math.max(0, t.total_input_tokens);
  const outputTokens = Math.max(0, t.total_output_tokens);
  const reasoningTokens = Math.max(0, t.total_reasoning_tokens);
  const cacheReadTokens = Math.max(0, t.total_cache_read_tokens);
  const cacheWriteTokens = Math.max(0, t.total_cache_write_tokens);
  const tokens = inputTokens + outputTokens + reasoningTokens + cacheWriteTokens;
  const calls = Math.max(0, t.llm_call_count);
  const costUsd = Math.max(0, t.total_cost_usd);

  const activeThreads = (options?.threads ?? []).filter((th) => !th.archived);
  const conversations = activeThreads.length;

  const weeklyCycles = t.quota_cycles.filter((c) => c.window_kind === 'weekly');
  const poolQuota = weeklyCycles.map((c) => ({
    label: c.pool_id,
    pct: Math.round(Math.max(0, c.peak_used_fraction) * 100),
  }));
  const weeklyQuotaPct = poolQuota.length > 0 ? Math.max(...poolQuota.map((p) => p.pct)) : 0;
  const activeDays = calls > 0 || costUsd > 0 || conversations > 0 ? 1 : 0;

  const periodStats: TauriHistoryPeriodStats = {
    tokens,
    conversations,
    inputTokens,
    outputTokens,
    reasoningTokens,
    cacheReadTokens,
    calls,
    costUsd,
    weeklyQuotaPct,
    poolQuota,
    activeDays,
  };

  const uniqueCalls = dedupeCalls(options?.calls ?? []);
  const modelMap = new Map<
    string,
    { input: number; cache: number; outputAndReasoning: number; costUsd: number }
  >();
  for (const c of uniqueCalls) {
    const agg = modelMap.get(c.model) ?? {
      input: 0,
      cache: 0,
      outputAndReasoning: 0,
      costUsd: 0,
    };
    agg.input += Math.max(0, c.input_tokens);
    agg.cache += Math.max(0, c.cache_read_tokens);
    agg.outputAndReasoning += Math.max(0, c.output_tokens) + Math.max(0, c.reasoning_tokens);
    agg.costUsd += Math.max(0, c.cost_usd ?? 0);
    modelMap.set(c.model, agg);
  }
  const models: HistoryModelRow[] = Array.from(modelMap.entries()).map(([model, agg]) => {
    const denom = agg.input + agg.cache + agg.outputAndReasoning;
    const inputPct = denom > 0 ? Math.round((agg.input / denom) * 100) : 0;
    const cachePct = denom > 0 ? Math.round((agg.cache / denom) * 100) : 0;
    const outputPct = denom > 0 ? Math.max(0, 100 - inputPct - cachePct) : 0;
    return {
      id: `hm_${model}`,
      model,
      tokens: agg.input + agg.outputAndReasoning,
      weeklyQuotaPct: 0,
      costUsd: agg.costUsd,
      inputPct,
      cachePct,
      outputPct,
    };
  });

  const callsByThread = new Map<string, { tokens: number; costUsd: number }>();
  for (const c of uniqueCalls) {
    const agg = callsByThread.get(c.thread_id) ?? { tokens: 0, costUsd: 0 };
    agg.tokens +=
      Math.max(0, c.input_tokens) +
      Math.max(0, c.output_tokens) +
      Math.max(0, c.reasoning_tokens) +
      Math.max(0, c.cache_write_tokens);
    agg.costUsd += Math.max(0, c.cost_usd ?? 0);
    callsByThread.set(c.thread_id, agg);
  }

  const sessionList = activeThreads.map((th) => {
    const agg = callsByThread.get(th.id);
    return {
      id: th.id,
      title: th.title,
      meta: `${th.studio_id} · ${th.role_id} · ${th.status}`,
      tokens: agg?.tokens ?? 0,
      costUsd: agg?.costUsd ?? 0,
    };
  });

  return {
    periods: {
      today: { ...periodStats },
      '7d': { ...periodStats },
      '30d': { ...periodStats },
      all: { ...periodStats },
    },
    heat: {
      weekdays: ['日', '一', '二', '三', '四', '五', '六'],
      weeks: ['近5周', '近4周', '近3周', '近2周', '本周'],
      levels: Array.from({ length: 5 }, () => Array.from({ length: 7 }, () => 0)),
    },
    models,
    sessionList,
  };
}
