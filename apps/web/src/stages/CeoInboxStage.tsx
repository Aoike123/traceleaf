import { useMemo, useState } from 'react';
import type { CeoApprovalCard } from '../lib/bridge.ts';
import { listCeoDigest, listDeptTickets, setAccountCircuitBreaker } from '../lib/bridge.ts';
import type { McnAccount } from '../contracts/os.ts';
import { TIER_NAMES } from '../lib/playbook-resolver.ts';
import { useBridgeAction, useBridgeQuery } from '../lib/use-playbooks.ts';
import type { CeoFixture, SpaceId } from '../lib/workspace-fixtures.ts';
import { Composer, type ComposerQueueItem } from '../shell/Composer.tsx';
import { ChevronIcon, CursorIcon, NavBackIcon, RefreshIcon, ShieldIcon } from '../shell/Icons.tsx';

export interface CeoInboxStageProps {
  tab: CeoTab;
  onChangeTab: (tab: CeoTab) => void;
  fixture: CeoFixture;
  approvals: CeoApprovalCard[];
  accounts: McnAccount[];
  accountError?: string;
  inboxError?: string;
  onAccountsChanged: () => void;
  resolvedApprovals: Record<string, string>;
  runningTaskIds: string[];
  queue: ComposerQueueItem[];
  model: string;
  effort: string;
  route: string;
  modelOptions: string[];
  effortOptions: string[];
  routeOptions: string[];
  parallelCount: number;
  pendingCount: number;
  liveCostUsd: number;
  onResolveApproval: (
    id: string,
    decision: string,
    resolutionPayload?: Record<string, unknown>,
  ) => void;
  onOpenSpace: (space: SpaceId) => void;
  onToggleRunning: (id: string) => void;
  onSend: (text: string) => void;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onChangeModel: (v: string) => void;
  onChangeEffort: (v: string) => void;
  onChangeRoute: (v: string) => void;
}

const CEO_TABS = ['收件箱', '账号产线', '部门日报'] as const;
export type CeoTab = typeof CEO_TABS[number];

export function CeoInboxStage({
  tab, onChangeTab,
  fixture,
  approvals,
  accounts, accountError, inboxError, onAccountsChanged,
  resolvedApprovals,
  runningTaskIds,
  queue,
  model,
  effort,
  route,
  modelOptions,
  effortOptions,
  routeOptions,
  parallelCount,
  pendingCount,
  liveCostUsd,
  onResolveApproval,
  onOpenSpace,
  onToggleRunning,
  onSend,
  onAddQueue,
  onRemoveQueue,
  onChangeModel,
  onChangeEffort,
  onChangeRoute,
}: CeoInboxStageProps) {
  const [openDock, setOpenDock] = useState<Record<string, boolean>>({});
  const runningSet = useMemo(() => new Set(runningTaskIds), [runningTaskIds]);

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <div style={{ display: 'flex', alignItems: 'baseline', minWidth: 0 }}>
            <span className="detail-bar-title">总览</span>
            <span className="detail-bar-sub">{fixture.subtitle}</span>
          </div>
          <span className="detail-bar-status num">
            <span className="ring-pulse" aria-hidden="true" />
            <span>
              {parallelCount} 路并行 · 待审 {pendingCount}
            </span>
          </span>
        </div>
      </div>

      <div className="stage-tabs" role="tablist" aria-label="CEO 部门">
        {CEO_TABS.map((t) => <button key={t} className="tab" role="tab"
          aria-selected={t === tab} onClick={() => onChangeTab(t)}>{t}</button>)}
      </div>
      <div className="detail-scroll">
        <div className="detail-stream-col" role="tabpanel" aria-label={tab}>
          {tab === '账号产线' && <AccountMatrix accounts={accounts} error={accountError} onChange={onAccountsChanged} onInbox={() => onChangeTab('收件箱')} />}
          {tab === '部门日报' && <DepartmentReport />}
          {tab === '收件箱' && <>
          <div className="gate-caption">永久人工门禁 · 发布、预算超限、SOP 灰度与回滚、副作用未明</div>
          {inboxError && <p role="alert">{inboxError}</p>}
          {!inboxError && approvals.length === 0 && <p className="dim">暂无待审批事项</p>}
          {approvals.map((card) => {
            const resolution = resolvedApprovals[card.id];
            const primaryDecision = card.primaryDecision ?? '已核对供应商状态并放行';
            const secondaryDecision =
              card.secondaryDecision ??
              (card.kind === 'ambiguous_alert'
                ? '已人工核对未生效并确认作废'
                : '已暂缓执行');
            const spaceLabel =
              card.spaceLabel ??
              (card.primarySpace === 'code' ? '前往代码工作台' : '前往视频画布');
            return (
              <div
                className={`approval-card ${resolution ? 'is-resolved' : ''}`}
                key={card.id}
              >
                <div className="approval-card-head">
                  <span className="approval-card-title">
                    <ShieldIcon />
                    <span>{card.title}</span>
                  </span>
                  <span className="approval-card-ttl num">{card.waitedLabel}</span>
                </div>
                <div className="approval-card-reason">{card.reason}</div>
                <pre className="approval-card-cmd mono">{card.command}</pre>
                <div className="approval-card-acts">
                  {resolution ? (
                    <span className="approval-resolution">已处置 · {resolution}</span>
                  ) : (
                    <>
                      <button
                        type="button"
                        className="btn-accent-xs"
                        onClick={() =>
                          onResolveApproval(card.id, primaryDecision, card.primaryResolution)
                        }
                      >
                        {card.primaryLabel}
                      </button>
                      {card.secondaryLabel && (
                        <button
                          type="button"
                          className="quiet-btn"
                          onClick={() =>
                            onResolveApproval(card.id, secondaryDecision, card.secondaryResolution)
                          }
                        >
                          {card.secondaryLabel}
                        </button>
                      )}
                      <button
                        type="button"
                        className="quiet-btn"
                        onClick={() => onOpenSpace(card.primarySpace)}
                      >
                        {spaceLabel}
                      </button>
                    </>
                  )}
                </div>
              </div>
            );
          })}

          {/* Compact paused_handoff browser card linking to the full takeover view */}
          <div className="browser-card">
            <div className="browser-handoff-banner">
              <span className="ellipsis">
                <span
                  className="sdot is-warn"
                  style={{ marginRight: 6, verticalAlign: 1 }}
                  aria-hidden="true"
                />
                <strong>paused_handoff</strong> · {fixture.browser.bannerText}
              </span>
              <button
                type="button"
                className="btn-accent-xs"
                onClick={() => onOpenSpace('browser')}
              >
                接管浏览器
              </button>
            </div>
            <div className="browser-toolbar">
              <span className="dim" style={{ fontSize: 11, display: 'inline-flex', gap: 4 }}>
                <span className="icon-btn" title="后退" aria-hidden="true">
                  <NavBackIcon />
                </span>
                <span className="icon-btn" title="刷新" aria-hidden="true">
                  <RefreshIcon />
                </span>
              </span>
              <div className="browser-nav-input ellipsis">{fixture.browser.url}</div>
              <button
                type="button"
                className="btn-xs"
                style={{ height: 21, padding: '0 7px', fontSize: 10.5 }}
                onClick={() => onOpenSpace('browser')}
              >
                全屏
              </button>
            </div>
            <div className="browser-mini-vp">
              <div className="browser-page-mock">
                <b>{fixture.browser.pageTitle}</b>
                <span className="num" style={{ color: '#8d96a5' }}>
                  {fixture.browser.pageDetail}
                </span>
              </div>
              <div className="browser-live-cursor">
                <CursorIcon />
                <span className="browser-cursor-pill">{fixture.browser.cursorLabel}</span>
              </div>
            </div>
          </div>

          {/* Running tasks — clean 1px hairline list */}
          <div>
            <div className="sec-row-head">
              <span>正在运行</span>
              <span className="num">
                {runningTaskIds.length} 项任务 · 实时消耗 ${liveCostUsd.toFixed(2)}
              </span>
            </div>
            <ul className="session-list" style={{ marginTop: 5 }}>
              {fixture.running.map((task) => {
                const active = runningSet.has(task.id);
                return (
                  <li className="session-item" key={task.id}>
                    <div className="session-row">
                      <button
                        type="button"
                        className="session-content"
                        style={{ textAlign: 'left' }}
                        onClick={() => onOpenSpace(task.space)}
                      >
                        <div className="session-main">
                          {active ? (
                            <span className="ring-pulse" aria-hidden="true" />
                          ) : (
                            <span className="sdot is-warn" aria-hidden="true" />
                          )}
                          <span className="row-title ellipsis">{task.title}</span>
                        </div>
                        <div className="session-sub ellipsis">{task.subtitle}</div>
                      </button>
                      <div className="session-actions num">
                        <span>{task.elapsed}</span>
                        <span>${task.costUsd.toFixed(2)}</span>
                        <button
                          type="button"
                          className="quiet-btn"
                          onClick={() => onToggleRunning(task.id)}
                        >
                          {active ? '暂停' : '恢复'}
                        </button>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          </div>
          </>}
        </div>
      </div>

      <div className="detail-bottom-wrap">
        <div className="detail-bottom-inner">
          {tab === '收件箱' && <div className="detail-dock-card">
            {fixture.dock.map((line) => {
              const open = !!openDock[line.id];
              return (
                <div key={line.id} className="dock-line-wrap">
                  <button
                    type="button"
                    className="dock-line"
                    aria-expanded={open}
                    onClick={() =>
                      setOpenDock((prev) => ({ ...prev, [line.id]: !prev[line.id] }))
                    }
                  >
                    <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                      <span
                        style={{
                          display: 'inline-flex',
                          transform: open ? 'rotate(90deg)' : 'none',
                          transition: 'transform .15s var(--ease)',
                        }}
                      >
                        <ChevronIcon className="chev" size={12} />
                      </span>
                      <span>{line.label}</span>
                    </span>
                    <span className="num">{line.meta}</span>
                  </button>
                  {open && (
                    <div className="dock-line-body mono">
                      {line.detail.map((d) => (
                        <span key={d}>{d}</span>
                      ))}
                    </div>
                  )}
                </div>
              );
            })}
          </div>}

          <Composer
            placeholder="给 @视频导演 或 @代码架构 派发任务…"
            queue={queue}
            model={model}
            effort={effort}
            route={route}
            modelOptions={modelOptions}
            effortOptions={effortOptions}
            routeOptions={routeOptions}
            onSend={onSend}
            onAddQueue={onAddQueue}
            onRemoveQueue={onRemoveQueue}
            onChangeModel={onChangeModel}
            onChangeEffort={onChangeEffort}
            onChangeRoute={onChangeRoute}
          />
        </div>
      </div>
    </section>
  );
}

function AccountMatrix({ accounts, error, onChange, onInbox }: {
  accounts: McnAccount[]; error?: string; onChange: () => void; onInbox: () => void;
}) {
  const action = useBridgeAction();
  return <>
    <div className="table-scroll"><table className="ops-table"><thead><tr>
      <th>账号 / 方案</th><th>今日 / 上限</th><th>本月 / 上限</th><th>硬预算熔断</th>
    </tr></thead><tbody>{accounts.map((a) => {
      const breached = a.daily_spend_usd >= a.daily_cap_usd || a.monthly_spend_usd >= a.monthly_cap_usd;
      return <tr key={a.id}><th scope="row">{a.name}<small>{TIER_NAMES[a.tier_id]}</small></th>
        <td className="num">${a.daily_spend_usd.toFixed(2)} / ${a.daily_cap_usd.toFixed(2)}</td>
        <td className="num">${a.monthly_spend_usd.toFixed(2)} / ${a.monthly_cap_usd.toFixed(2)}</td>
        <td><span>{breached ? '已触线' : a.frozen ? '已冻结' : '运行中'}</span>{' '}
          {breached ? <button className="btn-xs" onClick={onInbox}>查看审批</button> :
            <button className="btn-xs" disabled={action.busy} onClick={() => action.run(async () => {
              await setAccountCircuitBreaker(a.id, !a.frozen); onChange();
            })}>{a.frozen ? '恢复派单' : '冻结派单'}</button>}
        </td></tr>;
    })}</tbody></table></div>
    {(action.error || error) && <p role="alert">{action.error || error}</p>}
    <h3 className="section-title">内容排期</h3>
    <ul className="plain-list">{accounts.flatMap((a) => a.calendar.map((s) => ({ account: a.name, ...s })))
      .sort((a, b) => a.scheduled_at_ms - b.scheduled_at_ms).map((s) => <li key={s.project_id}>
        <div><strong>{s.title}</strong><small>{s.account} · {s.status}</small></div>
        <time className="num" dateTime={new Date(s.scheduled_at_ms).toISOString()}>{new Date(s.scheduled_at_ms).toLocaleString('zh-CN', { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })}</time>
      </li>)}</ul>
  </>;
}

function DepartmentReport() {
  const [revision, setRevision] = useState(0);
  const digest = useBridgeQuery(listCeoDigest, revision);
  const tickets = useBridgeQuery(listDeptTickets, revision);
  const states = { queued: '待接手', active: '处理中', blocked: '阻塞', done: '已交付' };
  return <>
    <div className="ops-line"><h3 className="section-title">部门日报 <small>DepartmentHeadLoop · 零 Token 扫描</small></h3>
      <button className="btn-xs" onClick={() => setRevision((r) => r + 1)}>刷新日报</button></div>
    <div className="table-scroll"><table className="ops-table"><thead><tr><th>部门</th><th>完成</th><th>处理中</th><th>阻塞</th><th>输出正文</th><th>思考</th></tr></thead>
      <tbody>{digest.data?.map((d) => <tr key={d.department}><th scope="row">{d.department}</th><td>{d.completed}</td><td>{d.pending}</td>
        <td>{d.blocked}</td><td>{d.output_tokens}</td><td>{d.reasoning_tokens}</td></tr>)}</tbody></table></div>
    <h3 className="section-title">跨部门交接工单</h3>
    <ul className="plain-list">{tickets.data?.map((t) => <li key={t.id}>
      <div><strong>{t.title}</strong><small>{t.id} · {t.from_dept} → {t.to_dept}</small></div><span>{states[t.state]}</span>
    </li>)}</ul>
    {(digest.error || tickets.error) && <p role="alert">{digest.error || tickets.error}</p>}
  </>;
}
