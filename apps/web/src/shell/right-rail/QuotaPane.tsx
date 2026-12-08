/**
 * Quota telemetry pane: 20-dot pool meters, AutoWake toggles, cycle bar drill-down
 * with the kernel cycle ledger (`get_quota_cycle_drill`), and static context
 * injection budget. Owns its own local selection/drill UI state.
 */
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../app/contexts/ShellNavigationContext.tsx';
import { getQuotaCycleDrill, type CycleDrillView } from '../../lib/bridge.ts';
import { humanizePoolId } from '../../lib/humanize.ts';
import { allocateQuotaDots } from '../../lib/telemetry-math.ts';
import type { CycleRangeId, QuotaTelemetryModel } from '../../lib/telemetry-models.ts';
import { BackArrowIcon } from '../Icons.tsx';
import {
  derivePopoverPresenceState,
  shouldCommitExitCleanup,
  shouldRestoreFocusForInstance,
  syncInertState,
} from '../popoverFocus.ts';
import { formatCompact, quotaRampColor } from './formatters.ts';

export interface QuotaPaneProps {
  data: QuotaTelemetryModel;
}

type CycleSegmentKind = CycleDrillView['segments'][number]['kind'];

const SEGMENT_KIND_LABELS: Record<CycleSegmentKind, string> = {
  normal: '常规',
  surge: '尖峰',
  slow: '缓升',
  external: '外部调用',
  unvalued: '未计价',
  idle: '空档',
};

const SEGMENT_KIND_COLORS: Record<CycleSegmentKind, string> = {
  normal: 'var(--t-tool)',
  surge: 'var(--crit)',
  slow: 'var(--q-medium)',
  external: 'var(--t-agent)',
  unvalued: 'var(--t-system)',
  idle: 'var(--cell-empty)',
};

function segmentLabel(kind: CycleSegmentKind): string {
  return SEGMENT_KIND_LABELS[kind] ?? '分段';
}

function segmentColor(kind: CycleSegmentKind): string {
  return SEGMENT_KIND_COLORS[kind] ?? 'var(--t-system)';
}

function formatCycleDay(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '未记录';
  return new Date(ms).toLocaleDateString('zh-CN', { month: 'numeric', day: 'numeric' });
}

function formatWindowKind(kind: string): string {
  if (kind === 'five_hour') return '5 小时周期';
  if (kind === 'weekly' || kind === 'week') return '每周周期';
  return kind || '周期';
}

function formatRemainPct(fraction: number): string {
  if (!Number.isFinite(fraction) || fraction <= 0) return '0%';
  if (fraction >= 1) return '100%';
  const pct = fraction * 100;
  if (pct >= 99.95) return '99.9%';
  return `${Math.round(pct)}%`;
}

function formatCycleSpan(cycle: CycleDrillView): string {
  const start = cycle.cycle_start_ms ? formatCycleDay(cycle.cycle_start_ms) : '';
  const end = formatCycleDay(cycle.resets_at_ms);
  return start ? `${start} – ${end}` : end;
}

export function QuotaPane({ data }: QuotaPaneProps) {
  const [accountId, setAccountId] = useState(data.accounts[0]?.id ?? '');
  const [autoWake, setAutoWake] = useState<Record<string, boolean>>({});
  const [cycleRange, setCycleRange] = useState<CycleRangeId>('month');
  const [drillColumnId, setDrillColumnId] = useState<string | null>(null);
  const [renderedDrillId, setRenderedDrillId] = useState<string | null>(null);
  const [drillOriginX, setDrillOriginX] = useState('50%');
  const [selectedSegId, setSelectedSegId] = useState<string | null>(null);
  const [cycleDrill, setCycleDrill] = useState<CycleDrillView | null>(null);
  const [cycleDrillLoading, setCycleDrillLoading] = useState(false);
  const [cycleDrillError, setCycleDrillError] = useState<string | null>(null);
  const drillRequestRef = useRef(0);
  const drillInstanceTokenRef = useRef(0);
  const drillOpenRef = useRef(false);
  const drillExitTimerRef = useRef<number | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const drillContainerRef = useRef<HTMLDivElement | null>(null);
  const cbarRefs = useRef<Record<string, HTMLButtonElement | null>>({});
  const originColIdRef = useRef<string | null>(null);
  const backBtnRef = useRef<HTMLButtonElement | null>(null);
  const [ctxExpanded, setCtxExpanded] = useState(false);
  const hasShellNav = Boolean(useOptionalShellNavigation());

  const accountById = useMemo(
    () => new Map(data.accounts.map((a) => [a.id, a])),
    [data.accounts],
  );
  const account = accountById.get(accountId) ?? data.accounts[0];
  const range = data.ranges[cycleRange];
  const activeDrillColumnId = drillColumnId;
  const displayDrillColumnId = activeDrillColumnId ?? renderedDrillId;
  const drill = displayDrillColumnId ? range.drills[displayDrillColumnId] ?? null : null;
  const drillColumn = activeDrillColumnId
    ? range.columns.find((column) => column.id === activeDrillColumnId)
    : undefined;
  const displayDrillColumn = displayDrillColumnId
    ? range.columns.find((column) => column.id === displayDrillColumnId)
    : undefined;

  const isDrillOpen = Boolean(drillColumn);
  if (isDrillOpen && !drillOpenRef.current) {
    drillInstanceTokenRef.current += 1;
    if (drillExitTimerRef.current !== null && typeof window !== 'undefined') {
      window.clearTimeout(drillExitTimerRef.current);
      drillExitTimerRef.current = null;
    }
  }
  drillOpenRef.current = isDrillOpen;

  const reducedMotion =
    typeof window !== 'undefined' &&
    Boolean(window.matchMedia?.('(prefers-reduced-motion: reduce)').matches);
  const drillPresence = derivePopoverPresenceState({
    open: isDrillOpen,
    rendered: Boolean(displayDrillColumn),
    reducedMotion,
  });

  const setDrillContainerNode = useCallback(
    (node: HTMLDivElement | null) => {
      drillContainerRef.current = node;
      if (node) {
        syncInertState(node, !drillPresence.rendered || drillPresence.inert);
      }
    },
    [drillPresence.inert, drillPresence.rendered],
  );

  useLayoutEffect(() => {
    syncInertState(drillContainerRef.current, !drillPresence.rendered || drillPresence.inert);
  }, [drillPresence.inert, drillPresence.rendered]);

  useEffect(() => {
    if (isDrillOpen && activeDrillColumnId) {
      if (drillExitTimerRef.current !== null) {
        window.clearTimeout(drillExitTimerRef.current);
        drillExitTimerRef.current = null;
      }
      setRenderedDrillId(activeDrillColumnId);
      return;
    }
    if (!renderedDrillId) return;
    if (reducedMotion) {
      setRenderedDrillId(null);
      return;
    }
    const closingToken = drillInstanceTokenRef.current;
    const timer = window.setTimeout(() => {
      if (drillExitTimerRef.current === timer) {
        drillExitTimerRef.current = null;
      }
      if (shouldCommitExitCleanup(drillInstanceTokenRef.current, closingToken, drillOpenRef.current)) {
        setRenderedDrillId(null);
      }
    }, 220);
    drillExitTimerRef.current = timer;
    return () => {
      window.clearTimeout(timer);
      if (drillExitTimerRef.current === timer) {
        drillExitTimerRef.current = null;
      }
    };
  }, [activeDrillColumnId, isDrillOpen, reducedMotion, renderedDrillId]);

  const closeDrillAndRestoreFocus = useCallback(() => {
    const targetColId = originColIdRef.current;
    const closingToken = drillInstanceTokenRef.current;
    setDrillColumnId(null);
    requestAnimationFrame(() => {
      const opener = targetColId ? cbarRefs.current[targetColId] ?? null : null;
      if (
        opener &&
        opener.isConnected &&
        shouldRestoreFocusForInstance({
          currentToken: drillInstanceTokenRef.current,
          closingToken,
          opener,
          container: drillContainerRef.current,
          activeElement: typeof document !== 'undefined' ? document.activeElement : null,
        })
      ) {
        opener.focus();
      }
    });
  }, []);

  useEscapeLayer(
    2,
    Boolean(drillColumn),
    () => {
      closeDrillAndRestoreFocus();
      return true;
    },
    'cy-drill',
  );

  useEffect(() => {
    if (!drillColumn) return;
    const openToken = drillInstanceTokenRef.current;
    const raf = requestAnimationFrame(() => {
      if (drillInstanceTokenRef.current === openToken && drillOpenRef.current) {
        backBtnRef.current?.focus();
      }
    });
    return () => cancelAnimationFrame(raf);
  }, [drillColumn?.id]);
  const chartColumns = range.columns.length > 10
    ? { gridTemplateColumns: `repeat(${range.columns.length}, minmax(24px, 1fr))` }
    : undefined;
  const cycleDrillView =
    cycleDrill && cycleDrill.cycle_id === displayDrillColumnId ? cycleDrill : null;

  useEffect(() => {
    if (cycleDrillView && cycleDrillView.segments.length > 0) {
      const peak = cycleDrillView.segments.reduce((best, seg) =>
        seg.used_delta > best.used_delta ? seg : best,
      );
      setSelectedSegId(peak.id);
    } else if (drill && drill.segments.length > 0) {
      const peak = drill.segments.reduce((best, seg) =>
        seg.heightPx > best.heightPx ? seg : best,
      );
      setSelectedSegId(peak.id);
    } else {
      setSelectedSegId(null);
    }
  }, [cycleDrillView, drill]);

  useEffect(() => {
    if (!drillColumnId) {
      setCycleDrill(null);
      setCycleDrillError(null);
      setCycleDrillLoading(false);
      return;
    }
    const requestId = drillRequestRef.current + 1;
    drillRequestRef.current = requestId;
    setCycleDrill(null);
    setCycleDrillLoading(true);
    setCycleDrillError(null);
    getQuotaCycleDrill(drillColumnId)
      .then((result) => {
        if (drillRequestRef.current !== requestId) return;
        setCycleDrill(result);
      })
      .catch(() => {
        if (drillRequestRef.current !== requestId) return;
        setCycleDrillError('周期账本读取失败');
      })
      .finally(() => {
        if (drillRequestRef.current !== requestId) return;
        setCycleDrillLoading(false);
      });
    return () => {
      drillRequestRef.current += 1;
    };
  }, [drillColumnId]);

  const cycleModelLabel = useMemo(() => {
    if (!cycleDrillView) return '';
    const owner = data.accounts.find((a) =>
      a.pools.some((pool) => pool.id === cycleDrillView.pool_id),
    );
    const pool = owner?.pools.find((candidate) => candidate.id === cycleDrillView.pool_id);
    return [owner?.label, pool?.label ?? humanizePoolId(cycleDrillView.pool_id)]
      .filter(Boolean)
      .join(' · ');
  }, [cycleDrillView, data.accounts]);

  const cycleSegmentTotals = useMemo(() => {
    if (!cycleDrillView) return { tokens: 0, costUsd: 0 };
    return cycleDrillView.segments.reduce(
      (acc, segment) => ({
        tokens: acc.tokens + Math.max(0, segment.used_delta),
        costUsd: acc.costUsd + Math.max(0, segment.cost_usd),
      }),
      { tokens: 0, costUsd: 0 },
    );
  }, [cycleDrillView]);

  return (
    <>
      <section className="lens-sec is-first">
        {!account ? (
          <div className="dim" style={{ fontSize: 12, padding: '8px 0' }}>
            暂无账号额度周期采样
          </div>
        ) : (
          <>
            <div className="scheme-pills" role="group" aria-label="账号切换">
              {data.accounts.map((a) => (
                <button
                  key={a.id}
                  type="button"
                  className="scheme-pill"
                  aria-pressed={a.id === account.id}
                  onClick={() => setAccountId(a.id)}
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
                    role="switch"
                    aria-checked={!!autoWake[pool.id]}
                    aria-label={`${pool.label} 自动唤醒`}
                    onClick={() =>
                      setAutoWake((prev) => ({ ...prev, [pool.id]: !prev[pool.id] }))
                    }
                  >
                    自动唤醒
                    <span
                      className="dk-switch-track"
                      aria-hidden="true"
                      aria-checked={!!autoWake[pool.id]}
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
                          {formatRemainPct(limit.remainingFraction)}
                          <span className="lbl">剩余</span>
                        </div>
                      </div>
                      {limit.spentUsd != null && (
                        <div className="wbudget-val num">
                          <span>本周期已花 ${limit.spentUsd.toFixed(2)}</span>
                          <span>
                            满额约 ${limit.fullValueUsd?.toFixed(2)}{' '}
                            <span className={`wdelta ${limit.deltaTone ?? 'ok'}`}>
                              {(limit.deltaPct ?? 0) > 0 ? '+' : ''}
                              {limit.deltaPct ?? 0}%
                            </span>
                          </span>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            ))}
          </>
        )}
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span style={{ color: 'var(--fg)', fontWeight: 500 }}>每周花费趋势</span>
          <div className="period-bar" role="group" aria-label="周期范围">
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
                aria-pressed={cycleRange === id}
                onClick={() => {
                  setCycleRange(id);
                  setDrillColumnId(null);
                }}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
        <div className="wbudget-val num" style={{ marginTop: 0 }}>
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
            <span className="sdot is-ok" aria-hidden="true" />
            Codex / Gemini · 峰值 ${range.peakUsd.toFixed(2)}
          </span>
          <span>
            当前 <strong style={{ color: 'var(--fg)' }}>${range.currentUsd.toFixed(2)}</strong>{' '}
            <span className={`wdelta ${range.deltaTone}`}>
              {range.deltaPct > 0 ? '+' : ''}
              {range.deltaPct}%
            </span>
          </span>
        </div>

        <div
          ref={stageRef}
          className={drillColumn ? 'cy-stage is-drill' : 'cy-stage'}
          style={{ '--ox': drillOriginX } as CSSProperties}
        >
          <div className="cy-overview" aria-hidden={Boolean(drillColumn)}>
            <div className="cy-chart" style={chartColumns ? { overflowX: 'auto' } : undefined}>
              <div className="cy-x" style={chartColumns}>
                {range.columns.map((col) => (
                  <span key={col.id} style={{ textAlign: 'center' }}>
                    {col.label ?? ''}
                  </span>
                ))}
              </div>
              <div className="cy-y">
                {data.yAxis.map((t, i) => (
                  <span key={`${t}-${i}`}>{t}</span>
                ))}
              </div>
              <div className="cy-cols" style={chartColumns}>
                {range.columns.map((col, colIdx) =>
                  col.clickable ? (
                    <button
                      ref={(el) => {
                        cbarRefs.current[col.id] = el;
                      }}
                      type="button"
                      className="cbar"
                      key={col.id}
                      tabIndex={drillColumn ? -1 : undefined}
                      title={`点击查看 ${col.label} 段级下钻`}
                      onClick={(e) => {
                        const stageEl = stageRef.current;
                        const btnEl = e.currentTarget;
                        let ox = `${(((colIdx + 0.5) / Math.max(1, range.columns.length)) * 100).toFixed(2)}%`;
                        if (stageEl) {
                          const stageRect = stageEl.getBoundingClientRect();
                          const btnRect = btnEl.getBoundingClientRect();
                          if (stageRect.width > 0 && btnRect.width > 0) {
                            const pct =
                              ((btnRect.left + btnRect.width / 2 - stageRect.left) /
                                stageRect.width) *
                              100;
                            ox = `${Math.max(4, Math.min(96, pct)).toFixed(2)}%`;
                          }
                        }
                        setDrillOriginX(ox);
                        originColIdRef.current = col.id;
                        setDrillColumnId(col.id);
                      }}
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
              <span className="dim" style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                <i className="legend-swatch" style={{ background: 'var(--crit-soft)' }} aria-hidden="true" />
                缩水
                <span>·</span>
                <i className="legend-swatch" style={{ background: 'var(--ok)' }} aria-hidden="true" />
                增长
              </span>
            </div>
          </div>

          <div
            ref={setDrillContainerNode}
            className="cy-drill"
            data-state={drillPresence.state}
            aria-hidden={!drillPresence.rendered || drillPresence.inert}
            onKeyDown={(e) => {
              if (!hasShellNav && e.key === 'Escape' && drillColumn) {
                e.preventDefault();
                e.stopPropagation();
                closeDrillAndRestoreFocus();
              }
            }}
          >
            {drillPresence.rendered && displayDrillColumn && (
              <>
            <div className="cy-drill-head">
              <button
                ref={backBtnRef}
                type="button"
                className="btn-xs"
                style={{ minHeight: 24, padding: '0 8px' }}
                onClick={closeDrillAndRestoreFocus}
              >
                <BackArrowIcon />
                <span>
                  返回 · {cycleDrillView ? formatCycleSpan(cycleDrillView) : drill?.dateLabel ?? displayDrillColumn.label}
                </span>
              </button>
              <span className="dim num">
                {cycleDrillLoading
                  ? '读取周期账本…'
                  : cycleDrillView
                    ? '段级计费账本'
                    : drill ? '本地采样估值' : ''}
              </span>
            </div>

            {cycleDrillError && (
              <div className="lbl" role="alert" style={{ color: 'var(--crit-soft)' }}>
                {cycleDrillError}
              </div>
            )}

            {cycleDrillView ? (
              <>
                <div className="cy-drill-meta">
                  <span className="ellipsis" title={cycleModelLabel}>
                    模型 · {cycleModelLabel || humanizePoolId(cycleDrillView.pool_id)}
                  </span>
                  <span className="num">{formatWindowKind(cycleDrillView.window_kind)}</span>
                </div>
                <div className="cy-drill-stats num">
                  <div>
                    <span className="lbl">周期花费</span>
                    <strong>${cycleDrillView.spent_usd.toFixed(2)}</strong>
                  </div>
                  <div>
                    <span className="lbl">已用量</span>
                    <strong>{Math.round(cycleDrillView.usage_fraction * 100)}%</strong>
                  </div>
                  <div>
                    <span className="lbl">峰值用量</span>
                    <strong>{Math.round(cycleDrillView.peak_used_fraction * 100)}%</strong>
                  </div>
                  <div>
                    <span className="lbl">分段 Token</span>
                    <strong>{formatCompact(cycleSegmentTotals.tokens)}</strong>
                  </div>
                  <div>
                    <span className="lbl">分段费用</span>
                    <strong>${cycleSegmentTotals.costUsd.toFixed(2)}</strong>
                  </div>
                  <div>
                    <span className="lbl">基线 / 均值</span>
                    <strong>
                      ${cycleDrillView.baseline_usd.toFixed(2)} / $
                      {cycleDrillView.mean_usd.toFixed(2)}
                    </strong>
                  </div>
                </div>
                <div className="seg-plot" role="img" aria-label="周期分段用量柱图">
                  <div className="seg-ref" />
                  {cycleDrillView.segments.map((segment) => (
                    <div
                      key={segment.id}
                      aria-hidden="true"
                      className={`seg-bar ${segment.surge ? 'is-surge' : ''} ${selectedSegId === segment.id ? 'is-selected' : ''}`}
                      style={{
                        height: `${Math.max(2, Math.min(66, segment.height_px))}px`,
                        background: segmentColor(segment.kind),
                      }}
                      title={`${segmentLabel(segment.kind)} · ${formatCompact(
                        segment.used_delta,
                      )} tok · $${segment.cost_usd.toFixed(2)}`}
                    />
                  ))}
                </div>
                <ul className="cy-seg-list" aria-label="周期分段明细">
                  {cycleDrillView.segments.map((segment) => {
                    const isSelected = selectedSegId === segment.id;
                    return (
                      <li key={segment.id}>
                        <button
                          type="button"
                          className={`cy-seg-row${isSelected ? ' is-selected' : ''}`}
                          aria-pressed={isSelected}
                          aria-current={isSelected ? 'true' : undefined}
                          onClick={() => setSelectedSegId(segment.id)}
                        >
                          <i
                            className="cy-seg-mark"
                            style={{ background: segmentColor(segment.kind) }}
                            aria-hidden="true"
                          />
                          <span>{segmentLabel(segment.kind)}</span>
                          <span className="num">{formatCompact(segment.used_delta)} tok</span>
                          <span className="num">${segment.cost_usd.toFixed(2)}</span>
                        </button>
                      </li>
                    );
                  })}
                </ul>
                <div className="seg-foot num">
                  <span>
                    {formatWindowKind(cycleDrillView.window_kind)} · 尖峰 ×
                    {cycleDrillView.surge_factor.toFixed(2)}
                  </span>
                  <span className="ellipsis" title={cycleDrillView.endpoint_id}>
                    端点 {cycleDrillView.endpoint_id || '未记录'}
                  </span>
                </div>
              </>
            ) : drill ? (
              <>
                <div className="seg-plot" role="img" aria-label="本地采样周期分段柱图">
                  <div className="seg-ref" />
                  {drill.segments.map((seg) => (
                    <div
                      key={seg.id}
                      aria-hidden="true"
                      className={`seg-bar ${seg.surge ? 'is-surge' : ''} ${selectedSegId === seg.id ? 'is-selected' : ''}`}
                      style={{ height: `${seg.heightPx}px` }}
                    />
                  ))}
                </div>
                <ul className="cy-seg-list" aria-label="采样分段明细">
                  {drill.segments.map((seg) => {
                    const isSelected = selectedSegId === seg.id;
                    return (
                      <li key={seg.id}>
                        <button
                          type="button"
                          className={`cy-seg-row${isSelected ? ' is-selected' : ''}`}
                          aria-pressed={isSelected}
                          aria-current={isSelected ? 'true' : undefined}
                          onClick={() => setSelectedSegId(seg.id)}
                        >
                          <i
                            className="cy-seg-mark"
                            style={{ background: seg.surge ? 'var(--crit)' : 'var(--t-tool)' }}
                            aria-hidden="true"
                          />
                          <span>分段 {seg.id}</span>
                          <span className="num">{seg.surge ? '尖峰' : '常规'}</span>
                          <span className="num">{seg.heightPx}px</span>
                        </button>
                      </li>
                    );
                  })}
                </ul>
                <div className="seg-foot num">
                  <span>
                    {drill.window} · 尖峰 {drill.surgeFactor}
                  </span>
                  <span>
                    已花 ${drill.spentUsd.toFixed(2)} · 用量 {drill.usagePct}%
                  </span>
                </div>
              </>
            ) : !cycleDrillLoading && !cycleDrillError ? (
              <div className="dim" style={{ fontSize: 11.5, padding: '6px 0' }}>
                未获取到该周期的段级账本
              </div>
            ) : null}
              </>
            )}
          </div>
        </div>

        <div className="cy-quota">
          <div className="cy-q-grid num">
            <div>
              <div className="lbl">已用 / 总可用</div>
              <div style={{ fontSize: 12, fontWeight: 600 }}>
                {data.summary.usedPct}%{' '}
                <span className="dim" style={{ fontWeight: 400 }}>
                  / {data.summary.totalPct}%
                </span>
              </div>
            </div>
            <div>
              <div className="lbl">本周期剩余</div>
              <div style={{ fontSize: 12, fontWeight: 600 }}>{data.summary.remainingPct}%</div>
            </div>
            <div>
              <div className="lbl">往期未用</div>
              <div style={{ fontSize: 12, fontWeight: 600 }}>{data.summary.pastUnusedPct}%</div>
            </div>
          </div>
          <div className="cy-q-bar">
            {data.summary.barSegments.map((s, i) => (
              <span key={i} style={{ width: `${s.widthPct}%`, background: s.color }} />
            ))}
          </div>
        </div>
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span style={{ color: 'var(--fg)', fontWeight: 500 }}>固定上下文占用</span>
          <span className="num">Codex</span>
        </div>
        <div className="ctx-card">
          <button
            type="button"
            className="ctx-card-summary"
            onClick={() => setCtxExpanded((v) => !v)}
            aria-expanded={ctxExpanded}
          >
            <span className="num" style={{ fontSize: 15, fontWeight: 600 }}>
              {formatCompact(data.staticBudget.tokens)}{' '}
              <span className="dim" style={{ fontSize: 11, fontWeight: 400 }}>
                tok 已注入
              </span>
            </span>
            <span className="dim num" style={{ fontSize: 11 }}>
              {data.staticBudget.tools}
            </span>
          </button>
          <div className="ctx-bar">
            {data.staticBudget.segments.map((s, i) => (
              <span key={i} style={{ width: `${s.widthPct}%`, background: s.color }} />
            ))}
          </div>
          {ctxExpanded && data.staticBudget.tokens > 0 && (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 3 }}>
              {data.staticBudget.breakdown.map((b) => (
                <div className="tok-row" key={b.label} style={{ height: 20 }}>
                  <i className="mark sq" style={{ background: b.color }} />
                  <span>{b.label}</span>
                  <span className="tok num">{formatCompact(b.tokens)}</span>
                  <span className="p num">
                    {((b.tokens / data.staticBudget.tokens) * 100).toFixed(0)}%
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
