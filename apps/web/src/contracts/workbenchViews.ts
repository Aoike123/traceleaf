
import { type StudioId } from './kernelCatalog.ts';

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

export interface HistoryBreakdown {
  models: HistoryModelRow[];
  sessionList: Array<{ id: string; title: string; meta: string; tokens: number; costUsd: number }>;
}

export interface HistoryFixture extends HistoryBreakdown {
  periods: Record<
    HistoryPeriodId,
    {
      coverage: 'ledger' | 'observed' | 'unavailable';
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
  activity: Record<HistoryPeriodId, Array<{ label: string; calls: number }>>;
  breakdown: Record<Exclude<HistoryPeriodId, 'all'>, HistoryBreakdown>;
}
