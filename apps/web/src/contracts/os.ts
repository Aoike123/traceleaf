export type StudioId = 'video' | 'code';

export type NavSection = StudioId | 'pools' | 'cfo' | 'sop';

export type LlmProtocol =
  | 'openai_completions'
  | 'openai_responses'
  | 'anthropic_messages'
  | 'google_generative_ai';

export type CliBackend = 'codex' | 'gemini' | 'dsh';

export type EndpointKind =
  | { kind: 'llm_api'; protocol: LlmProtocol; base_url: string }
  | { kind: 'cli_oauth'; backend: CliBackend; isolated_home: string; account_id: string }
  | { kind: 'media_driver'; driver_id: string; base_url: string | null };

export type RoutingStrategy =
  | 'sticky_priority'
  | 'most_remaining'
  | 'expiring_soon'
  | 'weighted_round_robin'
  | 'lowest_latency';

export interface PoolEndpoint {
  id: string;
  pool_id: string;
  endpoint_kind: EndpointKind;
  credential_ref: string;
  models: string[];
  weight: number;
  max_concurrency: number;
  enabled: boolean;
  cooldown_until_ms?: number | null;
  cooldown_reason?: string | null;
  auth_invalid_at_ms?: number | null;
  active_permits?: number;
  avg_latency_ms?: number;
}

export interface RoleRoute {
  role_id: string;
  studio_id: StudioId;
  primary_pool_id: string;
  fallback_pool_ids: string[];
}

export type ExecutionTrack =
  | {
      track: 'native';
      pool_id: string;
      model: string;
      reasoning_effort: string | null;
    }
  | {
      track: 'external_cli';
      backend: CliBackend;
      pool_id: string;
      model: string | null;
      reasoning_effort: string | null;
    };

export interface WorkspaceRecord {
  id: string;
  studio_id: StudioId;
  root_path: string;
  display_name: string;
  fingerprint: string | null;
  created_at_ms: number;
  last_opened_ms: number;
}

export interface ThreadRecord {
  id: string;
  workspace_id: string;
  studio_id: StudioId;
  parent_thread_id: string | null;
  role_id: string;
  title: string;
  active_leaf_id: string | null;
  track: ExecutionTrack;
  ext_session_id: string | null;
  isolation_ref: string | null;
  status: 'idle' | 'running' | 'blocked' | 'done' | 'error';
  archived: boolean;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface WorkedStep {
  id: string;
  kind: 'reasoning' | 'tool_call' | 'state_delta' | 'handoff';
  title: string;
  detail: string;
  duration_ms?: number;
  wrote_targets?: string[];
  ok?: boolean;
}

export interface ThreadNodePayload {
  role: 'user' | 'assistant' | 'system_handoff';
  text: string;
  worked_steps?: WorkedStep[];
  image_names?: string[];
  focus_label?: string;
  track_label?: string;
  cost_usd?: number;
  tokens_summary?: string;
}

export interface ThreadNode {
  id: string;
  thread_id: string;
  parent_node_id: string | null;
  turn_seq: number;
  kind: 'message' | 'handoff' | 'gate';
  payload: ThreadNodePayload;
  created_at_ms: number;
}

export interface ContextBreakdown {
  context_window: number;
  total_tokens: number;
  system_prompt: number;
  studio_guide: number;
  studio_state: number;
  tools_schema: number;
  skills_sop: number;
  subagents: number;
  chat_history: number;
  tool_results: number;
}

export type CostSource = 'pool_override' | 'list_price' | 'provider_header' | 'unknown';
export type CallPurpose = 'main' | 'subagent' | 'prefill' | 'compaction';

export interface LlmCallTelemetry {
  id: string;
  dedupe_key: string;
  workspace_id: string;
  studio_id: StudioId;
  thread_id: string;
  parent_thread_id: string | null;
  deliverable_id: string | null;
  workflow_phase: string | null;
  purpose: CallPurpose;
  track_kind: 'native' | 'external_cli';
  pool_id: string;
  endpoint_id: string;
  model: string;
  input_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  output_tokens: number;
  reasoning_tokens: number;
  ttft_ms: number | null;
  stream_duration_ms: number | null;
  stream_tok_per_sec: number | null;
  context: ContextBreakdown | null;
  cost_usd: number | null;
  cost_source: CostSource;
  created_at_ms: number;
}

export interface MediaJobTelemetry {
  job_id: string;
  workspace_id: string;
  studio_id: StudioId;
  thread_id: string | null;
  deliverable_id: string | null;
  node_id: string | null;
  pack: 'generation' | 'voice' | 'composition';
  operation: string;
  pool_id: string;
  endpoint_id: string;
  driver_id: string;
  model: string | null;
  status: 'queued' | 'running' | 'completed' | 'failed' | 'ambiguous';
  duration_ms: number | null;
  cost_usd: number | null;
  output_rel_path: string | null;
  created_at_ms: number;
  finished_at_ms: number | null;
}

export interface QuotaCycleSnapshot {
  id: string;
  pool_id: string;
  endpoint_id: string;
  window_kind: 'five_hour' | 'weekly';
  cycle_start_ms: number | null;
  resets_at_ms: number;
  ended_at_ms: number | null;
  peak_used_fraction: number;
  external_used_fraction: number;
  implied_value_usd: number | null;
  calibration_hypothesis?: string;
  loocv_improvement?: number;
  frozen: boolean;
}

export interface ResourceLease {
  lease_key: string;
  holder_thread: string;
  studio_id: StudioId;
  acquired_at_ms: number;
  heartbeat_at_ms: number;
  expires_at_ms: number;
}

export type AttentionKind =
  | 'approval'
  | 'ask_user'
  | 'phase_gate'
  | 'ambiguous_alert'
  | 'merge_conflict';

export interface AttentionItem {
  id: string;
  studio_id: StudioId;
  workspace_id: string;
  thread_id: string;
  kind: AttentionKind;
  priority: number;
  summary: string;
  payload_json: Record<string, unknown>;
  status: 'pending' | 'resolved';
  created_at_ms: number;
  resolution?: unknown;
}

export interface WorkflowStep {
  id: string;
  title: string;
  phase: string;
  status: 'pending' | 'in_progress' | 'done' | 'blocked';
}

export interface WorkflowRecord {
  workspace_id: string;
  studio_id: StudioId;
  method_id: string | null;
  active_phase: string;
  high_water_phase: string;
  ready_turn_seq: number;
  current_turn_seq: number;
  steps: WorkflowStep[];
  gates: Array<{ phase: string; required_packs: string[]; human_confirm: boolean }>;
}

export interface SopMethod {
  id: string;
  studio_id: StudioId;
  title: string;
  version: number;
  summary: string;
  redactions_count: number;
  updated_at_ms: number;
}

export interface FollowupItem {
  id: string;
  thread_id: string;
  text: string;
  created_at_ms: number;
}

export interface VideoSceneNode {
  id: string;
  label: string;
  kind: 'composition' | 'voice' | 'generation' | 'media';
  start_sec: number;
  duration_sec: number;
  track: number;
  lease_holder?: string | null;
  status: 'ready' | 'dirty' | 'rendering' | 'locked';
}

export interface CodeDiffFile {
  worktree_id: string;
  branch: string;
  file_path: string;
  additions: number;
  deletions: number;
  status: 'modified' | 'added' | 'reverted';
  hunk: string;
}
