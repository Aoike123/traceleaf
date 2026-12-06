/**
 * Quota telemetry pane: 20-dot pool meters, AutoWake toggles, cycle bar drill-down,
 * and static context injection budget.
 */
import { useMemo } from 'react';
import { allocateQuotaDots } from '../../lib/telemetry-math.ts';
import type { CycleRangeId, QuotaFixture } from '../../lib/workspace-fixtures.ts';
import { BackArrowIcon } from '../Icons.tsx';
import { formatCompact, quotaRampColor } from './formatters.ts';

export interface QuotaPaneProps {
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

export function QuotaPane({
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
  const accountById = useMemo(
    () => new Map(fixture.accounts.map((a) => [a.id, a])),
    [fixture.accounts],
  );
  const account = accountById.get(accountId) ?? fixture.accounts[0];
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
