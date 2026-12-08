/**
 * Tauri IPC contract types, runtime event payloads, and telemetry view models
 * shared across the Meridian bridge layer.
 */
import type {
  ApprovalCardFixture,
  AttentionKind,
  CliDriverPreset,
  CliProtocolDescriptor,
  ComboHubRecord,
  ContextBreakdown,
  DepartmentRecord,
  DriverDescriptor,
  EmployeeRecord,
  EndpointKind,
  ExecutionTrack,
  HistoryFixture,
  HistoryPeriodId,
  LlmCallTelemetry,
  LlmProtocolDescriptor,
  MediaJobTelemetry,
  MethodComboBinding,
  OverviewFixture,
  PoolEndpoint,
  QuotaCycleSnapshot,
  RoleRoute,
  StudioDescriptor,
  StudioId,
  StudioManifest,
  UsagePriority,
} from '../../contracts/os.ts';

export type {
  CliDriverPreset,
  CliProtocolDescriptor,
  ComboHubRecord,
  DepartmentRecord,
  DriverDescriptor,
  DriverField,
  EmployeeRecord,
  EmployeeViewKind,
  ExecutionBaseline,
  LlmProtocolDescriptor,
  MediaJobTelemetry,
  MethodComboBinding,
  ModelCombinationHub,
  ParamPriority,
  ProbeEndpointResult,
  ResolvedConfigContext,
  RoleCombinationSlot,
  StudioCapabilities,
  StudioDescriptor,
  StudioManifest,
  UpsertComboHubRequest,
  UpsertDepartmentRequest,
  UpsertEmployeeRequest,
  UsagePriority,
} from '../../contracts/os.ts';

declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
      convertFileSrc?: (filePath: string, protocol?: string) => string;
      transformCallback?: (callback?: (response: unknown) => void, once?: boolean) => number;
      unregisterCallback?: (id: number) => void;
    };
  }
}

export type BridgeStatus = 'connecting' | 'connected' | 'preview' | 'error';

export interface RuntimeBridgeInfo {
  kernelConnected: boolean;
  mode: 'tauri' | 'preview';
}

export type KernelEventName =
  | 'os://attention-updated'
  | 'os://telemetry-updated'
  | 'os://runtime-event'
  | 'os://runtime-lagged';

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
  combo_hub_id?: string | null;
  employee_id?: string | null;
  usage_priority?: UsagePriority;
  usage_priority_explicit?: boolean;
  pinned_pool_id?: string | null;
  missing_combo_hub?: string | null;
}

export type PoolEndpointView = PoolEndpoint;

export interface UpsertPoolEndpointRequest {
  id: string;
  pool_id: string;
  endpoint_kind: EndpointKind;
  credential_ref: string;
  models: string[];
  weight?: number;
  max_concurrency?: number;
  enabled?: boolean;
  secret?: string;
}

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

export interface ThreadNodeView {
  id: string;
  thread_id: string;
  parent_node_id: string | null;
  turn_seq: number;
  kind: string;
  payload_json: string;
  created_at_ms: number;
}

export interface ThreadHistoryView {
  thread: ThreadSummary;
  nodes: ThreadNodeView[];
  branch_leaves: string[];
}

export interface SteerMessage {
  source: string;
  text: string;
}

export interface CreateThreadSpec {
  workspace_id: string;
  studio_id: StudioId | string;
  role_id: string;
  title: string;
  track: ExecutionTrack;
  parent_thread_id?: string | null;
  employee_id?: string | null;
  combo_hub_id?: string | null;
  usage_priority?: UsagePriority | null;
  usage_priority_explicit?: boolean | null;
  pinned_pool_id?: string | null;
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
export type TurnFinishStatus = 'completed' | 'cancelled' | 'failed' | 'interrupted';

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

export type TauriHistoryPeriodStats = HistoryFixture['periods'][HistoryPeriodId];
export type TauriHistoryFixture = HistoryFixture;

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
  departments?: DepartmentRecord[];
  employees?: EmployeeRecord[];
  combo_hubs?: ComboHubRecord[];
  method_combo_bindings?: MethodComboBinding[];
  recent_media_jobs?: MediaJobTelemetry[];
  studio_descriptors?: StudioDescriptor[];
  media_driver_descriptors?: DriverDescriptor[];
  cli_presets?: CliDriverPreset[];
  llm_protocol_descriptors?: LlmProtocolDescriptor[];
  cli_protocol_descriptors?: CliProtocolDescriptor[];
}

export interface CeoApprovalCard extends ApprovalCardFixture {
  kind?: AttentionKind;
  studioId?: string;
  workspaceId?: string;
  threadId?: string | null;
  methodId?: string | null;
  methodVersion?: number | null;
  mediaJobId?: string | null;
  unverifiedSource?: boolean;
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

export const EMPTY_TELEMETRY_OVERVIEW: TelemetryOverview = {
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

export const EMPTY_BOOTSTRAP_STATE: BootstrapState = {
  app_version: '0.1.0',
  db_path: 'preview',
  studios: [],
  workspaces: [],
  threads: [],
  attention_pending_count: 0,
  pool_endpoints: [],
  role_routes: [],
  telemetry: EMPTY_TELEMETRY_OVERVIEW,
  departments: [],
  employees: [],
  combo_hubs: [],
  method_combo_bindings: [],
  recent_media_jobs: [],
  studio_descriptors: [],
  media_driver_descriptors: [],
  cli_presets: [],
  llm_protocol_descriptors: [],
  cli_protocol_descriptors: [],
};
