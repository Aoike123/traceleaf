/**
 * View-model interfaces and identifiers for the calibrated agy-monochrome preview fixtures.
 */
import type { CodeDiffFile, VideoSceneNode } from '../../contracts/os.ts';

export type SpaceId =
  | 'ceo'
  | 'code'
  | 'video'
  | 'assets'
  | 'workshop'
  | 'strategy'
  | 'engines'
  | 'settings';

export type RightTabId = 'assistant' | 'inspector' | 'live' | 'overview' | 'quota' | 'history';

/* ------------------------------ Left rail ------------------------------ */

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

export interface VideoProjectEntry {
  id: string;
  label: string;
  meta: string;
  pulsing: boolean;
  subtitle: string;
  durationSec: number;
  shots: { node_id: string; start_sec: number; duration_sec: number }[];
}

export interface WorktreeEntry {
  id: string;
  label: string;
  space: SpaceId;
  status: 'running' | 'review' | 'merged' | 'idle';
  stat: string;
  additions?: number;
  deletions?: number;
}

export interface CodeProjectGroup {
  id: string;
  label: string;
  count: number;
  defaultExpanded: boolean;
  worktrees: WorktreeEntry[];
}

export interface LeftRailFixture {
  topNav: TopNavEntry[];
  videoProjects: VideoProjectEntry[];
  codeProjects: CodeProjectGroup[];
  cacheLabel: string;
  cacheBytes: number;
}

/* ------------------------------ CEO inbox ------------------------------ */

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

export interface BrowserHandoffFixture {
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

export interface RunningTaskFixture {
  id: string;
  title: string;
  subtitle: string;
  space: SpaceId;
  elapsed: string;
  costUsd: number;
  state: 'running' | 'review';
  source: 'codex' | 'dsh' | 'team';
}

export interface DockLineFixture {
  id: string;
  label: string;
  meta: string;
  detail: string[];
}

export interface CeoFixture {
  subtitle: string;
  approvals: ApprovalCardFixture[];
  browser: BrowserHandoffFixture;
  running: RunningTaskFixture[];
  dock: DockLineFixture[];
  queueSeed: string;
}

/* ------------------------------ Overview ------------------------------ */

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

/* ------------------------------ Quota ------------------------------ */

export interface QuotaLimitFixture {
  id: string;
  label: string;
  usedPct: number;
  resetsIn: string;
  remainingFraction: number;
  spentUsd?: number;
  fullValueUsd?: number;
  deltaPct?: number;
  deltaTone?: 'ok' | 'crit';
}

export interface QuotaPoolFixture {
  id: string;
  label: string;
  limits: QuotaLimitFixture[];
}

export interface QuotaAccountFixture {
  id: string;
  label: string;
  dot: 'ok' | 'warn' | 'crit' | 'idle';
  plan: string;
  pools: QuotaPoolFixture[];
}

export interface CycleColumnFixture {
  id: string;
  label: string | null;
  clickable: boolean;
  /** three stacked square cells, bottom-first; null = empty */
  cells: [string | null, string | null, string | null];
}

export interface CycleSegmentFixture {
  id: string;
  heightPx: number;
  surge: boolean;
}

export interface CycleDrillFixture {
  columnId: string;
  dateLabel: string;
  window: string;
  meanUsd: number;
  baselineUsd: number;
  surgeFactor: string;
  spentUsd: number;
  usagePct: number;
  segments: CycleSegmentFixture[];
}

export type CycleRangeId = 'month' | 'quarter' | 'all';

export interface QuotaFixture {
  accounts: QuotaAccountFixture[];
  yAxis: [string, string, string];
  ranges: Record<
    CycleRangeId,
    {
      columns: CycleColumnFixture[];
      drills: Record<string, CycleDrillFixture>;
      peakUsd: number;
      currentUsd: number;
      deltaPct: number;
      deltaTone: 'ok' | 'crit';
    }
  >;
  summary: {
    usedPct: number;
    totalPct: number;
    remainingPct: number;
    pastUnusedPct: number;
    barSegments: Array<{ widthPct: number; color: string }>;
  };
  staticBudget: {
    tokens: number;
    tools: string;
    segments: Array<{ widthPct: number; color: string }>;
    breakdown: Array<{ label: string; tokens: number; color: string }>;
  };
}

/* ------------------------------ History ------------------------------ */

export type HistoryViewId = 'totals' | 'sessions' | 'list';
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

/* ------------------------------ Live ------------------------------ */

export type LiveScopeId = 'session' | 'project' | 'all';
export type LiveSourceId = 'all' | 'codex' | 'dsh' | 'team';

export interface LiveSessionFixture {
  id: string;
  title: string;
  subtitle: string;
  space: SpaceId;
  source: Exclude<LiveSourceId, 'all'>;
  elapsed: string;
  status: 'running' | 'review';
}

/* ------------------------------ Video ------------------------------ */

export interface VideoCanvasNode {
  id: string;
  label: string;
  kind: 'ref' | 'script' | 'voice' | 'composition';
  x: number;
  y: number;
  w: number;
  h: number;
  labelColor?: string;
  badge?: string;
  sceneNodeId?: string;
  summary: string;
}

export interface VideoCurve {
  id: string;
  d: string;
  dashed?: boolean;
  muted?: boolean;
}

export interface VideoAssetGroup {
  id: string;
  label: string;
  assets: Array<{ id: string; name: string; used: boolean }>;
}

export interface VideoFixture {
  projectId: string;
  title: string;
  autosaveLabel: string;
  playheadSec: number;
  totalSec: number;
  nodes: VideoCanvasNode[];
  curves: VideoCurve[];
  assetGroups: VideoAssetGroup[];
  drawCurves: Array<{ id: string; from: string; to: string }>;
}

/* ------------------------------ Code ------------------------------ */

export interface CodeFixture {
  title: string;
  fileFocus: string;
  prompt: string;
  workedSummary: string;
  workedMeta: string;
  workedSteps: Array<{ id: string; text: string; tone?: 'ok' }>;
  pty: {
    label: string;
    status: string;
    lines: string[];
  };
}

/* ------------------------------ System ------------------------------ */

export interface RoleFixture {
  id: string;
  roleId: string;
  dot: 'ok' | 'warn' | 'crit' | 'idle';
  title: string;
  subtitle: string;
}

export interface CleanupItemFixture {
  id: string;
  title: string;
  detail: string;
  bytesMb: number;
}

export interface WorkspaceFixtures {
  leftRail: LeftRailFixture;
  ceo: CeoFixture;
  overview: OverviewFixture;
  quota: QuotaFixture;
  history: HistoryFixture;
  live: LiveSessionFixture[];
  video: VideoFixture;
  code: CodeFixture;
  roles: RoleFixture[];
  cleanup: CleanupItemFixture[];
  videoSceneNodes: VideoSceneNode[];
  codeDiffs: CodeDiffFile[];
  modelOptions: string[];
  effortOptions: string[];
  routeOptions: string[];
  assistantSuggestions: string[];
}
