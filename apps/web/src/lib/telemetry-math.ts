import type { ContextBreakdown, LlmCallTelemetry, MediaJobTelemetry, StudioId } from '../contracts/os.ts';

export type ContextDotSegmentKey =
  | 'system_prompt'
  | 'studio_guide'
  | 'studio_state'
  | 'tools_schema'
  | 'skills_sop'
  | 'subagents'
  | 'chat_history'
  | 'tool_results'
  | 'free';

export interface ContextDotSegment {
  key: ContextDotSegmentKey;
  label: string;
  tokens: number;
  dots: number;
  color: string;
}

const CONTEXT_META: Array<{
  key: Exclude<ContextDotSegmentKey, 'free'>;
  label: string;
  color: string;
}> = [
  { key: 'system_prompt', label: '系统提示', color: 'var(--t-system)' },
  { key: 'studio_guide', label: '工作室指南', color: 'var(--dim)' },
  { key: 'studio_state', label: '工作区状态', color: 'var(--ok)' },
  { key: 'tools_schema', label: '工具 Schema', color: 'var(--t-custom)' },
  { key: 'skills_sop', label: 'SOP / 做法', color: 'var(--t-tool)' },
  { key: 'subagents', label: '子员工', color: 'var(--t-agent)' },
  { key: 'chat_history', label: '对话历史', color: 'var(--accent)' },
  { key: 'tool_results', label: '工具结果', color: 'var(--crit)' },
];

/**
 * Largest-remainder 100-dot allocation ported from agy-lens context breakdown.
 * Always sums strictly to `totalDots` (100).
 */
export function allocateContextDots(
  breakdown: ContextBreakdown,
  totalDots = 100,
): ContextDotSegment[] {
  const windowTokens = Math.max(0, breakdown.context_window);
  if (windowTokens === 0) {
    return [
      ...CONTEXT_META.map((m) => ({ ...m, tokens: 0, dots: 0 })),
      {
        key: 'free',
        label: '空闲窗口',
        tokens: 0,
        dots: totalDots,
        color: 'var(--empty)',
      },
    ];
  }

  const usedEntries = CONTEXT_META.map((meta) => ({
    ...meta,
    tokens: Math.max(0, breakdown[meta.key]),
  }));
  const usedSum = usedEntries.reduce((acc, item) => acc + item.tokens, 0);
  const denom = Math.max(windowTokens, usedSum);
  const freeTokens = Math.max(0, denom - usedSum);

  const allEntries: Array<{ key: ContextDotSegmentKey; label: string; color: string; tokens: number }> = [
    ...usedEntries,
    {
      key: 'free',
      label: '空闲窗口',
      color: 'var(--empty)',
      tokens: freeTokens,
    },
  ];

  const exact = allEntries.map((entry, idx) => {
    const raw = (entry.tokens / denom) * totalDots;
    const floorVal = Math.floor(raw);
    return {
      idx,
      entry,
      floorVal,
      remainder: raw - floorVal,
    };
  });

  const dots = exact.map((x) => x.floorVal);
  for (let i = 0; i < allEntries.length; i += 1) {
    if (allEntries[i].tokens > 0 && dots[i] === 0) {
      dots[i] = 1;
    }
  }

  let currentTotal = dots.reduce((acc, v) => acc + v, 0);
  while (currentTotal > totalDots) {
    let donorIdx = -1;
    let maxVal = 1;
    for (let i = allEntries.length - 1; i >= 0; i -= 1) {
      if (dots[i] > maxVal) {
        maxVal = dots[i];
        donorIdx = i;
      }
    }
    if (donorIdx < 0) break;
    dots[donorIdx] -= 1;
    currentTotal -= 1;
  }

  let remaining = totalDots - currentTotal;
  const byRemainder = [...exact].sort((a, b) => b.remainder - a.remainder);
  for (let i = 0; i < byRemainder.length && remaining > 0; i += 1) {
    if (byRemainder[i].entry.tokens > 0) {
      dots[byRemainder[i].idx] += 1;
      remaining -= 1;
    }
  }
  if (remaining > 0) {
    dots[allEntries.length - 1] += remaining;
  }

  return exact.map((item, i) => ({
    key: item.entry.key,
    label: item.entry.label,
    color: item.entry.color,
    tokens: item.entry.tokens,
    dots: dots[i],
  }));
}

export function allocateQuotaDots(remainingFraction: number, totalDots = 20): number {
  if (!Number.isFinite(remainingFraction) || totalDots <= 0) return 0;
  const clamped = Math.max(0, Math.min(1, remainingFraction));
  if (clamped <= 0) return 0;
  return Math.max(1, Math.round(clamped * totalDots));
}

/**
 * Formats timecode per DESIGN.md:
 * - `< 1h` -> `MM:SS.d`
 * - `>= 1h` or `forceSmpte` -> `HH:MM:SS:FF`
 */
export function formatTimecode(seconds: number, fps = 30, forceSmpte = false): string {
  const safeSec = Math.max(0, Number.isFinite(seconds) ? seconds : 0);
  if (safeSec >= 3600 || forceSmpte) {
    const totalFrames = Math.floor(safeSec * Math.max(1, fps));
    const safeFps = Math.max(1, Math.round(fps));
    const ff = totalFrames % safeFps;
    const totalWholeSec = Math.floor(totalFrames / safeFps);
    const ss = totalWholeSec % 60;
    const mm = Math.floor(totalWholeSec / 60) % 60;
    const hh = Math.floor(totalWholeSec / 3600);
    return [hh, mm, ss, ff].map((n) => String(n).padStart(2, '0')).join(':');
  }
  const tenthsTotal = Math.floor(safeSec * 10 + 1e-6);
  const d = tenthsTotal % 10;
  const totalWholeSec = Math.floor(tenthsTotal / 10);
  const ss = totalWholeSec % 60;
  const mm = Math.floor(totalWholeSec / 60);
  return `${String(mm).padStart(2, '0')}:${String(ss).padStart(2, '0')}.${d}`;
}

export function formatUsd(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value)) return '—';
  if (Math.abs(value) < 1 && value !== 0) {
    return `$${value.toFixed(4)}`;
  }
  return `$${value.toFixed(2)}`;
}

export type TimeRangeFilter = 'today' | '7d' | '30d' | 'all';

export interface AttributionBucket {
  id: string;
  studio_id?: StudioId;
  workspace_id?: string;
  llm_cost_usd: number;
  media_cost_usd: number;
  total_cost_usd: number;
  input_tokens: number;
  cache_read_tokens: number;
  output_tokens: number;
  reasoning_tokens: number;
  call_count: number;
  media_job_count: number;
}

export interface CostAttributionSummary {
  company: AttributionBucket;
  byStudio: AttributionBucket[];
  byWorkspace: AttributionBucket[];
  byDeliverable: AttributionBucket[];
  median_ttft_ms: number | null;
  avg_tok_per_sec: number | null;
}

function emptyBucket(id: string): AttributionBucket {
  return {
    id,
    llm_cost_usd: 0,
    media_cost_usd: 0,
    total_cost_usd: 0,
    input_tokens: 0,
    cache_read_tokens: 0,
    output_tokens: 0,
    reasoning_tokens: 0,
    call_count: 0,
    media_job_count: 0,
  };
}

function addLlmToBucket(bucket: AttributionBucket, call: LlmCallTelemetry): void {
  const cost = call.cost_usd ?? 0;
  bucket.llm_cost_usd += cost;
  bucket.total_cost_usd += cost;
  bucket.input_tokens += call.input_tokens;
  bucket.cache_read_tokens += call.cache_read_tokens;
  // Exit Gate #3: output_tokens and reasoning_tokens are strictly separated and never merged.
  bucket.output_tokens += call.output_tokens;
  bucket.reasoning_tokens += call.reasoning_tokens;
  bucket.call_count += 1;
}

function addMediaToBucket(bucket: AttributionBucket, job: MediaJobTelemetry): void {
  const cost = job.cost_usd ?? 0;
  bucket.media_cost_usd += cost;
  bucket.total_cost_usd += cost;
  bucket.media_job_count += 1;
}

function cutoffForRange(range: TimeRangeFilter, nowMs: number): number {
  switch (range) {
    case 'today':
      return nowMs - 24 * 3600 * 1000;
    case '7d':
      return nowMs - 7 * 24 * 3600 * 1000;
    case '30d':
      return nowMs - 30 * 24 * 3600 * 1000;
    case 'all':
      return 0;
  }
}

export function summarizeCostAttribution(
  llmCalls: LlmCallTelemetry[],
  mediaJobs: MediaJobTelemetry[],
  range: TimeRangeFilter = 'all',
  nowMs = Date.now(),
): CostAttributionSummary {
  const cutoff = cutoffForRange(range, nowMs);
  const seenDedupe = new Set<string>();
  const company = emptyBucket('company');
  const studioMap = new Map<string, AttributionBucket>();
  const wsMap = new Map<string, AttributionBucket>();
  const delivMap = new Map<string, AttributionBucket>();

  const ttfts: number[] = [];
  const tpsList: number[] = [];

  for (const call of llmCalls) {
    if (call.created_at_ms < cutoff) continue;
    if (seenDedupe.has(call.dedupe_key)) continue;
    seenDedupe.add(call.dedupe_key);

    addLlmToBucket(company, call);

    const studioBucket = studioMap.get(call.studio_id) ?? {
      ...emptyBucket(call.studio_id),
      studio_id: call.studio_id,
    };
    addLlmToBucket(studioBucket, call);
    studioMap.set(call.studio_id, studioBucket);

    const wsBucket = wsMap.get(call.workspace_id) ?? {
      ...emptyBucket(call.workspace_id),
      studio_id: call.studio_id,
      workspace_id: call.workspace_id,
    };
    addLlmToBucket(wsBucket, call);
    wsMap.set(call.workspace_id, wsBucket);

    const delivId = call.deliverable_id ?? '(未绑定交付物)';
    const delivBucket = delivMap.get(delivId) ?? {
      ...emptyBucket(delivId),
      studio_id: call.studio_id,
      workspace_id: call.workspace_id,
    };
    addLlmToBucket(delivBucket, call);
    delivMap.set(delivId, delivBucket);

    if (typeof call.ttft_ms === 'number') ttfts.push(call.ttft_ms);
    if (typeof call.stream_tok_per_sec === 'number') tpsList.push(call.stream_tok_per_sec);
  }

  for (const job of mediaJobs) {
    if (job.created_at_ms < cutoff) continue;
    addMediaToBucket(company, job);

    const studioBucket = studioMap.get(job.studio_id) ?? {
      ...emptyBucket(job.studio_id),
      studio_id: job.studio_id,
    };
    addMediaToBucket(studioBucket, job);
    studioMap.set(job.studio_id, studioBucket);

    const wsBucket = wsMap.get(job.workspace_id) ?? {
      ...emptyBucket(job.workspace_id),
      studio_id: job.studio_id,
      workspace_id: job.workspace_id,
    };
    addMediaToBucket(wsBucket, job);
    wsMap.set(job.workspace_id, wsBucket);

    const delivId = job.deliverable_id ?? '(未绑定交付物)';
    const delivBucket = delivMap.get(delivId) ?? {
      ...emptyBucket(delivId),
      studio_id: job.studio_id,
      workspace_id: job.workspace_id,
    };
    addMediaToBucket(delivBucket, job);
    delivMap.set(delivId, delivBucket);
  }

  ttfts.sort((a, b) => a - b);
  const median_ttft_ms =
    ttfts.length === 0 ? null : ttfts[Math.floor(ttfts.length / 2)];
  const avg_tok_per_sec =
    tpsList.length === 0
      ? null
      : tpsList.reduce((acc, v) => acc + v, 0) / tpsList.length;

  return {
    company,
    byStudio: Array.from(studioMap.values()).sort((a, b) => b.total_cost_usd - a.total_cost_usd),
    byWorkspace: Array.from(wsMap.values()).sort((a, b) => b.total_cost_usd - a.total_cost_usd),
    byDeliverable: Array.from(delivMap.values()).sort((a, b) => b.total_cost_usd - a.total_cost_usd),
    median_ttft_ms,
    avg_tok_per_sec,
  };
}
