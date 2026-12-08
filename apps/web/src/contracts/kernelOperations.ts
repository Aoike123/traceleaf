
import { type StudioId } from './kernelCatalog.ts';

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
  track_kind: 'native' | 'external_cli' | 'adaptive';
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

export type MediaJobStatus =
  | 'queued'
  | 'running'
  | 'completed'
  | 'failed'
  | 'ambiguous'
  | 'resolved';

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
  status: MediaJobStatus;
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
  thread_id: string | null;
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
  flow_version?: number;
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

export type ProfileTierId = 'flagship' | 'balanced' | 'budget';
export type Sandbox = 'read-only' | 'workspace-write';
export type BindingSource = 'global' | 'workspace' | 'account' | 'method' | 'run';

export interface ProfileBinding {
  role_id: string;
  responsibility: string;
  sandbox: Sandbox;
  primary_pool_id: string;
  fallback_pool_ids: readonly string[];
  model: string | null;
}

export interface RoleProfile {
  id: ProfileTierId;
  display_name: string;
  bindings: readonly ProfileBinding[];
}

export interface RoleOverrideSpec {
  role_id: string;
  tier_id?: ProfileTierId;
  pool_id?: string;
  model?: string;
  sandbox?: Sandbox;
  require_human_confirm?: boolean;
}

export interface ScopeBinding {
  kind: 'account' | 'workspace';
  id: string;
  tier_id?: ProfileTierId;
  priority?: number;
  role_overrides?: readonly RoleOverrideSpec[];
}

export interface ResolveRoleRequest {
  role_id: string;
  global_tier?: ProfileTierId;
  scopes?: readonly ScopeBinding[];
  method?: { id: string; version: number; role_overrides: readonly RoleOverrideSpec[] };
  run_override?: RoleOverrideSpec;
}

export interface ResolvedRoleBinding extends ProfileBinding {
  tier_id: ProfileTierId;
  source: BindingSource;
  require_human_confirm: boolean;
}

export interface MethodStep {
  id: string;
  title: string;
  owner_role: string;
  expected_outputs: readonly string[];
}

export interface MethodGate {
  after_step: string;
  programmatic_checks: readonly string[];
  human_confirm: boolean;
}

export interface MethodVersion {
  readonly version: number;
  readonly steps: readonly MethodStep[];
  readonly gates: readonly MethodGate[];
  readonly role_overrides: readonly RoleOverrideSpec[];
}

export type RolloutAction = 'canary' | 'rollback';
export interface UnifiedMethod {
  id: string;
  scope: StudioId;
  title: string;
  active_version: number;
  canary: { version: number; remaining: number } | null;
  pending_change: { action: RolloutAction; version: number } | null;
  versions: readonly MethodVersion[];
}

export interface PlaybookRun {
  id: string;
  instruction?: string;
  worktree_id?: string;
  workspace_id: string;
  method_id: string;
  version: number;
  step_id: string;
  scope?: ScopeBinding;
  run_override?: RoleOverrideSpec;
}

export interface McnAccount {
  id: string;
  name: string;
  platform?: string;
  workspace_id?: string | null;
  tier_id: ProfileTierId;
  daily_spend_usd: number;
  daily_cap_usd: number;
  monthly_spend_usd: number;
  monthly_cap_usd: number;
  frozen: boolean;
  circuit_reason?: string | null;
  calendar: {
    project_id: string;
    title: string;
    scheduled_at_ms: number;
    status: string;
    method_id?: string | null;
    thread_id?: string | null;
    run: PlaybookRun | null;
  }[];
}

export interface DeptTicket {
  id: string;
  from_dept: string;
  to_dept: string;
  title: string;
  state: 'queued' | 'active' | 'blocked' | 'done';
}

export interface CeoDigest {
  department: string;
  completed: number;
  blocked: number;
  pending: number;
  output_tokens: number;
  reasoning_tokens: number;
}

export interface QaGateReport {
  score: number;
  threshold: number;
  decision: 'await_publish_approval' | 'needs_review';
  rubric: { label: string; detail: string; score: number; maximum: number; passed: boolean }[];
}

export interface LegacyInventory {
  source: string;
  entries: { id: string; kind: 'asset' | 'method'; relative_path: string; imported: boolean }[];
}

export interface PlaybookLaunchRequest {
  workspace_id: string;
  worktree_id: string;
  method_id: string;
  version: number;
  instruction: string;
  scope?: ScopeBinding;
}

export interface RenderJob {
  id: string;
  project_id: string;
  state: 'queued' | 'running' | 'completed' | 'cancelled' | 'failed';
  cancellable?: boolean;
  deliverable_id?: string;
  output_rel_path?: string | null;
  progress?: number;
  stage?: string;
  error?: string | null;
}

/* ---------- Cross-Studio Session, Space & Tool Call Contracts ---------- */
