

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
