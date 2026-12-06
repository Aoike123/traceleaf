/**
 * History telemetry pane: period breakdowns, 30-day activity heatmap,
 * session list, and per-model token attribution with output/reasoning separated.
 */
import type { TauriHistoryFixture } from '../../lib/bridge.ts';
import type {
  HistoryFixture,
  HistoryPeriodId,
  HistoryViewId,
} from '../../lib/workspace-fixtures.ts';
import { formatCompact } from './formatters.ts';

export interface HistoryPaneProps {
  fixture: HistoryFixture | TauriHistoryFixture;
  isTauriMode?: boolean;
  view: HistoryViewId;
  period: HistoryPeriodId;
  priceSynced: boolean;
  onChangeView: (v: HistoryViewId) => void;
  onChangePeriod: (p: HistoryPeriodId) => void;
  onSyncPrice: () => void;
}

const HEAT_SWATCH_COLORS = [
  'var(--cell-empty)',
  'color-mix(in srgb, var(--accent) 32%, transparent)',
  'color-mix(in srgb, var(--accent) 55%, transparent)',
  'color-mix(in srgb, var(--accent) 78%, transparent)',
  'var(--accent)',
] as const;

export function HistoryPane({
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
                {HEAT_SWATCH_COLORS.map((bg) => (
                  <i
                    key={bg}
                    style={{
                      width: 9,
                      height: 9,
                      borderRadius: 2,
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
                <div
                  className="hbar"
                  role="img"
                  aria-label={`输入 ${m.inputPct.toFixed(1)}%，缓存 ${m.cachePct.toFixed(1)}%，输出正文 ${m.outputPct.toFixed(1)}%，思考 ${m.reasoningPct.toFixed(1)}%`}
                >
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
