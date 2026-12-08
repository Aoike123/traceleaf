/**
 * History telemetry view-model builder for Tauri mode.
 * Computes company totals, per-model input/cache/output/reasoning shares, and per-thread costs in O(n).
 */
import type { HistoryModelRow, LlmCallTelemetry } from '../../contracts/os.ts';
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

function callBreakdown(calls: LlmCallTelemetry[], activeThreads: ThreadSummary[], observedOnly: boolean) {
  const modelMap = new Map<
    string,
    { input: number; cache: number; output: number; reasoning: number; costUsd: number }
  >();
  const callsByThread = new Map<string, { tokens: number; costUsd: number }>();

  // Single O(n) pass accumulating both per-model shares and per-thread session totals.
  for (const c of calls) {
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

  const threads = observedOnly ? activeThreads.filter(th => callsByThread.has(th.id)) : activeThreads;
  const sessionList = threads.map((th) => {
    const agg = callsByThread.get(th.id);
    return {
      id: th.id,
      title: th.title,
      meta: `${th.studio_id} · ${th.role_id} · ${th.status}`,
      tokens: agg?.tokens ?? 0,
      costUsd: agg?.costUsd ?? 0,
    };
  });

  return { models, sessionList };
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
  const uniqueCalls = dedupeLlmCalls(options?.calls ?? []);
  const now = Date.now();
  const dated = uniqueCalls.filter(c => Number.isFinite(c.created_at_ms) && c.created_at_ms > 0 &&
    c.created_at_ms <= now);
  const activeDays = new Set(dated.map(c => new Date(c.created_at_ms).toDateString())).size;
  const periodStats: TauriHistoryPeriodStats = {
    coverage: telemetry ? 'ledger' : 'unavailable',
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

  const today = new Date(now);
  today.setHours(0, 0, 0, 0);
  function observedPeriod(days: number) {
    const start = new Date(today);
    start.setDate(start.getDate() - days + 1);
    const rows = dated.filter(c => c.created_at_ms >= start.getTime());
    const daily = new Map<string, number>();
    const hourly = Array.from({ length: 24 }, (_, hour) => ({ label: `${hour}:00`, calls: 0 }));
    const stats: TauriHistoryPeriodStats = {
      coverage: rows.length ? 'observed' : 'unavailable', tokens: 0, inputTokens: 0,
      cacheReadTokens: 0, outputTokens: 0, reasoningTokens: 0, costUsd: 0,
      conversations: new Set(rows.map(c => c.thread_id)).size, calls: rows.length,
      activeDays: 0, weeklyQuotaPct: 0, poolQuota: [],
    };
    for (const c of rows) {
      const time = new Date(c.created_at_ms);
      const day = time.toDateString();
      daily.set(day, (daily.get(day) ?? 0) + 1);
      hourly[time.getHours()]!.calls++;
      stats.inputTokens += c.input_tokens;
      stats.outputTokens += c.output_tokens;
      stats.reasoningTokens += c.reasoning_tokens;
      stats.cacheReadTokens += c.cache_read_tokens;
      stats.tokens += c.input_tokens + c.output_tokens + c.reasoning_tokens + c.cache_write_tokens;
      stats.costUsd += c.cost_usd ?? 0;
    }
    stats.activeDays = daily.size;
    const buckets = days === 1 ? hourly : Array.from({ length: days }, (_, index) => {
      const day = new Date(start);
      day.setDate(day.getDate() + index);
      return { label: day.toLocaleDateString(), calls: daily.get(day.toDateString()) ?? 0 };
    });
    return { stats, buckets: rows.length ? buckets : [], breakdown: callBreakdown(rows, activeThreads, true) };
  }
  const day = observedPeriod(1);
  const week = observedPeriod(7);
  const month = observedPeriod(30);
  return {
    periods: { today: day.stats, '7d': week.stats, '30d': month.stats, all: periodStats },
    activity: { today: day.buckets, '7d': week.buckets, '30d': month.buckets, all: month.buckets },
    breakdown: { today: day.breakdown, '7d': week.breakdown, '30d': month.breakdown },
    ...callBreakdown(uniqueCalls, activeThreads, false),
  };
}
