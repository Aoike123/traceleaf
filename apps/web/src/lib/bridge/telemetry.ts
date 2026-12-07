/**
 * Telemetry cost metrics and thread-scoped Overview fixture builder.
 * Enforces Exit Gate #3 (strict output_tokens vs reasoning_tokens separation)
 * and prevents company-wide totals from leaking into session metrics.
 */
import type {
  ContextBreakdown,
  LlmCallTelemetry,
  ModelSpeedFixture,
  TokenRowFixture,
} from '../../contracts/os.ts';
import { dedupeLlmCalls } from './telemetry-history.ts';
import type {
  TauriCostMetrics,
  TauriOverviewFixture,
  TelemetryOverview,
  ThreadSummary,
} from './types.ts';

export function deriveTauriCostMetrics(telemetry: TelemetryOverview): TauriCostMetrics {
  const inputTokens = Math.max(0, telemetry.total_input_tokens);
  // Exit Gate #3: outputTokens and reasoningTokens remain strictly independent fields.
  const outputTokens = Math.max(0, telemetry.total_output_tokens);
  const reasoningTokens = Math.max(0, telemetry.total_reasoning_tokens);
  const cacheReadTokens = Math.max(0, telemetry.total_cache_read_tokens);
  const cacheWriteTokens = Math.max(0, telemetry.total_cache_write_tokens);
  const llmCostUsd = Math.max(0, telemetry.total_llm_cost_usd);
  const mediaCostUsd = Math.max(0, telemetry.total_media_cost_usd);
  const totalCostUsd = Math.max(0, telemetry.total_cost_usd);
  const sessionTokens = inputTokens + outputTokens + reasoningTokens + cacheWriteTokens;

  return {
    liveCostUsd: totalCostUsd,
    llmCostUsd,
    mediaCostUsd,
    callCount: Math.max(0, telemetry.llm_call_count),
    mediaJobCount: Math.max(0, telemetry.media_job_count),
    inputTokens,
    outputTokens,
    reasoningTokens,
    cacheReadTokens,
    cacheWriteTokens,
    sessionTokens,
    sessionCostUsd: totalCostUsd,
    ambiguousMediaJobs: Math.max(0, telemetry.ambiguous_media_jobs),
  };
}

const EMPTY_CONTEXT_BREAKDOWN: ContextBreakdown = {
  context_window: 0,
  total_tokens: 0,
  system_prompt: 0,
  studio_guide: 0,
  studio_state: 0,
  tools_schema: 0,
  skills_sop: 0,
  subagents: 0,
  chat_history: 0,
  tool_results: 0,
};

function buildTokenRowsFromBreakdown(breakdown: ContextBreakdown): TokenRowFixture[] {
  const windowTokens = Math.max(0, breakdown.context_window);
  if (windowTokens === 0) return [];
  const used = Math.max(0, breakdown.total_tokens);
  const free = Math.max(0, windowTokens - used);
  const pct = (n: number) => Number(((Math.max(0, n) / windowTokens) * 100).toFixed(1));
  const systemTokens =
    Math.max(0, breakdown.system_prompt) +
    Math.max(0, breakdown.studio_guide) +
    Math.max(0, breakdown.studio_state);

  return [
    { id: 'user', label: '用户消息', tokens: Math.max(0, breakdown.chat_history), share: pct(breakdown.chat_history), color: 'var(--c-user)', shape: 'dot', group: 0 },
    { id: 'agent', label: '智能体回复', tokens: Math.max(0, breakdown.subagents), share: pct(breakdown.subagents), color: 'var(--c-agent)', shape: 'dot', group: 0 },
    { id: 'tool', label: '工具调用', tokens: Math.max(0, breakdown.tool_results), share: pct(breakdown.tool_results), color: 'var(--c-tool)', shape: 'dot', group: 0 },
    { id: 'system', label: '系统提示词', tokens: systemTokens, share: pct(systemTokens), color: 'var(--c-system)', shape: 'square', group: 1 },
    { id: 'systool', label: '系统工具', tokens: Math.max(0, breakdown.tools_schema), share: pct(breakdown.tools_schema), color: 'var(--c-system)', shape: 'square', group: 1 },
    { id: 'custom', label: '规则与技能', tokens: Math.max(0, breakdown.skills_sop), share: pct(breakdown.skills_sop), color: 'var(--c-custom)', shape: 'square', group: 1 },
    { id: 'free', label: '剩余空间', tokens: free, share: pct(free), color: 'transparent', shape: 'ring', group: 2 },
  ];
}

export function buildTauriOverviewFixture(
  telemetry: TelemetryOverview | null | undefined,
  options?: {
    activeThread?: ThreadSummary | null;
    threadCalls?: LlmCallTelemetry[];
    contextBreakdown?: ContextBreakdown | null;
  },
): TauriOverviewFixture {
  const uniqueCalls = dedupeLlmCalls(options?.threadCalls ?? []);
  const hasSessionFields =
    telemetry != null &&
    (telemetry.session_llm_call_count !== undefined ||
      telemetry.session_input_tokens !== undefined ||
      telemetry.session_output_tokens !== undefined ||
      telemetry.session_reasoning_tokens !== undefined ||
      telemetry.session_cache_read_tokens !== undefined ||
      telemetry.session_cache_write_tokens !== undefined ||
      telemetry.session_cost_usd !== undefined ||
      telemetry.session_llm_cost_usd !== undefined ||
      telemetry.session_media_cost_usd !== undefined);

  let callCount = 0;
  let inputTokens = 0;
  let outputTokens = 0;
  let reasoningTokens = 0;
  let cacheReadTokens = 0;
  let cacheWriteTokens = 0;
  let sessionCostUsd = 0;

  if (hasSessionFields && telemetry) {
    callCount = Math.max(0, telemetry.session_llm_call_count ?? 0);
    inputTokens = Math.max(0, telemetry.session_input_tokens ?? 0);
    outputTokens = Math.max(0, telemetry.session_output_tokens ?? 0);
    reasoningTokens = Math.max(0, telemetry.session_reasoning_tokens ?? 0);
    cacheReadTokens = Math.max(0, telemetry.session_cache_read_tokens ?? 0);
    cacheWriteTokens = Math.max(0, telemetry.session_cache_write_tokens ?? 0);
    sessionCostUsd = Math.max(
      0,
      telemetry.session_cost_usd ??
        (telemetry.session_llm_cost_usd ?? 0) + (telemetry.session_media_cost_usd ?? 0),
    );
  } else if (uniqueCalls.length > 0) {
    callCount = uniqueCalls.length;
    for (const c of uniqueCalls) {
      inputTokens += Math.max(0, c.input_tokens);
      outputTokens += Math.max(0, c.output_tokens);
      reasoningTokens += Math.max(0, c.reasoning_tokens);
      cacheReadTokens += Math.max(0, c.cache_read_tokens);
      cacheWriteTokens += Math.max(0, c.cache_write_tokens);
      sessionCostUsd += Math.max(0, c.cost_usd ?? 0);
    }
  }

  const sessionTokens = inputTokens + outputTokens + reasoningTokens + cacheWriteTokens;

  // Single pass over deduped calls to gather speed samples, TTFT, and per-model aggregates.
  const tpsSamples: number[] = [];
  let tpsSum = 0;
  let maxTps = 1;
  let ttftSumMs = 0;
  let ttftCount = 0;

  const byModel = new Map<
    string,
    {
      calls: number;
      tpsSum: number;
      tpsCount: number;
      ttftSumMs: number;
      ttftCount: number;
      outputTokens: number;
      reasoningTokens: number;
    }
  >();

  for (const c of uniqueCalls) {
    const hasTps =
      typeof c.stream_tok_per_sec === 'number' &&
      Number.isFinite(c.stream_tok_per_sec) &&
      c.stream_tok_per_sec >= 0;
    const hasTtft =
      typeof c.ttft_ms === 'number' && Number.isFinite(c.ttft_ms) && c.ttft_ms >= 0;

    if (hasTps) {
      const tps = c.stream_tok_per_sec!;
      tpsSamples.push(tps);
      tpsSum += tps;
      if (tps > maxTps) maxTps = tps;
    }
    if (hasTtft) {
      ttftSumMs += c.ttft_ms!;
      ttftCount += 1;
    }

    if (typeof c.stream_tok_per_sec !== 'number' && typeof c.ttft_ms !== 'number') {
      continue;
    }
    const entry = byModel.get(c.model) ?? {
      calls: 0,
      tpsSum: 0,
      tpsCount: 0,
      ttftSumMs: 0,
      ttftCount: 0,
      outputTokens: 0,
      reasoningTokens: 0,
    };
    entry.calls += 1;
    entry.outputTokens += Math.max(0, c.output_tokens);
    entry.reasoningTokens += Math.max(0, c.reasoning_tokens);
    if (typeof c.stream_tok_per_sec === 'number' && Number.isFinite(c.stream_tok_per_sec)) {
      entry.tpsSum += c.stream_tok_per_sec;
      entry.tpsCount += 1;
    }
    if (typeof c.ttft_ms === 'number' && Number.isFinite(c.ttft_ms)) {
      entry.ttftSumMs += c.ttft_ms;
      entry.ttftCount += 1;
    }
    byModel.set(c.model, entry);
  }

  const streamTokPerSec = tpsSamples.length > 0 ? tpsSamples[tpsSamples.length - 1]! : 0;
  const avgTokPerSec = tpsSamples.length > 0 ? tpsSum / tpsSamples.length : 0;
  const sortedTps = [...tpsSamples].sort((a, b) => a - b);
  const medianTokPerSec =
    sortedTps.length > 0 ? Math.round(sortedTps[Math.floor(sortedTps.length / 2)]!) : 0;
  const endToEndTokPerSec = avgTokPerSec;
  const ttftSec = ttftCount > 0 ? ttftSumMs / ttftCount / 1000 : 0;
  const cacheHitPct =
    inputTokens + cacheReadTokens > 0
      ? Math.round((cacheReadTokens / (inputTokens + cacheReadTokens)) * 100)
      : 0;

  const trend = tpsSamples
    .slice(-8)
    .map((v) => Math.max(4, Math.min(30, Math.round((v / maxTps) * 28))));

  const modelSpeeds: ModelSpeedFixture[] = Array.from(byModel.entries()).map(([model, agg]) => ({
    id: `ms_${model}`,
    model,
    tokPerSec: agg.tpsCount > 0 ? agg.tpsSum / agg.tpsCount : 0,
    ttftSec: agg.ttftCount > 0 ? agg.ttftSumMs / agg.ttftCount / 1000 : 0,
    calls: agg.calls,
    outputTokens: agg.outputTokens,
    reasoningTokens: agg.reasoningTokens > 0 ? agg.reasoningTokens : null,
  }));

  const contextBreakdown = options?.contextBreakdown ?? EMPTY_CONTEXT_BREAKDOWN;
  const contextWindow = Math.max(0, contextBreakdown.context_window);
  const usedTokens = Math.max(0, contextBreakdown.total_tokens);
  const budgetUsedPct =
    contextWindow > 0 ? Number(((usedTokens / contextWindow) * 100).toFixed(1)) : 0;

  const activeTrack = options?.activeThread?.track;
  const trackModelLabel =
    activeTrack?.track === 'native'
      ? activeTrack.model
      : activeTrack?.track === 'external_cli'
        ? activeTrack.model ?? activeTrack.backend
        : activeTrack?.track === 'adaptive'
          ? activeTrack.model ?? activeTrack.pool_chain[0] ?? '自适应轮转'
          : null;
  const latestCallModel =
    uniqueCalls.length > 0 ? uniqueCalls[uniqueCalls.length - 1]!.model : null;

  return {
    modelLabel: trackModelLabel ?? latestCallModel ?? '暂无活动会话',
    contextWindow,
    usedTokens,
    requestBudget: contextWindow,
    budgetUsedPct,
    callCount,
    streamTokPerSec,
    avgTokPerSec,
    medianTokPerSec,
    endToEndTokPerSec,
    ttftSec,
    cacheHitPct,
    trend,
    sessionTokens,
    sessionCostUsd,
    weeklyQuotaPct: 0,
    inputTokens,
    outputTokens,
    reasoningTokens,
    cacheReadTokens,
    tokenRows: buildTokenRowsFromBreakdown(contextBreakdown),
    modelSpeeds,
    contextBreakdown,
  };
}
