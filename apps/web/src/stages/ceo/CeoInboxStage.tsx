/**
 * CEO Overview stage: plain-language approval queue with progressive disclosure
 * (technical details collapsed by default), category filters, browser handoff preview,
 * active tasks list, and global task composer.
 */
import { useMemo, useState } from 'react';
import { useOptionalWorkbench } from '../../app/WorkbenchContext.tsx';
import type {
  CeoViewData,
  McnAccount,
  RunningTaskSeed,
  SpaceId,
} from '../../contracts/os.ts';
import type { BrowserMode, CeoApprovalCard } from '../../lib/bridge.ts';
import { Composer, type ComposerQueueItem } from '../../shell/Composer.tsx';
import {
  ChevronIcon,
  ShieldIcon,
} from '../../shell/Icons.tsx';
import { useInlineBrowser } from '../../shell/InlineBrowserCard.tsx';
import { AccountMatrixPane } from './AccountMatrixPane.tsx';
import { DepartmentReportPane } from './DepartmentReportPane.tsx';

export interface CeoInboxStageProps {
  tab: CeoTab;
  onChangeTab: (tab: CeoTab) => void;
  viewData: CeoViewData;
  runningTasks?: RunningTaskSeed[];
  kernelConnected?: boolean;
  approvals: CeoApprovalCard[];
  accounts: McnAccount[];
  accountError?: string;
  inboxError?: string;
  onAccountsChanged: () => void;
  resolvedApprovals: Record<string, string>;
  runningTaskIds: string[];
  browserState: BrowserMode;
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
export type CeoTab = (typeof CEO_TABS)[number];

export function CeoInboxStage({
  tab,
  onChangeTab,
  viewData,
  runningTasks,
  kernelConnected,
  approvals,
  accounts,
  accountError,
  inboxError,
  onAccountsChanged,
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
  const [openDetails, setOpenDetails] = useState<Record<string, boolean>>({});
  const [deptFilter, setDeptFilter] = useState<'all' | 'video' | 'code'>('all');
  const [showAllCards, setShowAllCards] = useState(false);
  const [approvalFilter, setApprovalFilter] = useState<'pending' | 'all'>('all');
  const runningSet = useMemo(() => new Set(runningTaskIds), [runningTaskIds]);
  const hasResolved = Object.keys(resolvedApprovals).length > 0;

  const filteredApprovals = useMemo(() => {
    return approvals.filter((c) => {
      if (approvalFilter === 'pending' && resolvedApprovals[c.id]) return false;
      if (deptFilter !== 'all' && c.primarySpace !== deptFilter) return false;
      return true;
    });
  }, [approvalFilter, approvals, deptFilter, resolvedApprovals]);

  const visibleApprovals = showAllCards
    ? filteredApprovals
    : filteredApprovals.slice(0, 3);
  const hiddenCount = Math.max(0, filteredApprovals.length - visibleApprovals.length);

  const tasks = runningTasks ?? viewData.running;
  const activeRunningCount = kernelConnected ? parallelCount : runningTaskIds.length;
  const workbench = useOptionalWorkbench();
  const selectedThread = workbench?.threads.find(
    (thread) => thread.id === workbench.activeThreadId && !thread.archived,
  );
  const browserThread = selectedThread ?? workbench?.threads.find(
    (thread) => thread.studio_id === (route.includes('代码') ? 'code' : 'video') && !thread.archived,
  );
  const browser = useInlineBrowser(
    tab === '收件箱' ? browserThread?.id : null,
    browserThread?.status === 'running',
  );
  const browserMessages = browserThread?.id === workbench?.derived.activeCodeThread?.id
    ? workbench?.codeMessages
    : browserThread?.id === workbench?.derived.activeVideoThread?.id
      ? workbench?.assistantMessages
      : undefined;
  const browserPrompt = browserMessages?.findLast((message) => message.role === 'user')?.text;

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <div style={{ display: 'flex', alignItems: 'baseline', minWidth: 0 }}>
            <span className="detail-bar-title">待办与总览</span>
            <span className="detail-bar-sub">{viewData.subtitle}</span>
          </div>
          <span className="detail-bar-status num">
            <span className="ring-pulse" aria-hidden="true" />
            <span>
              {parallelCount} 项进行中 · 待确认 {pendingCount}
            </span>
          </span>
        </div>
      </div>

      <div className="stage-tabs" role="tablist" aria-label="总览分类">
        {CEO_TABS.map((t) => (
          <button
            key={t}
            type="button"
            className="tab"
            role="tab"
            aria-selected={t === tab}
            onClick={() => onChangeTab(t)}
          >
            {t}
          </button>
        ))}
      </div>

      <div className="detail-scroll">
        <div className="detail-stream-col" role="tabpanel" aria-label={tab}>
          {tab === '账号产线' && (
            <AccountMatrixPane
              accounts={accounts}
              error={accountError}
              onChange={onAccountsChanged}
              onInbox={() => onChangeTab('收件箱')}
            />
          )}
          {tab === '部门日报' && <DepartmentReportPane />}
          {tab === '收件箱' && (
            <>
              <div className="stage-toolbar">
                <div className="gate-caption">
                  重要决定前由你拍板 · 涉及发布、预算调整、流程更新或结果未确认事项
                </div>
                <div className="period-bar" role="group" aria-label="筛选待确认事项">
                  {(
                    [
                      ['all', '全部'],
                      ['video', '视频'],
                      ['code', '代码'],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      className="pill"
                      aria-selected={deptFilter === id}
                      onClick={() => setDeptFilter(id)}
                    >
                      {label}
                    </button>
                  ))}
                  {hasResolved && (
                    <button
                      type="button"
                      className="pill"
                      aria-selected={approvalFilter === 'pending'}
                      onClick={() =>
                        setApprovalFilter((prev) => (prev === 'pending' ? 'all' : 'pending'))
                      }
                    >
                      只看未处理 ({pendingCount})
                    </button>
                  )}
                </div>
              </div>

              {inboxError && <p role="alert">{inboxError}</p>}
              {!inboxError && pendingCount === 0 && (
                <div className="all-clear-line">
                  <span>
                    <span
                      className="sdot is-ok"
                      style={{ marginRight: 6, verticalAlign: 1 }}
                      aria-hidden="true"
                    />
                    当前没有需要你确认的卡点，所有任务都在顺利推进
                  </span>
                  {hasResolved && approvalFilter === 'pending' && (
                    <button
                      type="button"
                      className="quiet-btn"
                      onClick={() => setApprovalFilter('all')}
                    >
                      查看已处理记录
                    </button>
                  )}
                </div>
              )}

              {visibleApprovals.map((card) => {
                const resolution = resolvedApprovals[card.id];
                const detailOpen = !!openDetails[card.id];
                const primaryDecision = card.primaryDecision ?? '已人工核对并确认放行';
                const secondaryDecision =
                  card.secondaryDecision ??
                  (card.kind === 'ambiguous_alert'
                    ? '已人工核对未生效并确认作废'
                    : '已暂缓处理');
                const spaceLabel =
                  card.spaceLabel ??
                  (card.primarySpace === 'code' ? '查看代码改动' : '查看视频画面');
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
                    {detailOpen && (
                      <pre className="approval-card-cmd mono">{card.command}</pre>
                    )}
                    <div className="approval-card-acts">
                      {resolution ? (
                        <span className="approval-resolution">已处理 · {resolution}</span>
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
                                onResolveApproval(
                                  card.id,
                                  secondaryDecision,
                                  card.secondaryResolution,
                                )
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
                      {card.command && (
                        <button
                          type="button"
                          className="quiet-btn"
                          style={{ marginLeft: 'auto', fontSize: 11 }}
                          aria-expanded={detailOpen}
                          onClick={() =>
                            setOpenDetails((prev) => ({
                              ...prev,
                              [card.id]: !prev[card.id],
                            }))
                          }
                        >
                          {detailOpen ? '收起详情' : '查看详情'}
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}

              {(hiddenCount > 0 || (showAllCards && filteredApprovals.length > 3)) && (
                <div style={{ display: 'flex', justifyContent: 'center' }}>
                  <button
                    type="button"
                    className="btn-xs"
                    onClick={() => setShowAllCards((v) => !v)}
                  >
                    {showAllCards
                      ? '收起部分待确认事项'
                      : `展开其余 ${hiddenCount} 项待确认事项`}
                  </button>
                </div>
              )}

              {browser.expanded && browserPrompt && <div className="stream-prompt-bubble">{browserPrompt}</div>}
              {browser.card}
              {browser.notice}

              {/* Running tasks */}
              <div>
                <div className="sec-row-head">
                  <span>正在进行的工作</span>
                  <span className="num">
                    {activeRunningCount} 项进行中 · 累计花费 ${liveCostUsd.toFixed(2)}
                  </span>
                </div>
                <ul className="session-list" style={{ marginTop: 5 }}>
                  {tasks.length === 0 && (
                    <li className="session-item">
                      <div className="session-row" style={{ cursor: 'default' }}>
                        <span className="dim">当前暂无进行中的后台任务</span>
                      </div>
                    </li>
                  )}
                  {tasks.map((task) => {
                    const active = kernelConnected
                      ? task.state === 'running'
                      : runningSet.has(task.id);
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
                            {kernelConnected ? (
                              <span className="attribution-pill">
                                {active ? '执行中' : '待确认'}
                              </span>
                            ) : (
                              <button
                                type="button"
                                className="quiet-btn"
                                onClick={() => onToggleRunning(task.id)}
                              >
                                {active ? '暂停' : '继续'}
                              </button>
                            )}
                          </div>
                        </div>
                      </li>
                    );
                  })}
                </ul>
              </div>
            </>
          )}
        </div>
      </div>

      <div className="detail-bottom-wrap">
        <div className="detail-bottom-inner">
          {tab === '收件箱' && viewData.dock.length > 0 && (
            <div className="detail-dock-card">
              {viewData.dock.map((line) => {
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
            </div>
          )}

          <Composer
            placeholder="直接下达新任务，例如「把发布会视频片头剪紧凑一点」或「检查代码改动」…"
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
            browserTrigger={tab === '收件箱' ? browser.trigger : undefined}
          />
        </div>
      </div>
    </section>
  );
}
