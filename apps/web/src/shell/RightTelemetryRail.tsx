import { useEffect, useMemo, useRef, useState } from 'react';
import type { ContextBreakdown, PlaybookRun, ProfileTierId, ResolvedRoleBinding } from '../contracts/os.ts';
import { SOURCE_NAMES, TIER_NAMES } from '../lib/playbook-resolver.ts';
import { useBridgeAction } from '../lib/use-playbooks.ts';
import type { TauriHistoryFixture, TauriOverviewFixture } from '../lib/bridge.ts';
import { allocateContextDots, allocateQuotaDots } from '../lib/telemetry-math.ts';
import type {
  CycleRangeId,
  HistoryFixture,
  HistoryPeriodId,
  HistoryViewId,
  LiveScopeId,
  LiveSessionFixture,
  LiveSourceId,
  OverviewFixture,
  QuotaFixture,
  RightTabId,
  SpaceId,
  VideoCanvasNode,
  WorkspaceFixtures,
} from '../lib/workspace-fixtures.ts';
import type { ComposerQueueItem } from './Composer.tsx';
import {
  BackArrowIcon,
  CheckIcon,
  ChevronIcon,
  CloseIcon,
  CopyIcon,
  ExternalIcon,
  RefreshIcon,
  SendArrowIcon,
} from './Icons.tsx';

/* ------------------------------------------------------------------ */
/* helpers                                                             */
/* ------------------------------------------------------------------ */

export function formatCompact(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
  return String(value);
}

function quotaRampColor(remainingFraction: number): string {
  if (remainingFraction >= 0.7) return '#38c27c';
  if (remainingFraction >= 0.4) return '#f9ab00';
  if (remainingFraction >= 0.2) return '#f58434';
  return '#f25f5c';
}

const DOT_COLOR_BY_KEY: Record<string, string> = {
  system_prompt: 'var(--c-system)',
  studio_guide: 'var(--c-system)',
  studio_state: 'var(--c-system)',
  tools_schema: 'var(--c-system)',
  skills_sop: 'var(--c-custom)',
  subagents: 'var(--c-agent)',
  chat_history: 'var(--c-user)',
  tool_results: 'var(--c-tool)',
  free: 'var(--empty)',
};

/** Display order mirrors the agy-lens overview screenshot: system → user → agent → tool → custom → free. */
const DOT_DISPLAY_ORDER = [
  'system_prompt',
  'chat_history',
  'subagents',
  'tool_results',
  'skills_sop',
  'free',
] as const;

export interface AssistantMessage {
  id: string;
  role: 'user' | 'assistant';
  text: string;
}

/* ------------------------------------------------------------------ */
/* Overview                                                            */
/* ------------------------------------------------------------------ */

interface OverviewPaneProps {
  fixture: OverviewFixture | TauriOverviewFixture;
  isTauriMode?: boolean;
}

function OverviewPane({ fixture, isTauriMode }: OverviewPaneProps) {
  const [copied, setCopied] = useState(false);
  const [copyNote, setCopyNote] = useState<string | null>(null);
  const copyTimer = useRef<number | null>(null);

  const explicitBreakdown =
    'contextBreakdown' in fixture ? fixture.contextBreakdown : undefined;

  const breakdown: ContextBreakdown = useMemo(() => {
    if (explicitBreakdown) return explicitBreakdown;
    if (isTauriMode) {
      return {
        context_window: fixture.contextWindow,
        total_tokens: fixture.usedTokens,
        system_prompt: 0,
        studio_guide: 0,
        studio_state: 0,
        tools_schema: 0,
        skills_sop: 0,
        subagents: 0,
        chat_history: 0,
        tool_results: 0,
      };
    }
    return {
      context_window: fixture.contextWindow,
      total_tokens: fixture.usedTokens,
      system_prompt: 2_400,
      studio_guide: 0,
      studio_state: 0,
      tools_schema: 2_800,
      skills_sop: 9_200,
      subagents: 40_200,
      chat_history: 14_300,
      tool_results: 75_200,
    };
  }, [explicitBreakdown, isTauriMode, fixture.contextWindow, fixture.usedTokens]);

  // Exit Gate #4: the 100-dot matrix always sums to exactly 100 via allocateContextDots.
  const dotSegments = useMemo(() => allocateContextDots(breakdown, 100), [breakdown]);

  const dots = useMemo(() => {
    const byKey = new Map(dotSegments.map((s) => [s.key, s]));
    const ordered: Array<{ key: string; color: string }> = [];
    for (const key of DOT_DISPLAY_ORDER) {
      const seg = byKey.get(key);
      if (!seg) continue;
      for (let i = 0; i < seg.dots; i += 1) {
        ordered.push({ key: seg.key, color: DOT_COLOR_BY_KEY[seg.key] ?? 'var(--empty)' });
      }
    }
    return ordered;
  }, [dotSegments]);

  const usedPct =
    fixture.contextWindow > 0 ? (fixture.usedTokens / fixture.contextWindow) * 100 : 0;

  const handleCopy = async () => {
    const text = `${fixture.modelLabel} · ${formatCompact(fixture.usedTokens)} / ${formatCompact(
      fixture.contextWindow,
    )} tokens (${usedPct.toFixed(1)}%)`;
    let ok = true;
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      try {
        const ta = document.createElement('textarea');
        ta.value = text;
        ta.style.position = 'fixed';
        ta.style.opacity = '0';
        document.body.appendChild(ta);
        ta.select();
        document.execCommand('copy');
        document.body.removeChild(ta);
      } catch {
        ok = false;
      }
    }
    setCopied(ok);
    setCopyNote(ok ? '已复制到剪贴板' : '复制失败');
    if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    copyTimer.current = window.setTimeout(() => {
      setCopied(false);
      setCopyNote(null);
    }, 1600);
  };

  useEffect(
    () => () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    },
    [],
  );

  const groups = [0, 1, 2] as const;

  return (
    <>
      <section className="lens-sec is-first">
        <div className="top-model">
          <span className="model-name">
            <span className="live-dot" aria-hidden="true" />
            <span>{fixture.modelLabel}</span>
          </span>
          <button
            type="button"
            className="btn-xs"
            style={{ height: 22, padding: '0 8px', borderRadius: 6 }}
            onClick={handleCopy}
          >
            {copied ? <CheckIcon /> : <CopyIcon />}
            <span>{copied ? '已复制' : '复制文本'}</span>
          </button>
        </div>
        {copyNote && (
          <div className="lbl" role="status" aria-live="polite" style={{ marginBottom: 2 }}>
            {copyNote}
          </div>
        )}
        <div className="usage-row">
          <span className="big num">{formatCompact(fixture.usedTokens)}</span>
          <span className="of num">/ {formatCompact(fixture.contextWindow)} tokens</span>
          <span className="pct num">{usedPct.toFixed(1)}%</span>
        </div>
        <div className="budget-line num">
          请求预算 {formatCompact(fixture.requestBudget)}，已用 {fixture.budgetUsedPct}%
        </div>
        <div className="dot-grid-100" role="img" aria-label="上下文 100 点矩阵">
          {dots.map((dot, i) => (
            <i
              className="dot"
              key={`${dot.key}-${i}`}
              style={dot.key === 'free' ? undefined : { background: dot.color }}
            />
          ))}
        </div>
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span>输出速度</span>
          <span className="num">{fixture.callCount} 次调用</span>
        </div>
        <div className="speed-head">
          <div>
            <div className="lbl">流式速度</div>
            <div className="fig num">
              {fixture.streamTokPerSec.toFixed(1)}
              <span className="unit">tok/s</span>
            </div>
            <div className="lbl num">均值 {fixture.avgTokPerSec.toFixed(1)} tok/s</div>
          </div>
          <div className="trend">
            <div className="bars" aria-hidden="true">
              {fixture.trend.map((h, i) => (
                <i
                  key={i}
                  className={`sbar ${i === fixture.trend.length - 1 ? 'last' : ''}`}
                  style={{ height: `${h}px` }}
                />
              ))}
            </div>
            <div className="lbl mono">中位数 {fixture.medianTokPerSec} tok/s</div>
          </div>
        </div>
        <div className="stats-3">
          <div>
            <div className="lbl">端到端</div>
            <div className="v num">
              {fixture.endToEndTokPerSec.toFixed(1)}
              <span className="unit">tok/s</span>
            </div>
          </div>
          <div>
            <div className="lbl">首字延迟</div>
            <div className="v num">{fixture.ttftSec.toFixed(2)}s</div>
          </div>
          <div>
            <div className="lbl">缓存命中</div>
            <div className="v num">{fixture.cacheHitPct}%</div>
          </div>
        </div>
        <div className="spd-list">
          {isTauriMode && fixture.modelSpeeds.length === 0 && (
            <div className="dim" style={{ fontSize: 11, padding: '6px 0' }}>
              暂无实时流式采样
            </div>
          )}
          {fixture.modelSpeeds.map((m) => (
            <details className="spd-item" key={m.id}>
              <summary className="spd-sum">
                <ChevronIcon />
                <span className="ellipsis">{m.model}</span>
                <span className="rv num">
                  <b>{m.tokPerSec.toFixed(1)}</b> tok/s
                </span>
                <span className="spd-sub num">
                  首字延迟 {m.ttftSec.toFixed(2)}s · {m.calls} 次调用
                </span>
              </summary>
              <div className="spd-detail num">
                正文 Output {m.outputTokens.toLocaleString()} ·{' '}
                {m.reasoningTokens == null
                  ? '无独立思考令牌'
                  : `思考 Reasoning ${m.reasoningTokens.toLocaleString()}`}
              </div>
            </details>
          ))}
        </div>
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span>本会话累计</span>
          <span className="num">{fixture.callCount} 次调用</span>
        </div>
        <div className="session-head">
          <div>
            <div className="fig num">
              {formatCompact(fixture.sessionTokens)}
              <span className="unit">tokens</span>
            </div>
            <div className="lbl">不含缓存读取</div>
          </div>
          <div className="session-right">
            <div className="session-cost num">${fixture.sessionCostUsd.toFixed(2)}</div>
            <div className="lbl num">≈ 周额度 {fixture.weeklyQuotaPct}%</div>
          </div>
        </div>
        <div className="stats-3">
          <div>
            <div className="lbl">输入</div>
            <div className="v num">{formatCompact(fixture.inputTokens)}</div>
          </div>
          <div>
            <div className="lbl">输出（正文/思考）</div>
            <div className="v num">
              {formatCompact(fixture.outputTokens)}{' '}
              <span className="dim">/ {formatCompact(fixture.reasoningTokens)}</span>
            </div>
          </div>
          <div>
            <div className="lbl">缓存读取</div>
            <div className="v num">{formatCompact(fixture.cacheReadTokens)}</div>
          </div>
        </div>
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span>Token 用量</span>
          <span className="num">{usedPct.toFixed(1)}%</span>
        </div>
        {isTauriMode && fixture.tokenRows.length === 0 && (
          <div className="dim" style={{ fontSize: 11, padding: '4px 0' }}>
            暂无上下文采样
          </div>
        )}
        {groups.map((g) => {
          const rows = fixture.tokenRows.filter((r) => r.group === g);
          if (rows.length === 0) return null;
          return (
            <div className="tok-group" key={g}>
              {rows.map((row) => (
                <div className="tok-row" key={row.id}>
                  <i
                    className={`mark ${row.shape === 'square' ? 'sq' : ''} ${
                      row.shape === 'ring' ? 'free' : ''
                    }`}
                    style={row.shape === 'ring' ? undefined : { background: row.color }}
                  />
                  <span>{row.label}</span>
                  <span className="tok num">{formatCompact(row.tokens)}</span>
                  <span className="p num">{row.share.toFixed(1)}%</span>
                </div>
              ))}
            </div>
          );
        })}
      </section>
    </>
  );
}

/* ------------------------------------------------------------------ */
/* Quota                                                               */
/* ------------------------------------------------------------------ */

interface QuotaPaneProps {
  fixture: QuotaFixture;
  accountId: string;
  autoWake: Record<string, boolean>;
  cycleRange: CycleRangeId;
  drillColumnId: string | null;
  ctxExpanded: boolean;
  onSelectAccount: (id: string) => void;
  onToggleWake: (poolId: string) => void;
  onChangeRange: (range: CycleRangeId) => void;
  onDrill: (columnId: string | null) => void;
  onToggleCtx: () => void;
}

function QuotaPane({
  fixture,
  accountId,
  autoWake,
  cycleRange,
  drillColumnId,
  ctxExpanded,
  onSelectAccount,
  onToggleWake,
  onChangeRange,
  onDrill,
  onToggleCtx,
}: QuotaPaneProps) {
  const account = fixture.accounts.find((a) => a.id === accountId) ?? fixture.accounts[0];
  const range = fixture.ranges[cycleRange];
  const drill = drillColumnId ? range.drills[drillColumnId] ?? null : null;

  return (
    <>
      <section className="lens-sec is-first">
        <div className="scheme-pills">
          {fixture.accounts.map((a) => (
            <button
              key={a.id}
              type="button"
              className="scheme-pill"
              aria-selected={a.id === account.id}
              onClick={() => onSelectAccount(a.id)}
            >
              <span className={`sdot is-${a.dot}`} aria-hidden="true" />
              {a.label}
            </button>
          ))}
        </div>
        <div className="dim" style={{ fontSize: 11, marginBottom: 8 }}>
          {account.plan}
        </div>

        {account.pools.map((pool, poolIdx) => (
          <div
            key={pool.id}
            style={
              poolIdx === 0
                ? undefined
                : { marginTop: 10, paddingTop: 10, borderTop: '1px solid var(--line)' }
            }
          >
            <div className="pool-head">
              <span className="pool-label">{pool.label}</span>
              <button
                type="button"
                className="wake-toggle"
                onClick={() => onToggleWake(pool.id)}
                aria-pressed={!!autoWake[pool.id]}
              >
                自动唤醒
                <span
                  className="switch-track"
                  role="switch"
                  aria-checked={!!autoWake[pool.id]}
                  aria-label={`${pool.label} 自动唤醒`}
                />
              </button>
            </div>
            {pool.limits.map((limit) => {
              const lit = allocateQuotaDots(limit.remainingFraction, 20);
              const color = quotaRampColor(limit.remainingFraction);
              return (
                <div className="limit" key={limit.id}>
                  <div className="limit-head">
                    <span>{limit.label}</span>
                    <span className="num">{limit.resetsIn}</span>
                  </div>
                  <div className="limit-body">
                    <div className="meter" role="img" aria-label={limit.label}>
                      {Array.from({ length: 20 }, (_, i) => (
                        <i key={i} style={i < lit ? { background: color } : undefined} />
                      ))}
                    </div>
                    <div
                      className="limit-pct num"
                      style={
                        limit.remainingFraction < 0.5 ? { color: 'var(--warn)' } : undefined
                      }
                    >
                      {Math.round(limit.remainingFraction * 100)}%
                      <span className="lbl">剩余</span>
                    </div>
                  </div>
                  {limit.spentUsd != null && (
                    <div className="wbudget-val num">
                      <span>本周期已花 ${limit.spentUsd.toFixed(2)}</span>
                      <span>
                        满额约 ${limit.fullValueUsd?.toFixed(2)}{' '}
                        <span className={`wdelta ${limit.deltaTone ?? 'ok'}`}>
                          {limit.deltaPct! > 0 ? '+' : ''}
                          {limit.deltaPct}%
                        </span>
                      </span>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        ))}
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span style={{ color: 'var(--fg)', fontWeight: 500 }}>历史周期估值</span>
          <div className="period-bar">
            {(
              [
                ['month', '本月'],
                ['quarter', '三个月'],
                ['all', '全部'],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                className="pill"
                aria-selected={cycleRange === id}
                onClick={() => onChangeRange(id)}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
        <div className="wbudget-val num" style={{ marginTop: 0 }}>
          <span>● Codex / Gemini · 峰值 ${range.peakUsd.toFixed(2)}</span>
          <span>
            当前 <strong style={{ color: 'var(--fg)' }}>${range.currentUsd.toFixed(2)}</strong>{' '}
            <span className={`wdelta ${range.deltaTone}`}>
              {range.deltaPct > 0 ? '+' : ''}
              {range.deltaPct}%
            </span>
          </span>
        </div>

        {!drill ? (
          <div>
            <div className="cy-chart">
              <div className="cy-x">
                {range.columns.map((col) => (
                  <span key={col.id} style={{ textAlign: 'center' }}>
                    {col.label ?? ''}
                  </span>
                ))}
              </div>
              <div className="cy-y">
                {fixture.yAxis.map((t) => (
                  <span key={t}>{t}</span>
                ))}
              </div>
              <div className="cy-cols">
                {range.columns.map((col) =>
                  col.clickable ? (
                    <button
                      type="button"
                      className="cbar"
                      key={col.id}
                      title={`点击查看 ${col.label} 段级下钻`}
                      onClick={() => onDrill(col.id)}
                    >
                      {col.cells.map((c, i) => (
                        <i className="cell" key={i} style={c ? { background: c } : undefined} />
                      ))}
                    </button>
                  ) : (
                    <div className="cbar ghost" key={col.id}>
                      {col.cells.map((c, i) => (
                        <i className="cell" key={i} style={c ? { background: c } : undefined} />
                      ))}
                    </div>
                  ),
                )}
              </div>
            </div>
            <div className="wbudget-val" style={{ marginTop: 6 }}>
              <span className="dim">点击活跃列查看段级下钻</span>
              <span className="dim">■ 缩水 · ■ 增长</span>
            </div>
          </div>
        ) : (
          <div className="cy-drill">
            <div
              style={{
                display: 'flex',
                justifyContent: 'space-between',
                alignItems: 'center',
                marginTop: 6,
                fontSize: 11,
              }}
            >
              <button
                type="button"
                className="btn-xs"
                style={{ height: 20, padding: '0 7px' }}
                onClick={() => onDrill(null)}
              >
                <BackArrowIcon />
                <span>返回 · {drill.dateLabel} 分段</span>
              </button>
              <span className="dim num">
                均值 ${drill.meanUsd.toFixed(2)} · 基线 ${drill.baselineUsd.toFixed(2)}
              </span>
            </div>
            <div className="seg-plot">
              <div className="seg-ref" />
              {drill.segments.map((seg) => (
                <div
                  key={seg.id}
                  className={`seg-bar ${seg.surge ? 'is-surge' : ''}`}
                  style={{ height: `${seg.heightPx}px` }}
                />
              ))}
            </div>
            <div className="seg-foot num">
              <span>
                {drill.window} · 尖峰 {drill.surgeFactor}
              </span>
              <span>
                已花 ${drill.spentUsd.toFixed(2)} · 用量 {drill.usagePct}%
              </span>
            </div>
          </div>
        )}

        <div className="cy-quota">
          <div className="cy-q-grid num">
            <div>
              <div className="lbl">已用 / 总可用</div>
              <div style={{ fontSize: 12, fontWeight: 600 }}>
                {fixture.summary.usedPct}%{' '}
                <span className="dim" style={{ fontWeight: 400 }}>
                  / {fixture.summary.totalPct}%
                </span>
              </div>
            </div>
            <div>
              <div className="lbl">本周期剩余</div>
              <div style={{ fontSize: 12, fontWeight: 600 }}>{fixture.summary.remainingPct}%</div>
            </div>
            <div>
              <div className="lbl">往期未用</div>
              <div style={{ fontSize: 12, fontWeight: 600 }}>{fixture.summary.pastUnusedPct}%</div>
            </div>
          </div>
          <div className="cy-q-bar">
            {fixture.summary.barSegments.map((s, i) => (
              <span key={i} style={{ width: `${s.widthPct}%`, background: s.color }} />
            ))}
          </div>
        </div>
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span style={{ color: 'var(--fg)', fontWeight: 500 }}>静态注入预算</span>
          <span className="num">Codex</span>
        </div>
        <div className="ctx-card">
          <button
            type="button"
            className="ctx-card-summary"
            onClick={onToggleCtx}
            aria-expanded={ctxExpanded}
          >
            <span className="num" style={{ fontSize: 15, fontWeight: 600 }}>
              {formatCompact(fixture.staticBudget.tokens)}{' '}
              <span className="dim" style={{ fontSize: 11, fontWeight: 400 }}>
                tok 已注入
              </span>
            </span>
            <span className="dim num" style={{ fontSize: 11 }}>
              {fixture.staticBudget.tools}
            </span>
          </button>
          <div className="ctx-bar">
            {fixture.staticBudget.segments.map((s, i) => (
              <span key={i} style={{ width: `${s.widthPct}%`, background: s.color }} />
            ))}
          </div>
          {ctxExpanded && (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 3 }}>
              {fixture.staticBudget.breakdown.map((b) => (
                <div className="tok-row" key={b.label} style={{ height: 20 }}>
                  <i className="mark sq" style={{ background: b.color }} />
                  <span>{b.label}</span>
                  <span className="tok num">{formatCompact(b.tokens)}</span>
                  <span className="p num">
                    {((b.tokens / fixture.staticBudget.tokens) * 100).toFixed(0)}%
                  </span>
                </div>
              ))}
            </div>
          )}
        </div>
      </section>
    </>
  );
}

/* ------------------------------------------------------------------ */
/* History                                                             */
/* ------------------------------------------------------------------ */

interface HistoryPaneProps {
  fixture: HistoryFixture | TauriHistoryFixture;
  isTauriMode?: boolean;
  view: HistoryViewId;
  period: HistoryPeriodId;
  priceSynced: boolean;
  onChangeView: (v: HistoryViewId) => void;
  onChangePeriod: (p: HistoryPeriodId) => void;
  onSyncPrice: () => void;
}

function HistoryPane({
  fixture,
  isTauriMode,
  view,
  period,
  priceSynced,
  onChangeView,
  onChangePeriod,
  onSyncPrice,
}: HistoryPaneProps) {
  const stats = fixture.periods[period];

  return (
    <>
      <section className="lens-sec is-first">
        <div className="seg">
          {(
            [
              ['totals', '按总量'],
              ['sessions', '按会话'],
              ['list', '会话列表'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              className="seg-btn"
              aria-selected={view === id}
              onClick={() => onChangeView(id)}
            >
              {label}
            </button>
          ))}
        </div>
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            marginTop: 10,
          }}
        >
          <div className="period-bar">
            {(
              [
                ['today', '今天'],
                ['7d', '7 天'],
                ['30d', '30 天'],
                ['all', '全部'],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                className="pill"
                aria-selected={period === id}
                onClick={() => onChangePeriod(id)}
              >
                {label}
              </button>
            ))}
          </div>
          <button
            type="button"
            className="quiet-btn"
            style={{ fontSize: 11 }}
            onClick={onSyncPrice}
          >
            {priceSynced ? '官网价已同步' : '同步官网价'}
          </button>
        </div>

        <div style={{ marginTop: 12 }}>
          <div className="fig num" style={{ fontSize: 30, lineHeight: '34px' }}>
            {formatCompact(stats.tokens)}
            <span className="unit">tokens</span>
          </div>
          <div className="lbl" style={{ marginTop: 3 }}>
            不含缓存读取 · {stats.conversations} 个对话
          </div>
        </div>
        <div className="stats-3" style={{ marginTop: 12 }}>
          <div>
            <div className="lbl">输入</div>
            <div className="v num">{formatCompact(stats.inputTokens)}</div>
          </div>
          <div>
            <div className="lbl">输出正文</div>
            <div className="v num">{formatCompact(stats.outputTokens)}</div>
          </div>
          <div>
            <div className="lbl">思考</div>
            <div className="v num">{formatCompact(stats.reasoningTokens)}</div>
          </div>
          <div>
            <div className="lbl">缓存读取</div>
            <div className="v num">{formatCompact(stats.cacheReadTokens)}</div>
          </div>
          <div>
            <div className="lbl">调用</div>
            <div className="v num">{stats.calls.toLocaleString()}</div>
          </div>
          <div>
            <div className="lbl">{isTauriMode ? '累计费用' : '估算费用'}</div>
            <div className="v num">${stats.costUsd.toFixed(2)}</div>
          </div>
        </div>
        <div
          className="num"
          style={{
            marginTop: 10,
            paddingTop: 8,
            borderTop: '1px solid var(--line)',
            display: 'flex',
            justifyContent: 'space-between',
            fontSize: 11.5,
            color: 'var(--dim)',
          }}
        >
          <span>各池周额度</span>
          <span>
            {stats.poolQuota.length === 0 ? (
              <span>暂无周期数据</span>
            ) : (
              stats.poolQuota.map((p, i) => (
                <span key={p.label}>
                  {i > 0 && ' · '}
                  <strong style={{ color: 'var(--fg)' }}>
                    {p.label} ≈ {p.pct}%
                  </strong>
                </span>
              ))
            )}
          </span>
        </div>
      </section>

      {view === 'list' ? (
        <section className="lens-sec">
          <div className="lens-h2">
            <span>会话列表</span>
            <span className="num">{fixture.sessionList.length} 项</span>
          </div>
          <ul className="session-list">
            {isTauriMode && fixture.sessionList.length === 0 && (
              <li className="session-item">
                <div className="session-row" style={{ cursor: 'default' }}>
                  <span className="dim">暂无会话记录</span>
                </div>
              </li>
            )}
            {fixture.sessionList.map((s) => (
              <li className="session-item" key={s.id}>
                <div className="session-row" style={{ cursor: 'default' }}>
                  <div className="session-content">
                    <div className="session-main">
                      <span className="row-title ellipsis">{s.title}</span>
                    </div>
                    <div className="session-sub ellipsis">{s.meta}</div>
                  </div>
                  <div className="session-actions num">
                    <span>{formatCompact(s.tokens)}</span>
                    <span>${s.costUsd.toFixed(2)}</span>
                  </div>
                </div>
              </li>
            ))}
          </ul>
        </section>
      ) : (
        <>
          <section className="lens-sec">
            <div className="lens-h2">
              <span>活跃度</span>
            </div>
            <div className="heat-d30" role="img" aria-label="近 30 天活跃度热力图">
              <span />
              {fixture.heat.weekdays.map((w) => (
                <span className="ax" key={w}>
                  {w}
                </span>
              ))}
              {fixture.heat.weeks.map((wk, wi) => (
                <span key={wk} style={{ display: 'contents' }}>
                  <span className="ax">{wk}</span>
                  {fixture.heat.levels[wi].map((lv, di) => (
                    <span
                      key={`${wk}-${di}`}
                      className={`cell ${lv < 0 ? 'is-void' : `l${lv}`}`}
                    />
                  ))}
                </span>
              ))}
            </div>
            <div
              style={{
                display: 'flex',
                justifyContent: 'space-between',
                alignItems: 'center',
                marginTop: 8,
                fontSize: 11,
                color: 'var(--dim)',
              }}
            >
              <span>
                近 30 天活跃 {stats.activeDays} 天
                {view === 'sessions' ? ' · 按会话归并' : ''}
              </span>
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 3 }}>
                少
                <i
                  style={{
                    width: 9,
                    height: 9,
                    borderRadius: 2,
                    background: 'var(--cell-empty)',
                    display: 'inline-block',
                  }}
                />
                <i
                  style={{
                    width: 9,
                    height: 9,
                    borderRadius: 2,
                    background: 'color-mix(in srgb, var(--accent) 32%, transparent)',
                    display: 'inline-block',
                  }}
                />
                <i
                  style={{
                    width: 9,
                    height: 9,
                    borderRadius: 2,
                    background: 'color-mix(in srgb, var(--accent) 55%, transparent)',
                    display: 'inline-block',
                  }}
                />
                <i
                  style={{
                    width: 9,
                    height: 9,
                    borderRadius: 2,
                    background: 'color-mix(in srgb, var(--accent) 78%, transparent)',
                    display: 'inline-block',
                  }}
                />
                <i
                  style={{
                    width: 9,
                    height: 9,
                    borderRadius: 2,
                    background: 'var(--accent)',
                    display: 'inline-block',
                  }}
                />
                多
              </span>
            </div>
          </section>

          <section className="lens-sec">
            <div className="lens-h2">
              <span>按模型</span>
              <span>Tokens · 周额度</span>
            </div>
            <div className="legend-row">
              <span>
                <i
                  className="legend-swatch"
                  style={{ background: 'color-mix(in srgb, var(--dim) 70%, transparent)' }}
                />
                输入
              </span>
              <span>
                <i
                  className="legend-swatch"
                  style={{ background: 'color-mix(in srgb, var(--dim) 28%, transparent)' }}
                />
                缓存读取
              </span>
              <span style={{ color: 'var(--accent)' }}>
                <i className="legend-swatch" style={{ background: 'var(--accent)' }} />
                输出正文
              </span>
              <span>
                <i className="legend-swatch" style={{ background: 'var(--c-custom)' }} />
                思考
              </span>
            </div>
            {isTauriMode && fixture.models.length === 0 && (
              <div className="dim" style={{ fontSize: 11.5, padding: '6px 0' }}>
                暂无模型用量记录
              </div>
            )}
            {fixture.models.map((m) => (
              <div className="model-row" key={m.id}>
                <div className="model-row-head">
                  <span>{m.model}</span>
                  <span className="num">{formatCompact(m.tokens)}</span>
                </div>
                <div className="model-row-sub num">
                  <span>≈ 周额度 {m.weeklyQuotaPct}%</span>
                  <span>${m.costUsd.toFixed(2)}</span>
                </div>
                <div className="hbar" role="img" aria-label={`输入 ${m.inputPct.toFixed(1)}%，缓存 ${m.cachePct.toFixed(1)}%，输出正文 ${m.outputPct.toFixed(1)}%，思考 ${m.reasoningPct.toFixed(1)}%`}>
                  <span
                    style={{
                      width: `${m.inputPct}%`,
                      background: 'color-mix(in srgb, var(--dim) 70%, transparent)',
                    }}
                  />
                  <span
                    style={{
                      width: `${m.cachePct}%`,
                      background: 'color-mix(in srgb, var(--dim) 28%, transparent)',
                    }}
                  />
                  <span style={{ width: `${m.outputPct}%`, background: 'var(--accent)' }} />
                  <span style={{ width: `${m.reasoningPct}%`, background: 'var(--c-custom)' }} />
                </div>
              </div>
            ))}
          </section>
        </>
      )}
    </>
  );
}

/* ------------------------------------------------------------------ */
/* Live                                                                */
/* ------------------------------------------------------------------ */

interface LivePaneProps {
  sessions: LiveSessionFixture[];
  scope: LiveScopeId;
  source: LiveSourceId;
  search: string;
  stoppedIds: string[];
  confirmStopId: string | null;
  onChangeScope: (s: LiveScopeId) => void;
  onChangeSource: (s: LiveSourceId) => void;
  onChangeSearch: (v: string) => void;
  onAskStop: (id: string | null) => void;
  onConfirmStop: (id: string) => void;
  onOpenSpace: (space: SpaceId) => void;
  onDirectRun: () => void;
}

function LivePane({
  sessions,
  scope,
  source,
  search,
  stoppedIds,
  confirmStopId,
  onChangeScope,
  onChangeSource,
  onChangeSearch,
  onAskStop,
  onConfirmStop,
  onOpenSpace,
  onDirectRun,
}: LivePaneProps) {
  const visible = sessions.filter((s) => {
    if (stoppedIds.includes(s.id)) return false;
    if (source !== 'all' && s.source !== source) return false;
    if (scope === 'session' && s.space !== 'code') return false;
    if (scope === 'project' && s.space !== 'video') return false;
    if (search.trim()) {
      const q = search.trim().toLowerCase();
      return (
        s.title.toLowerCase().includes(q) || s.subtitle.toLowerCase().includes(q)
      );
    }
    return true;
  });

  return (
    <>
      <div className="seg" style={{ marginBottom: 8 }}>
        {(
          [
            ['session', '本会话'],
            ['project', '本项目'],
            ['all', '全部'],
          ] as const
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            className="seg-btn"
            aria-selected={scope === id}
            onClick={() => onChangeScope(id)}
          >
            {label}
          </button>
        ))}
      </div>
      <div className="filter-row">
        <div className="period-bar">
          {(
            [
              ['all', '全部'],
              ['codex', 'Codex'],
              ['dsh', 'DSH'],
              ['team', '团队'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              className="pill"
              aria-selected={source === id}
              onClick={() => onChangeSource(id)}
            >
              {label}
            </button>
          ))}
        </div>
        <button type="button" className="btn-xs" style={{ height: 22 }} onClick={onDirectRun}>
          直发
        </button>
      </div>
      <input
        className="search-input"
        type="search"
        value={search}
        placeholder="搜索会话 / 模型 / 工作区…"
        onChange={(e) => onChangeSearch(e.target.value)}
      />
      <ul className="session-list">
        {visible.length === 0 && (
          <li className="session-item">
            <div className="session-row" style={{ cursor: 'default' }}>
              <span className="dim">没有匹配的实时会话</span>
            </div>
          </li>
        )}
        {visible.map((s) => (
          <li className="session-item" key={s.id}>
            <div className="session-row">
              <button
                type="button"
                className="session-content"
                style={{ textAlign: 'left' }}
                onClick={() => onOpenSpace(s.space)}
              >
                <div className="session-main">
                  {s.status === 'running' ? (
                    <span className="ring-pulse" aria-hidden="true" />
                  ) : (
                    <span className="sdot is-warn" aria-hidden="true" />
                  )}
                  <span className="row-title ellipsis">{s.title}</span>
                </div>
                <div className="session-sub ellipsis num">{s.subtitle}</div>
              </button>
              {confirmStopId === s.id ? (
                <span className="stop-confirm">
                  确认停止？
                  <button type="button" className="btn-xs" style={{ height: 20 }} onClick={() => onConfirmStop(s.id)}>
                    停止
                  </button>
                  <button type="button" className="quiet-btn" onClick={() => onAskStop(null)}>
                    取消
                  </button>
                </span>
              ) : (
                <span className="session-actions num">
                  <span>{s.elapsed}</span>
                  <button
                    type="button"
                    className="quiet-btn"
                    onClick={() => onAskStop(s.id)}
                    title="停止会话"
                  >
                    停止
                  </button>
                </span>
              )}
            </div>
          </li>
        ))}
      </ul>
    </>
  );
}

/* ------------------------------------------------------------------ */
/* Assistant & Inspector (video space only)                            */
/* ------------------------------------------------------------------ */

interface AssistantPaneProps {
  node: VideoCanvasNode;
  suggestions: string[];
  messages: AssistantMessage[];
  queue: ComposerQueueItem[];
  onSend: (text: string) => void;
  onSuggestion: (text: string) => void;
  onRemoveQueue: (id: string) => void;
}

function AssistantPane({
  node,
  suggestions,
  messages,
  queue,
  onSend,
  onSuggestion,
  onRemoveQueue,
}: AssistantPaneProps) {
  const [draft, setDraft] = useState('');

  const submit = () => {
    const trimmed = draft.trim();
    if (!trimmed) return;
    onSend(trimmed);
    setDraft('');
  };

  return (
    <>
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          marginBottom: 10,
        }}
      >
        <span style={{ fontSize: 12.5, fontWeight: 500 }}>导演助手</span>
        <span className="btn-xs" style={{ height: 22 }}>
          生成服务
        </span>
      </div>
      <div className="assistant-ctx">
        <div style={{ fontWeight: 500, marginBottom: 3 }}>当前选中节点：{node.label}</div>
        <div className="dim">{node.summary}</div>
      </div>

      {messages.length > 0 && (
        <div className="assistant-log">
          {messages.map((m) => (
            <div
              key={m.id}
              className={`assistant-msg ${m.role === 'user' ? 'is-user' : ''}`}
            >
              {m.text}
            </div>
          ))}
        </div>
      )}

      <div className="assistant-suggestions">
        {suggestions.map((s) => (
          <button
            key={s}
            type="button"
            className="btn-xs assistant-suggestion"
            onClick={() => onSuggestion(s)}
          >
            <span>{s}</span>
            <ExternalIcon />
          </button>
        ))}
      </div>

      <div className="composer" style={{ marginTop: 12 }}>
        {queue.length > 0 && (
          <div className="composer-queue">
            {queue.map((q) => (
              <div className="composer-queue-row" key={q.id}>
                <span className="dim" style={{ fontSize: 10.5 }}>
                  排队
                </span>
                <span className="ellipsis" style={{ flex: 1 }}>
                  {q.text}
                </span>
                <button
                  type="button"
                  className="dim"
                  onClick={() => onRemoveQueue(q.id)}
                  title="移出队列"
                  aria-label="移出队列"
                >
                  <CloseIcon />
                </button>
              </div>
            ))}
          </div>
        )}
        <textarea
          className="composer-input"
          rows={2}
          value={draft}
          placeholder="描述你的剪辑想法，选中的画布节点将自动带入上下文…"
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault();
              submit();
            }
          }}
        />
        <div className="composer-bar">
          <div className="composer-tools">
            <span className="quick-trigger">{node.label}</span>
          </div>
          <button
            type="button"
            className="composer-send"
            onClick={submit}
            title="发送"
            aria-label="发送"
            disabled={!draft.trim()}
          >
            <SendArrowIcon />
          </button>
        </div>
      </div>
    </>
  );
}

interface InspectorPaneProps {
  node: VideoCanvasNode;
  params: Record<string, string>;
  onChangeParam: (key: string, value: string) => void;
}

function InspectorPane({ node, params, onChangeParam }: InspectorPaneProps) {
  const fields: Array<{ key: string; label: string }> = [
    { key: 'resolution', label: '分辨率' },
    { key: 'fps', label: '帧率' },
    { key: 'duration', label: '总时长' },
    { key: 'audio', label: '声道' },
  ];
  return (
    <section className="lens-sec is-first">
      <div className="lens-h2">
        <span>节点参数 · {node.label}</span>
      </div>
      <div>
        {fields.map((f) => (
          <label className="insp-field" key={f.key}>
            <span className="lbl">{f.label}</span>
            <input
              className="insp-input"
              value={params[f.key] ?? ''}
              onChange={(e) => onChangeParam(f.key, e.target.value)}
            />
          </label>
        ))}
      </div>
      <div className="wbudget-val num" style={{ marginTop: 8 }}>
        <span>状态 · {node.kind}</span>
        <span>{node.w}×{node.h} 画布占位</span>
      </div>
    </section>
  );
}

/* ------------------------------------------------------------------ */
/* Rail                                                                */
/* ------------------------------------------------------------------ */

interface RunAttributionProps {
  playbookRun?: PlaybookRun;
  methodTitle?: string;
  stepTitle?: string;
  binding?: ResolvedRoleBinding;
  contextLabel: string;
  freeModel: string;
  bindingError?: string;
  onChangeRunTier: (tier: ProfileTierId | null) => Promise<void>;
}

function RunAttribution({ playbookRun: run, methodTitle, stepTitle, binding, contextLabel,
  freeModel, bindingError, onChangeRunTier }: RunAttributionProps) {
  const action = useBridgeAction();
  const [open, setOpen] = useState<'method' | 'profile' | null>(null);
  const source = binding ? SOURCE_NAMES[binding.source] : '';
  return <div className="run-attribution">
    <div className="sec-row-head">{contextLabel}</div>
    <div className="action-row">
      <button className="attribution-pill" title={methodTitle} aria-expanded={open === 'method'}
        onClick={() => setOpen(open === 'method' ? null : 'method')}>[做法] {stepTitle ?? (run || bindingError ? '待解析' : '自由对话')}</button>
      <button className="attribution-pill" title={source} aria-expanded={open === 'profile'}
        onClick={() => setOpen(open === 'profile' ? null : 'profile')}>[方案] {binding
          ? `${TIER_NAMES[binding.tier_id]} · ${binding.model ?? binding.primary_pool_id}`
          : run || bindingError ? '待解析' : `手动 · ${freeModel}`}</button>
    </div>
    {open === 'method' && <small>{run ? `${methodTitle ?? run.method_id} · v${run.version} · ${stepTitle ?? run.step_id}` : '当前会话未绑定做法'}</small>}
    {open === 'profile' && (binding && run ? <div className="ops-section">
      <small>{source} · {binding.role_id} · {binding.primary_pool_id}</small>
      <label>本次任务档位 <select disabled={action.busy} value={run.run_override?.tier_id ?? ''}
        onChange={(e) => { const tier = e.target.value as ProfileTierId | ''; void action.run(() => onChangeRunTier(tier || null)); }}>
        <option value="">继承上级</option>
        {Object.entries(TIER_NAMES).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
      </select></label>
    </div> : <small>{run ? '正在读取职责绑定' : '模型由当前会话选择'}</small>)}
    {(action.error || bindingError) && <small role="alert">{action.error || bindingError}</small>}
  </div>;
}

export interface RightTelemetryRailProps extends RunAttributionProps {
  fixture: WorkspaceFixtures;
  activeTab: RightTabId;
  isVideo: boolean;
  isTauriMode?: boolean;
  lang: 'en' | 'zh';
  overview: OverviewFixture | TauriOverviewFixture;
  history?: HistoryFixture | TauriHistoryFixture;
  quota: QuotaFixture;
  quotaAccountId: string;
  autoWake: Record<string, boolean>;
  cycleRange: CycleRangeId;
  drillColumnId: string | null;
  ctxExpanded: boolean;
  historyView: HistoryViewId;
  historyPeriod: HistoryPeriodId;
  priceSynced: boolean;
  liveScope: LiveScopeId;
  liveSource: LiveSourceId;
  liveSearch: string;
  stoppedSessionIds: string[];
  confirmStopId: string | null;
  focusedVideoNode: VideoCanvasNode;
  inspectorParams: Record<string, string>;
  assistantMessages: AssistantMessage[];
  assistantQueue: ComposerQueueItem[];
  onSelectTab: (tab: RightTabId) => void;
  onToggleLang: (lang: 'en' | 'zh') => void;
  onRefresh: () => void;
  onSelectAccount: (id: string) => void;
  onToggleWake: (poolId: string) => void;
  onChangeCycleRange: (r: CycleRangeId) => void;
  onDrill: (columnId: string | null) => void;
  onToggleCtx: () => void;
  onChangeHistoryView: (v: HistoryViewId) => void;
  onChangeHistoryPeriod: (p: HistoryPeriodId) => void;
  onSyncPrice: () => void;
  onChangeLiveScope: (s: LiveScopeId) => void;
  onChangeLiveSource: (s: LiveSourceId) => void;
  onChangeLiveSearch: (v: string) => void;
  onAskStop: (id: string | null) => void;
  onConfirmStop: (id: string) => void;
  onOpenSpace: (space: SpaceId) => void;
  onDirectRun: () => void;
  onAssistantSend: (text: string) => void;
  onAssistantSuggestion: (text: string) => void;
  onRemoveAssistantQueue: (id: string) => void;
  onChangeInspectorParam: (key: string, value: string) => void;
}

const BASE_TABS: Array<{ id: RightTabId; label: string }> = [
  { id: 'live', label: '实时' },
  { id: 'overview', label: '概览' },
  { id: 'quota', label: '额度' },
  { id: 'history', label: '历史' },
];

const VIDEO_TABS: Array<{ id: RightTabId; label: string }> = [
  { id: 'assistant', label: '助手' },
  { id: 'inspector', label: '属性' },
];

export function RightTelemetryRail(props: RightTelemetryRailProps) {
  const { fixture, activeTab, isVideo, lang, onSelectTab, onToggleLang, onRefresh } = props;
  const tabs = isVideo ? [...VIDEO_TABS, ...BASE_TABS] : BASE_TABS;

  return (
    <aside className="right-rail" aria-label="遥测右栏">
      <header className="bar">
        <nav className="tabs" role="tablist">
          {tabs.map((t) => (
            <button
              key={t.id}
              type="button"
              role="tab"
              className="tab"
              aria-selected={activeTab === t.id}
              onClick={() => onSelectTab(t.id)}
            >
              {t.label}
            </button>
          ))}
        </nav>
        <div className="bar-actions">
          <button
            type="button"
            className="icon-btn"
            title="刷新遥测"
            aria-label="刷新遥测"
            onClick={onRefresh}
          >
            <RefreshIcon />
          </button>
          <div className="lang-pill">
            <button type="button" aria-pressed={lang === 'en'} onClick={() => onToggleLang('en')}>
              EN
            </button>
            <button type="button" aria-pressed={lang === 'zh'} onClick={() => onToggleLang('zh')}>
              中
            </button>
          </div>
        </div>
      </header>

      <div className="pane" hidden={activeTab !== 'overview'}>
        <OverviewPane fixture={props.overview} isTauriMode={props.isTauriMode} />
      </div>

      <div className="pane" hidden={activeTab !== 'quota'}>
        <QuotaPane
          fixture={props.quota}
          accountId={props.quotaAccountId}
          autoWake={props.autoWake}
          cycleRange={props.cycleRange}
          drillColumnId={props.drillColumnId}
          ctxExpanded={props.ctxExpanded}
          onSelectAccount={props.onSelectAccount}
          onToggleWake={props.onToggleWake}
          onChangeRange={props.onChangeCycleRange}
          onDrill={props.onDrill}
          onToggleCtx={props.onToggleCtx}
        />
      </div>

      <div className="pane" hidden={activeTab !== 'history'}>
        <HistoryPane
          fixture={props.history ?? fixture.history}
          isTauriMode={props.isTauriMode}
          view={props.historyView}
          period={props.historyPeriod}
          priceSynced={props.priceSynced}
          onChangeView={props.onChangeHistoryView}
          onChangePeriod={props.onChangeHistoryPeriod}
          onSyncPrice={props.onSyncPrice}
        />
      </div>

      <div className="pane" hidden={activeTab !== 'live'}>
        <RunAttribution key={props.playbookRun?.id ?? props.contextLabel} {...props} />
        <LivePane
          sessions={fixture.live}
          scope={props.liveScope}
          source={props.liveSource}
          search={props.liveSearch}
          stoppedIds={props.stoppedSessionIds}
          confirmStopId={props.confirmStopId}
          onChangeScope={props.onChangeLiveScope}
          onChangeSource={props.onChangeLiveSource}
          onChangeSearch={props.onChangeLiveSearch}
          onAskStop={props.onAskStop}
          onConfirmStop={props.onConfirmStop}
          onOpenSpace={props.onOpenSpace}
          onDirectRun={props.onDirectRun}
        />
      </div>

      <div className="pane is-flex" hidden={activeTab !== 'assistant'}>
        <AssistantPane
          node={props.focusedVideoNode}
          suggestions={fixture.assistantSuggestions}
          messages={props.assistantMessages}
          queue={props.assistantQueue}
          onSend={props.onAssistantSend}
          onSuggestion={props.onAssistantSuggestion}
          onRemoveQueue={props.onRemoveAssistantQueue}
        />
      </div>

      <div className="pane" hidden={activeTab !== 'inspector'}>
        <InspectorPane
          node={props.focusedVideoNode}
          params={props.inspectorParams}
          onChangeParam={props.onChangeInspectorParam}
        />
      </div>
    </aside>
  );
}
