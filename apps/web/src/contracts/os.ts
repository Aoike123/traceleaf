export type KnownStudioId = 'video' | 'code';
export type StudioId = KnownStudioId | (string & {});

export type NavSection = StudioId | 'pools' | 'cfo' | 'sop';

export type KnownLlmProtocol =
  | 'openai_completions'
  | 'openai_responses'
  | 'anthropic_messages'
  | 'google_generative_ai';

export type LlmProtocol = KnownLlmProtocol | (string & {});

export type CliProtocol =
  | 'acp'
  | 'codex_app_server'
  | 'dsh_headless_json'
  | 'dsh_rpc'
  | (string & {});

export type CliAuthMode = 'isolated_home' | 'api_key_isolated' | 'host_auth';

export type CliBackend = 'agy' | 'codex' | 'gemini' | 'dsh' | (string & {});

export type EndpointKind =
  | { kind: 'llm_api'; protocol: LlmProtocol; base_url: string }
  | { kind: 'cli_oauth'; backend: CliBackend; isolated_home: string; account_id: string }
  | {
      kind: 'cli_driver';
      driver_id: string;
      protocol: CliProtocol;
      command: string;
      args: string[];
      auth_mode: CliAuthMode;
      isolated_home?: string | null;
      account_id?: string | null;
      api_key_env?: string | null;
      base_url?: string | null;
      api_protocol?: LlmProtocol | null;
      extra_env?: Record<string, string>;
      sandbox_args?: string[];
    }
  | { kind: 'media_driver'; driver_id: string; base_url: string | null };

export interface CliDriverPreset {
  driver_id: string;
  display_name: string;
  protocol: CliProtocol;
  command: string;
  args: string[];
  auth_mode: CliAuthMode;
  api_key_env?: string | null;
  base_url?: string | null;
  api_protocol?: LlmProtocol | null;
  extra_env?: Record<string, string>;
  mcp_server_name: string;
  sandbox_args?: string[];
  detected_path?: string | null;
}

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
  credential_bound?: boolean;
  supported_models?: string[];
  preferred_track?: string | null;
}

export type ProbeEndpointStatus = 'ok' | 'auth_error' | 'unreachable' | 'cli_missing' | 'info';

export interface ProbeEndpointResult {
  endpoint_id: string;
  ok: boolean;
  status: ProbeEndpointStatus | (string & {});
  latency_ms: number;
  http_status: number | null;
  detected_models: string[];
  message: string;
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
    }
  | {
      track: 'adaptive';
      pool_chain: string[];
      model: string | null;
      reasoning_effort: string | null;
      preferred_cli_backend?: CliBackend | null;
    };

export type EmployeeViewKind = StudioId;

export interface StudioCapabilities {
  supports_canvas: boolean;
  supports_timeline: boolean;
  supports_worktree: boolean;
  supports_media_drivers: boolean;
  supports_tts: boolean;
  supports_browser_session: boolean;
  default_role_id?: string | null;
  label_zh?: string | null;
  crumb_root_zh?: string | null;
  extra?: unknown;
}

export interface StudioManifest {
  id: string;
  label: string;
  icon: string;
  concurrency_mode: 'git_worktree' | 'resource_lease';
  cost_unit_label: string | null;
}

export interface StudioDescriptor extends StudioManifest {
  capabilities: StudioCapabilities;
}

export interface LlmProtocolDescriptor {
  id: LlmProtocol;
  display_name: string;
  wire_family: string;
  supports_responses: boolean;
  is_builtin: boolean;
}

export interface CliProtocolDescriptor {
  id: CliProtocol;
  display_name: string;
  transport: string;
  is_builtin: boolean;
}

export interface DriverField {
  key: string;
  label: string;
  type?: string;
  optional?: boolean;
}

export interface DriverDescriptor {
  id: string;
  label: string;
  description?: string;
  categories: string[];
  supports: Record<string, string[]>;
  fields: DriverField[];
  default_models: Record<string, string[]>;
  supports_managed_voice: boolean;
  inline_assets: boolean;
}
export type ParamPriority = 'panel' | 'role' | 'call';
export type ExecutionBaseline = 'lean' | 'risk_tested' | 'custom';

export type UsagePriority =
  | { mode: 'matrix' }
  | { mode: 'pinned'; pool_id: string };

export interface RoleCombinationSlot {
  role_id: string;
  label: string;
  primary_pool_id: string;
  fallback_pool_ids: string[];
  model: string | null;
  reasoning_effort: string | null;
  tier: string | null;
  exclusive_group: string | null;
  priority: number;
  auto_substitute: boolean;
  preferred_patterns: string[];
  lock_model: boolean;
}

export interface ModelCombinationHub {
  primary_track: ExecutionTrack | null;
  step_assignments: RoleCombinationSlot[];
  param_priority: ParamPriority;
  usage_priority: UsagePriority;
}

export interface ComboHubRecord {
  id: string;
  name: string;
  description: string;
  primary_track: ExecutionTrack | null;
  step_assignments: RoleCombinationSlot[];
  param_priority: ParamPriority;
  is_builtin: boolean;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface UpsertComboHubRequest {
  id?: string | null;
  name: string;
  description?: string;
  primary_track?: ExecutionTrack | null;
  step_assignments?: RoleCombinationSlot[];
  param_priority?: ParamPriority;
}

export interface MethodComboBinding {
  method_id: string;
  combo_hub_id: string;
  is_recommended: boolean;
  sort_order: number;
}

export interface ResolvedConfigContext {
  combo_hub_id: string | null;
  combo_hub_source: 'thread' | 'employee' | 'method' | 'global' | (string & {});
  usage_priority_source: 'thread' | 'employee' | 'method' | 'global' | (string & {});
  pinned_account_source: 'thread' | 'employee' | 'method' | 'global' | (string & {});
  missing_combo_hub: string | null;
  overrides_applied: string[];
  substituted_from: string | null;
  clamped_effort: string | null;
}

export interface DepartmentRecord {
  id: string;
  name: string;
  description: string;
  sort_order: number;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface UpsertDepartmentRequest {
  id?: string | null;
  name: string;
  description?: string;
  sort_order?: number | null;
}

export interface EmployeeRecord {
  id: string;
  department_id: string;
  name: string;
  persona_prompt: string;
  avatar_kind: string;
  role_id: string;
  method_id: string | null;
  combo_hub_id: string | null;
  model_hub: ModelCombinationHub;
  workspace_id: string | null;
  view_kind: EmployeeViewKind;
  status: 'idle' | 'running' | 'blocked' | (string & {});
  sort_order: number;
  missing_combo_hub?: string | null;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface UpsertEmployeeRequest {
  id?: string | null;
  department_id: string;
  name: string;
  persona_prompt?: string;
  avatar_kind?: string;
  role_id: string;
  method_id?: string | null;
  combo_hub_id?: string | null;
  model_hub?: ModelCombinationHub | null;
  workspace_id?: string | null;
  view_kind: EmployeeViewKind;
  sort_order?: number | null;
}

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
  combo_hub_id?: string | null;
  employee_id?: string | null;
  usage_priority?: UsagePriority;
  usage_priority_explicit?: boolean;
  pinned_pool_id?: string | null;
  missing_combo_hub?: string | null;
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

export type KnownSpaceId =
  | 'video'
  | 'code'
  | 'assets'
  | 'workshop'
  | 'strategy'
  | 'engines'
  | 'settings';

export type SpaceId = StudioId | 'assets' | 'workshop' | 'strategy' | 'engines' | 'settings';

export type PluginOverlayId =
  | 'org'
  | 'assets'
  | 'combo_hub'
  | 'engines'
  | 'settings';

export type RightTabId = 'assistant' | 'inspector' | 'live' | 'overview' | 'quota' | 'history';

export interface StudioSessionCtx {
  studio_id: StudioId;
  workspace_id: string;
  root_path: string;
  thread_id: string;
  role_id: string;
  focus_json?: Record<string, unknown> | null;
}

export interface StudioToolCallRequest {
  studioId: StudioId;
  ctx: StudioSessionCtx;
  call: {
    call_id: string;
    name: string;
    arguments: Record<string, unknown>;
  };
}

export interface StudioToolCallResult<T = unknown> {
  ok: boolean;
  content: T[];
  wrote_targets: string[];
  workspace_released: boolean;
}

/* ---------- Studio Catalog & Code Worktree Contracts ---------- */

export interface VideoProjectEntry {
  id: string;
  label: string;
  meta: string;
  pulsing: boolean;
  subtitle: string;
  durationSec: number;
  workspaceId?: string;
  rootPath?: string;
  shots: { node_id: string; start_sec: number; duration_sec: number }[];
}

export interface WorktreeEntry {
  id: string;
  label: string;
  space: SpaceId;
  status: 'running' | 'review' | 'merged' | 'idle';
  stat: string;
  branch?: string;
  rootPath?: string;
  additions?: number;
  deletions?: number;
}

export interface CodeProjectGroup {
  id: string;
  label: string;
  count: number;
  defaultExpanded: boolean;
  workspaceId?: string;
  rootPath?: string;
  worktrees: WorktreeEntry[];
}

export type CodeWorktreeAction = 'status' | 'prepare' | 'release' | 'merge_check' | 'list';

export interface CodeWorktreeStatus {
  worktree_id: string;
  branch: string;
  root_path: string;
  prepared: boolean;
  dirty_files: number;
  merge_ready?: boolean;
  merge_summary?: string;
  conflicts?: string[];
}

export interface CodeShellResult {
  command: string;
  exit_code: number;
  stdout: string;
  stderr: string;
  pty_allocated: boolean;
  duration_ms: number;
}

/* ---------- External Seed View-Model Contracts ---------- */

export interface NavBadge {
  kind: 'count' | 'dot' | 'none';
  count?: number;
  dot?: 'ok' | 'warn' | 'crit' | 'idle';
}

export interface TopNavEntry {
  space: SpaceId;
  label: string;
  badge: NavBadge;
}

export interface ApprovalCardSeed {
  id: string;
  title: string;
  waitedLabel: string;
  department: string;
  reason: string;
  command: string;
  primaryLabel: string;
  primarySpace: SpaceId;
  secondaryLabel: string;
}

export interface BrowserHandoffSeed {
  sessionLabel: string;
  url: string;
  bannerText: string;
  pageTitle: string;
  pageDetail: string;
  cursorLabel: string;
  metrics: Array<{ label: string; value: string; tone?: 'ok' }>;
  confirmTitle: string;
  confirmDetail: string;
}

export interface RunningTaskSeed {
  id: string;
  title: string;
  subtitle: string;
  space: SpaceId;
  elapsed: string;
  costUsd: number;
  state: 'running' | 'review';
  source: 'codex' | 'dsh' | 'team';
}

export interface DockLineSeed {
  id: string;
  label: string;
  meta: string;
  detail: string[];
}

export interface RoleViewData {
  id: string;
  roleId: string;
  dot: 'ok' | 'warn' | 'crit' | 'idle';
  title: string;
  subtitle: string;
}

export interface CleanupItemViewData {
  id: string;
  title: string;
  detail: string;
  bytesMb: number;
}

export interface LiveSessionViewData {
  id: string;
  title: string;
  subtitle: string;
  space: SpaceId;
  source: 'codex' | 'dsh' | 'team';
  elapsed: string;
  status: 'running' | 'review';
}

export interface BrowserCaptureResult {
  summary: string;
  image_path: string;
  url: string;
  width: number;
  height: number;
}

export interface ApprovalCardFixture {
  id: string;
  title: string;
  waitedLabel: string;
  department: string;
  reason: string;
  command: string;
  primaryLabel: string;
  primarySpace: SpaceId;
  secondaryLabel: string;
}

export interface TokenRowFixture {
  id: string;
  label: string;
  tokens: number;
  share: number;
  color: string;
  shape: 'dot' | 'square' | 'ring';
  group: 0 | 1 | 2;
}

export interface ModelSpeedFixture {
  id: string;
  model: string;
  tokPerSec: number;
  ttftSec: number;
  calls: number;
  outputTokens: number;
  reasoningTokens: number | null;
}

export interface OverviewFixture {
  modelLabel: string;
  contextWindow: number;
  usedTokens: number;
  requestBudget: number;
  budgetUsedPct: number;
  callCount: number;
  streamTokPerSec: number;
  avgTokPerSec: number;
  medianTokPerSec: number;
  endToEndTokPerSec: number;
  ttftSec: number;
  cacheHitPct: number;
  trend: number[];
  sessionTokens: number;
  sessionCostUsd: number;
  weeklyQuotaPct: number;
  inputTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  cacheReadTokens: number;
  tokenRows: TokenRowFixture[];
  modelSpeeds: ModelSpeedFixture[];
}

export type HistoryPeriodId = 'today' | '7d' | '30d' | 'all';

export interface HistoryModelRow {
  id: string;
  model: string;
  tokens: number;
  weeklyQuotaPct: number;
  costUsd: number;
  inputPct: number;
  cachePct: number;
  outputPct: number;
  reasoningPct: number;
}

export interface HistoryFixture {
  periods: Record<
    HistoryPeriodId,
    {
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
  >;
  heat: {
    weekdays: string[];
    weeks: string[];
    levels: number[][];
  };
  models: HistoryModelRow[];
  sessionList: Array<{ id: string; title: string; meta: string; tokens: number; costUsd: number }>;
}
