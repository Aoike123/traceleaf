/**
 * Clean telemetry view-model types and honest empty defaults for Overview, Quota,
 * History, and Live panes. Decouples runtime UI from `workspace-fixtures` / `preview-data`.
 */
import type { ContextBreakdown, WorkedStep } from '../contracts/os.ts';

export interface ThreadTurnMessage {
  id: string;
  threadId: string;
  turnId?: string;
  nodeId: string;
  role: 'user' | 'assistant' | 'system_handoff';
  text: string;
  reasoningText?: string;
  workedSteps: WorkedStep[];
  focusLabel?: string;
  trackLabel?: string;
  costUsd?: number;
  tokensSummary?: string;
  streaming?: boolean;
  status?: 'streaming' | 'completed' | 'cancelled' | 'failed' | 'interrupted';
  createdAtMs: number;
}

export interface TokenRowModel {
  id: string;
  label: string;
  tokens: number;
  share: number;
  color: string;
  shape: 'dot' | 'square' | 'ring';
  group: 0 | 1 | 2;
}

export interface ModelSpeedModel {
  id: string;
  model: string;
  tokPerSec: number;
  ttftSec: number;
  calls: number;
  outputTokens: number;
  reasoningTokens: number | null;
}

export interface OverviewTelemetryModel {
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
  tokenRows: TokenRowModel[];
  modelSpeeds: ModelSpeedModel[];
  contextBreakdown?: ContextBreakdown;
}

export interface QuotaLimitModel {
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

export interface QuotaPoolModel {
  id: string;
  label: string;
  limits: QuotaLimitModel[];
}

export interface QuotaAccountModel {
  id: string;
  label: string;
  dot: 'ok' | 'warn' | 'crit' | 'idle';
  plan: string;
  pools: QuotaPoolModel[];
}

export interface CycleColumnModel {
  id: string;
  label: string | null;
  clickable: boolean;
  cells: [string | null, string | null, string | null];
}

export interface CycleSegmentModel {
  id: string;
  heightPx: number;
  surge: boolean;
}

export interface CycleDrillModel {
  columnId: string;
  dateLabel: string;
  window: string;
  meanUsd: number;
  baselineUsd: number;
  surgeFactor: string;
  spentUsd: number;
  usagePct: number;
  segments: CycleSegmentModel[];
}

export type CycleRangeId = 'month' | 'quarter' | 'all';

export interface QuotaTelemetryModel {
  accounts: QuotaAccountModel[];
  yAxis: [string, string, string];
  ranges: Record<
    CycleRangeId,
    {
      columns: CycleColumnModel[];
      drills: Record<string, CycleDrillModel>;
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

export interface HistoryPeriodStatsModel {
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

export interface HistoryTelemetryModel {
  periods: Record<HistoryPeriodId, HistoryPeriodStatsModel>;
  heat: {
    weekdays: string[];
    weeks: string[];
    levels: number[][];
  };
  models: HistoryModelRow[];
  sessionList: Array<{ id: string; title: string; meta: string; tokens: number; costUsd: number }>;
}

export type LiveScopeId = 'session' | 'project' | 'all';
export type LiveSourceId = 'all' | 'codex' | 'dsh' | 'team';

export const EMPTY_OVERVIEW_MODEL: OverviewTelemetryModel = {
  modelLabel: '暂无活动会话',
  contextWindow: 0,
  usedTokens: 0,
  requestBudget: 0,
  budgetUsedPct: 0,
  callCount: 0,
  streamTokPerSec: 0,
  avgTokPerSec: 0,
  medianTokPerSec: 0,
  endToEndTokPerSec: 0,
  ttftSec: 0,
  cacheHitPct: 0,
  trend: [],
  sessionTokens: 0,
  sessionCostUsd: 0,
  weeklyQuotaPct: 0,
  inputTokens: 0,
  outputTokens: 0,
  reasoningTokens: 0,
  cacheReadTokens: 0,
  tokenRows: [],
  modelSpeeds: [],
};

const EMPTY_QUOTA_RANGE = {
  columns: [],
  drills: {},
  peakUsd: 0,
  currentUsd: 0,
  deltaPct: 0,
  deltaTone: 'ok' as const,
};

export const EMPTY_QUOTA_MODEL: QuotaTelemetryModel = {
  accounts: [],
  yAxis: ['$0', '$0', '0'],
  ranges: {
    month: { ...EMPTY_QUOTA_RANGE },
    quarter: { ...EMPTY_QUOTA_RANGE },
    all: { ...EMPTY_QUOTA_RANGE },
  },
  summary: {
    usedPct: 0,
    totalPct: 0,
    remainingPct: 0,
    pastUnusedPct: 0,
    barSegments: [],
  },
  staticBudget: {
    tokens: 0,
    tools: '暂无上下文采样',
    segments: [],
    breakdown: [],
  },
};

const EMPTY_PERIOD_STATS: HistoryPeriodStatsModel = {
  tokens: 0,
  conversations: 0,
  inputTokens: 0,
  outputTokens: 0,
  reasoningTokens: 0,
  cacheReadTokens: 0,
  calls: 0,
  costUsd: 0,
  weeklyQuotaPct: 0,
  poolQuota: [],
  activeDays: 0,
};

export const EMPTY_HISTORY_MODEL: HistoryTelemetryModel = {
  periods: {
    today: { ...EMPTY_PERIOD_STATS },
    '7d': { ...EMPTY_PERIOD_STATS },
    '30d': { ...EMPTY_PERIOD_STATS },
    all: { ...EMPTY_PERIOD_STATS },
  },
  heat: {
    weekdays: ['日', '一', '二', '三', '四', '五', '六'],
    weeks: ['近5周', '近4周', '近3周', '近2周', '本周'],
    levels: Array.from({ length: 5 }, () => Array.from({ length: 7 }, () => 0)),
  },
  models: [],
  sessionList: [],
};
