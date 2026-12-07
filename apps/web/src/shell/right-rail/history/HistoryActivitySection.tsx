import { useEffect, useMemo, useState } from 'react';
import type { TauriHistoryFixture } from '../../../lib/bridge.ts';
import type {
  HistoryPeriodId,
  HistoryPeriodStatsModel,
  HistoryTelemetryModel,
  HistoryViewId,
} from '../../../lib/telemetry-models.ts';
import { formatCompact } from '../formatters.ts';

export interface HistoryActivitySectionProps {
  view: HistoryViewId;
  period: HistoryPeriodId;
  data: HistoryTelemetryModel | TauriHistoryFixture;
  stats: HistoryPeriodStatsModel;
}

const HEAT_SWATCH_COLORS = [
  'var(--cell-empty)',
  'color-mix(in srgb, var(--accent) 32%, transparent)',
  'color-mix(in srgb, var(--accent) 55%, transparent)',
  'color-mix(in srgb, var(--accent) 78%, transparent)',
  'var(--accent)',
] as const;

const SESSION_INITIAL = 8;
const SESSION_STEP = 16;
const MODEL_INITIAL = 5;

export function HistoryActivitySection({
  view,
  period,
  data,
  stats,
}: HistoryActivitySectionProps) {
  const [sessionLimit, setSessionLimit] = useState(SESSION_INITIAL);
  const [showAllModels, setShowAllModels] = useState(false);

  useEffect(() => {
    setSessionLimit(SESSION_INITIAL);
    setShowAllModels(false);
  }, [view, period]);

  const todayCells = useMemo(() => {
    const flat = data.heat.levels.flat().filter((lv) => lv >= 0);
    return Array.from({ length: 24 }, (_, hour) => {
      if (flat.length === 0) return 0;
      return flat[hour % flat.length] ?? 0;
    });
  }, [data.heat.levels]);

  const sevenDayRow = useMemo(() => {
    const lastWeek = data.heat.levels[data.heat.levels.length - 1] ?? [];
    return Array.from({ length: 7 }, (_, i) => Math.max(0, lastWeek[i] ?? 0));
  }, [data.heat.levels]);

  if (view === 'list') {
    const visibleSessions = data.sessionList.slice(0, sessionLimit);
    const remaining = Math.max(0, data.sessionList.length - visibleSessions.length);
    return (
      <section className="lens-sec">
        <div className="lens-h2">
          <span>会话列表</span>
          <span className="num">{data.sessionList.length} 项</span>
        </div>
        <ul className="session-list">
          {data.sessionList.length === 0 && (
            <li className="session-item">
              <div className="session-row" style={{ cursor: 'default' }}>
                <span className="dim">暂无会话记录</span>
              </div>
            </li>
          )}
          {visibleSessions.map((s) => (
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
        {remaining > 0 && (
          <button
            type="button"
            className="btn-xs cleanup-more"
            onClick={() => setSessionLimit((prev) => prev + SESSION_STEP)}
          >
            显示更多（剩余 {remaining} 条）
          </button>
        )}
      </section>
    );
  }

  const visibleModels = showAllModels ? data.models : data.models.slice(0, MODEL_INITIAL);
  const hiddenModelCount = Math.max(0, data.models.length - visibleModels.length);

  return (
    <>
      <section className="lens-sec">
        <div className="lens-h2">
          <span>活跃度</span>
          <span className="dim num">
            {period === 'today' ? '24 小时' : period === '7d' ? '近 7 天' : period === 'all' ? '全周期' : '近 30 天'}
          </span>
        </div>

        {period === 'today' ? (
          <div className="heat-today" role="img" aria-label="今日 24 小时活跃度热力图">
            {todayCells.map((lv, hour) => (
              <span
                key={hour}
                className={`cell l${lv}`}
                title={`${String(hour).padStart(2, '0')}:00`}
              />
            ))}
          </div>
        ) : period === '7d' ? (
          <div className="heat-7d" role="img" aria-label="近 7 天活跃度热力图">
            {data.heat.weekdays.map((w) => (
              <span className="ax" key={w} style={{ fontFamily: 'var(--mono)', fontSize: 9.5, color: 'var(--dim)', textAlign: 'center' }}>
                {w}
              </span>
            ))}
            {sevenDayRow.map((lv, idx) => (
              <span key={idx} className={`cell l${lv}`} />
            ))}
          </div>
        ) : (
          <div className={period === 'all' ? 'heat-all' : 'heat-d30'} role="img" aria-label="活跃度热力图">
            <span />
            {data.heat.weekdays.map((w) => (
              <span className="ax" key={w}>
                {w}
              </span>
            ))}
            {data.heat.weeks.map((wk, wi) => (
              <span key={wk} style={{ display: 'contents' }}>
                <span className="ax">{wk}</span>
                {(data.heat.levels[wi] ?? []).map((lv, di) => (
                  <span
                    key={`${wk}-${di}`}
                    className={`cell ${lv < 0 ? 'is-void' : `l${lv}`}`}
                  />
                ))}
              </span>
            ))}
          </div>
        )}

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
            {period === 'today'
              ? `今日调用 ${stats.calls} 次`
              : `活跃 ${stats.activeDays} 天`}
            {view === 'sessions' ? ' · 按会话归并' : ''}
          </span>
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 3 }}>
            少
            {HEAT_SWATCH_COLORS.map((bg) => (
              <i
                key={bg}
                style={{
                  width: 9,
                  height: 9,
                  borderRadius: 'var(--r-hair)',
                  background: bg,
                  display: 'inline-block',
                }}
              />
            ))}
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
              style={{ background: 'color-mix(in srgb, var(--t-system) 70%, transparent)' }}
            />
            输入
          </span>
          <span>
            <i
              className="legend-swatch"
              style={{ background: 'color-mix(in srgb, var(--t-system) 28%, transparent)' }}
            />
            缓存读取
          </span>
          <span style={{ color: 'var(--accent)' }}>
            <i className="legend-swatch" style={{ background: 'var(--t-tool)' }} />
            输出（含思考）
          </span>
        </div>
        {data.models.length === 0 && (
          <div className="dim" style={{ fontSize: 11.5, padding: '6px 0' }}>
            暂无模型用量记录
          </div>
        )}
        {visibleModels.map((m) => {
          const outCombinedPct = Math.max(0, m.outputPct + m.reasoningPct);
          return (
            <div className="model-row" key={m.id}>
              <div className="model-row-head">
                <span>{m.model}</span>
                <span className="num">{formatCompact(m.tokens)}</span>
              </div>
              <div className="model-row-sub num">
                <span>
                  ≈ 周额度 {m.weeklyQuotaPct}% · 思考 {m.reasoningPct.toFixed(0)}%
                </span>
                <span>${m.costUsd.toFixed(2)}</span>
              </div>
              <div
                className="hbar"
                role="img"
                aria-label={`输入 ${m.inputPct.toFixed(1)}%，缓存 ${m.cachePct.toFixed(1)}%，输出（含思考）${outCombinedPct.toFixed(1)}%`}
              >
                <span
                  style={{
                    width: `${m.inputPct}%`,
                    background: 'color-mix(in srgb, var(--t-system) 70%, transparent)',
                  }}
                />
                <span
                  style={{
                    width: `${m.cachePct}%`,
                    background: 'color-mix(in srgb, var(--t-system) 28%, transparent)',
                  }}
                />
                <span style={{ width: `${outCombinedPct}%`, background: 'var(--t-tool)' }} />
              </div>
            </div>
          );
        })}
        {hiddenModelCount > 0 && (
          <button
            type="button"
            className="btn-xs cleanup-more"
            onClick={() => setShowAllModels(true)}
          >
            显示其余 {hiddenModelCount} 个模型
          </button>
        )}
      </section>
    </>
  );
}
