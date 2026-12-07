/**
 * Preview state schema and shared baseline constants for offline browser mode.
 */
import type {
  AttentionItem,
  CodeDiffFile,
  ComboHubRecord,
  ContextBreakdown,
  DepartmentRecord,
  EmployeeRecord,
  FollowupItem,
  LlmCallTelemetry,
  MediaJobTelemetry,
  MethodComboBinding,
  PoolEndpoint,
  QuotaCycleSnapshot,
  ResourceLease,
  RoleRoute,
  RoutingStrategy,
  SopMethod,
  ThreadNode,
  ThreadRecord,
  VideoSceneNode,
  WorkflowRecord,
  WorkspaceRecord,
} from '../../contracts/os.ts';

export interface PreviewAppState {
  workspaces: WorkspaceRecord[];
  threads: ThreadRecord[];
  nodes: ThreadNode[];
  endpoints: PoolEndpoint[];
  roleRoutes: RoleRoute[];
  poolStrategies: Record<string, RoutingStrategy>;
  departments: DepartmentRecord[];
  employees: EmployeeRecord[];
  comboHubs: ComboHubRecord[];
  methodComboBindings: MethodComboBinding[];
  autoWakeEnabled: boolean;
  llmCalls: LlmCallTelemetry[];
  mediaJobs: MediaJobTelemetry[];
  quotaCycles: QuotaCycleSnapshot[];
  leases: ResourceLease[];
  attentions: AttentionItem[];
  workflows: WorkflowRecord[];
  sopMethods: SopMethod[];
  followups: FollowupItem[];
  videoNodes: VideoSceneNode[];
  codeDiffs: CodeDiffFile[];
  renderLimit: number;
  renderActive: number;
  renderQueued: number;
}

export const INITIAL_CONTEXT_BREAKDOWN: ContextBreakdown = {
  context_window: 200_000,
  total_tokens: 92_400,
  system_prompt: 5_200,
  studio_guide: 4_100,
  studio_state: 8_600,
  tools_schema: 11_400,
  skills_sop: 3_800,
  subagents: 4_200,
  chat_history: 41_900,
  tool_results: 13_200,
};

export const DRIVER_IDS = [
  'custom',
  'openai-compatible',
  'openrouter',
  'fal',
  'replicate',
  'dashscope',
  'ark',
  'minimax',
] as const;
