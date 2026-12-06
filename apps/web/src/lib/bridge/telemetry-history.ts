/**
 * History telemetry view-model builder for Tauri mode.
 * Computes company totals, per-model input/cache/output/reasoning shares, and per-thread costs in O(n).
 */
import type { LlmCallTelemetry } from '../../contracts/os.ts';
import type { HistoryModelRow } from '../workspace-fixtures.ts';
import {
  EMPTY_TELEMETRY_OVERVIEW,
  type TauriHistoryFixture,
  type TauriHistoryPeriodStats,
  type TelemetryOverview,
  type ThreadSummary,
} from './types.ts';

export function dedupeLlmCalls(calls: LlmCallTelemetry[]): LlmCallTelemetry[] {
  const seen = new Set<string>();
  const out: LlmCallTelemetry[] = [];
  for (const call of calls) {
    if (seen.has(call.dedupe_key)) continue;
    seen.add(call.dedupe_key);
    out.push(call);
  }
  return out;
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
  // Exit Gate #3: outputTokens and reasoningTokens are strictly separated.
  const outputTokens = Math.max(0, t.total_output_tokens);
  const reasoningTokens = Math.max(0, t.total_reasoning_tokens);
  const cacheReadTokens = Math.max(0, t.total_cache_read_tokens);
  const cacheWriteTokens = Math.max(0, t.total_cache_write_tokens);
  const tokens = inputTokens + outputTokens + reasoningTokens + cacheWriteTokens;
  const calls = Math.max(0, t.llm_call_count);
  const costUsd = Math.max(0, t.total_cost_usd);

  const activeThreads = (options?.threads ?? []).filter((th) => !th.archived);
  const conversations = activeThreads.length;

  const poolQuota: Array<{ label: string; pct: number }> = [];
  let weeklyQuotaPct = 0;
  for (const cycle of t.quota_cycles) {
    if (cycle.window_kind !== 'weekly') continue;
    const pct = Math.round(Math.max(0, cycle.peak_used_fraction) * 100);
    poolQuota.push({ label: cycle.pool_id, pct });
    if (pct > weeklyQuotaPct) weeklyQuotaPct = pct;
  }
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

  const uniqueCalls = dedupeLlmCalls(options?.calls ?? []);
  const modelMap = new Map<
    string,
    { input: number; cache: number; output: number; reasoning: number; costUsd: number }
  >();
  const callsByThread = new Map<string, { tokens: number; costUsd: number }>();

  // Single O(n) pass accumulating both per-model shares and per-thread session totals.
  for (const c of uniqueCalls) {
    const inTok = Math.max(0, c.input_tokens);
    const cacheTok = Math.max(0, c.cache_read_tokens);
    const outTok = Math.max(0, c.output_tokens);
    const reasonTok = Math.max(0, c.reasoning_tokens);
    const writeTok = Math.max(0, c.cache_write_tokens);
    const callCost = Math.max(0, c.cost_usd ?? 0);

    const modelAgg = modelMap.get(c.model) ?? {
      input: 0,
      cache: 0,
      output: 0,
      reasoning: 0,
      costUsd: 0,
    };
    modelAgg.input += inTok;
    modelAgg.cache += cacheTok;
    modelAgg.output += outTok;
    modelAgg.reasoning += reasonTok;
    modelAgg.costUsd += callCost;
    modelMap.set(c.model, modelAgg);

    const threadAgg = callsByThread.get(c.thread_id) ?? { tokens: 0, costUsd: 0 };
    threadAgg.tokens += inTok + outTok + reasonTok + writeTok;
    threadAgg.costUsd += callCost;
    callsByThread.set(c.thread_id, threadAgg);
  }

  const models: HistoryModelRow[] = Array.from(modelMap.entries()).map(([model, agg]) => {
    const denom = agg.input + agg.cache + agg.output + agg.reasoning;
    const percent = (n: number) => (denom > 0 ? (100 * n) / denom : 0);
    return {
      id: `hm_${model}`,
      model,
      tokens: agg.input + agg.output + agg.reasoning,
      weeklyQuotaPct: 0,
      costUsd: agg.costUsd,
      inputPct: percent(agg.input),
      cachePct: percent(agg.cache),
      outputPct: percent(agg.output),
      reasoningPct: percent(agg.reasoning),
    };
  });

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
