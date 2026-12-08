import { useEffect, useState } from 'react';
import type { TauriHistoryFixture } from '../../../lib/bridge.ts';
import type {
  HistoryPeriodId,
  HistoryTelemetryModel,
  HistoryViewId,
} from '../../../lib/telemetry-models.ts';
import { formatCompact } from '../formatters.ts';

export interface HistoryActivitySectionProps {
  view: HistoryViewId;
  period: HistoryPeriodId;
  data: HistoryTelemetryModel | TauriHistoryFixture;
}

const SESSION_INITIAL = 8;
const SESSION_STEP = 16;
const MODEL_INITIAL = 5;

export function HistoryActivitySection({
  view,
  period,
  data,
}: HistoryActivitySectionProps) {
  const [sessionLimit, setSessionLimit] = useState(SESSION_INITIAL);
  const [showAllModels, setShowAllModels] = useState(false);

  useEffect(() => {
    setSessionLimit(SESSION_INITIAL);
    setShowAllModels(false);
  }, [view, period]);

  const buckets = data.activity[period];
  const peak = Math.max(1, ...buckets.map(bucket => bucket.calls));
  const { sessionList, models } = period === 'all' ? data : data.breakdown[period];
  if (view === 'list') {
    const visibleSessions = sessionList.slice(0, sessionLimit);
    const remaining = Math.max(0, sessionList.length - visibleSessions.length);
    return (
      <section className="lens-sec">
        <div className="lens-h2">
          <span>会话列表 · 本次运行观测用量</span>
          <span className="num">{sessionList.length} 项</span>
        </div>
        <ul className="session-list">
          {sessionList.length === 0 && (
            <li className="session-item">
              <div className="session-row" style={{ cursor: 'default' }}>
                <span className="dim">暂无此周期的会话记录</span>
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

  const visibleModels = showAllModels ? models : models.slice(0, MODEL_INITIAL);
  const hiddenModelCount = Math.max(0, models.length - visibleModels.length);

  return (
    <>
      <section className="lens-sec">
        <div className="lens-h2">
          <span>活跃度</span>
          <span className="dim num">
            {period === 'today' ? '今天' : period === '7d' ? '近 7 天' : '近 30 天'} · 本次运行观测
          </span>
        </div>
        {buckets.length ? (
          <div className="heat-today" style={{ gridTemplateColumns: `repeat(${buckets.length}, minmax(0, 1fr))` }}
            role="img" aria-label={`观测到的调用：${buckets.map(b => `${b.label} ${b.calls}`).join('，')}`}>
            {buckets.map(b => <span key={b.label}
              className={`cell l${Math.ceil(4 * b.calls / peak)}`}
              title={`${b.label} · ${b.calls} 次调用`} />)}
          </div>
        ) : <p className="dim">暂无带时间戳的调用记录</p>}
      </section>

      <section className="lens-sec">
        <div className="lens-h2">
          <span>按模型</span>
          <span>本次运行观测</span>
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
        {models.length === 0 && (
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
                  思考 {m.reasoningPct.toFixed(0)}%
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
