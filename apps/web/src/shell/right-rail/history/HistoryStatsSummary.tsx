import type { HistoryPeriodId, HistoryPeriodStatsModel } from '../../../lib/telemetry-models.ts';
import { formatCompact } from '../formatters.ts';

export interface HistoryStatsSummaryProps {
  period: HistoryPeriodId;
  onChangePeriod: (period: HistoryPeriodId) => void;
  stats: HistoryPeriodStatsModel;
  isTauriMode?: boolean;
}

const PERIOD_OPTIONS: ReadonlyArray<readonly [HistoryPeriodId, string]> = [
  ['today', '今天'],
  ['7d', '7 天'],
  ['30d', '30 天'],
  ['all', '全部'],
];

export function HistoryStatsSummary({
  period,
  onChangePeriod,
  stats,
  isTauriMode,
}: HistoryStatsSummaryProps) {
  return (
    <section className="lens-sec history-body">
      <div
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
        }}
      >
        <div className="period-bar" role="group" aria-label="统计周期">
          {PERIOD_OPTIONS.map(([id, label]) => (
            <button
              key={id}
              type="button"
              className="pill"
              aria-pressed={period === id}
              onClick={() => onChangePeriod(id)}
            >
              {label}
            </button>
          ))}
        </div>
        <span className="lbl" title="官网实时价格未经确认">内置价目表</span>
      </div>

      {stats.coverage === 'unavailable' ? (
        <p className="dim" role="status">尚无此周期的已确认用量</p>
      ) : (
        <>
          <div style={{ marginTop: 12 }}>
            {stats.coverage === 'observed' && <p className="lbl">仅统计本次运行收到的调用，周期总量未经确认</p>}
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
              <div className="lbl">{stats.coverage === 'observed' ? '已计价调用费用' : isTauriMode ? '累计费用' : '估算费用'}</div>
              <div className="v num">${stats.costUsd.toFixed(2)}</div>
            </div>
          </div>

          {stats.coverage === 'ledger' && <div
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
          </div>}
        </>
      )}
    </section>
  );
}
