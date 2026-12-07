/**
 * MCN Account budget matrix with daily/monthly utilization bars and release schedule.
 */
import { useState } from 'react';
import type { McnAccount } from '../../contracts/os.ts';
import { setAccountCircuitBreaker } from '../../lib/bridge.ts';
import { humanizeTier } from '../../lib/humanize.ts';
import { useBridgeAction } from '../../lib/use-playbooks.ts';

export interface AccountMatrixPaneProps {
  accounts: McnAccount[];
  error?: string;
  onChange: () => void;
  onInbox: () => void;
}

function utilizationClass(ratio: number): string {
  if (ratio >= 1) return 'is-crit';
  if (ratio >= 0.75) return 'is-warn';
  return '';
}

export function AccountMatrixPane({ accounts, error, onChange, onInbox }: AccountMatrixPaneProps) {
  const action = useBridgeAction();
  const [confirmPauseId, setConfirmPauseId] = useState<string | null>(null);
  const calendarItems = accounts
    .flatMap((a) => a.calendar.map((s) => ({ account: a.name, ...s })))
    .sort((a, b) => a.scheduled_at_ms - b.scheduled_at_ms);

  return (
    <>
      {error && (
        <div className="error-banner" role="alert">
          <span>{error}</span>
          <button type="button" className="btn-xs" onClick={onChange}>
            重试加载
          </button>
        </div>
      )}
      {accounts.length === 0 ? (
        <div className="all-clear-line">
          <span>暂无账号额度产线配置，请在「引擎与模型」接入后刷新。</span>
        </div>
      ) : (
        <div className="table-scroll">
          <table className="ops-table">
            <thead>
              <tr>
                <th>账号 / 档位</th>
                <th>今日 / 上限</th>
                <th>本月 / 上限</th>
                <th>预算保护</th>
              </tr>
            </thead>
            <tbody>
              {accounts.map((a) => {
                const dailyRatio = a.daily_cap_usd > 0 ? a.daily_spend_usd / a.daily_cap_usd : 0;
                const monthlyRatio = a.monthly_cap_usd > 0 ? a.monthly_spend_usd / a.monthly_cap_usd : 0;
                const breached = dailyRatio >= 1 || monthlyRatio >= 1;
                const statusDot = breached ? 'is-crit' : a.frozen ? 'is-idle' : 'is-ok';
                const confirming = confirmPauseId === a.id;

                return (
                  <tr key={a.id}>
                    <th scope="row">
                      {a.name}
                      <small>{humanizeTier(a.tier_id)}</small>
                    </th>
                    <td className="num">
                      <div>
                        ${a.daily_spend_usd.toFixed(2)} / ${a.daily_cap_usd.toFixed(2)}
                      </div>
                      <div className="budget-meter-track" aria-hidden="true">
                        <div
                          className={`budget-meter-fill ${utilizationClass(dailyRatio)}`}
                          style={{ width: `${Math.min(100, Math.round(dailyRatio * 100))}%` }}
                        />
                      </div>
                    </td>
                    <td className="num">
                      <div>
                        ${a.monthly_spend_usd.toFixed(2)} / ${a.monthly_cap_usd.toFixed(2)}
                      </div>
                      <div className="budget-meter-track" aria-hidden="true">
                        <div
                          className={`budget-meter-fill ${utilizationClass(monthlyRatio)}`}
                          style={{ width: `${Math.min(100, Math.round(monthlyRatio * 100))}%` }}
                        />
                      </div>
                    </td>
                    <td>
                      <div className="action-row">
                        <span className="status-chip">
                          <span className={`sdot ${statusDot}`} aria-hidden="true" />
                          <span>{breached ? '已达上限' : a.frozen ? '已暂停' : '正常'}</span>
                        </span>
                        {breached ? (
                          <button type="button" className="btn-xs" onClick={onInbox}>
                            去审批
                          </button>
                        ) : confirming ? (
                          <>
                            <button
                              type="button"
                              className="btn-danger"
                              disabled={action.busy}
                              onClick={() =>
                                void action.run(async () => {
                                  await setAccountCircuitBreaker(a.id, true);
                                  setConfirmPauseId(null);
                                  onChange();
                                })
                              }
                            >
                              确认暂停
                            </button>
                            <button
                              type="button"
                              className="quiet-btn"
                              onClick={() => setConfirmPauseId(null)}
                            >
                              取消
                            </button>
                          </>
                        ) : (
                          <button
                            type="button"
                            className="btn-xs"
                            disabled={action.busy}
                            onClick={() => {
                              if (!a.frozen) {
                                setConfirmPauseId(a.id);
                                return;
                              }
                              void action.run(async () => {
                                await setAccountCircuitBreaker(a.id, false);
                                onChange();
                              });
                            }}
                          >
                            {a.frozen ? '恢复派活' : '暂停派活'}
                          </button>
                        )}
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      {action.error && <div className="error-banner" role="alert">{action.error}</div>}
      <h3 className="section-title">内容排期</h3>
      {calendarItems.length === 0 ? (
        <div className="dim" style={{ fontSize: 12 }}>当前暂无排期发布项目</div>
      ) : (
        <ul className="plain-list">
          {calendarItems.map((s) => (
            <li key={s.project_id}>
              <div>
                <strong>{s.title}</strong>
                <small>
                  {s.account} · {s.status}
                </small>
              </div>
              <time className="num" dateTime={new Date(s.scheduled_at_ms).toISOString()}>
                {new Date(s.scheduled_at_ms).toLocaleString('zh-CN', {
                  month: 'short',
                  day: 'numeric',
                  hour: '2-digit',
                  minute: '2-digit',
                })}
              </time>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}
