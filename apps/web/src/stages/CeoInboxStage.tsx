import { useState } from 'react';
import type { CeoApprovalCard } from '../lib/bridge.ts';
import type { CeoFixture, SpaceId } from '../lib/workspace-fixtures.ts';
import { Composer, type ComposerQueueItem } from '../shell/Composer.tsx';
import { ChevronIcon, CursorIcon, NavBackIcon, RefreshIcon, ShieldIcon } from '../shell/Icons.tsx';

export interface CeoInboxStageProps {
  fixture: CeoFixture;
  approvals?: CeoApprovalCard[];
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

export function CeoInboxStage({
  fixture,
  approvals,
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
  const approvalCards: CeoApprovalCard[] = approvals ?? fixture.approvals;

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <div style={{ display: 'flex', alignItems: 'baseline', minWidth: 0 }}>
            <span className="detail-bar-title">收件箱</span>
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

      <div className="detail-scroll">
        <div className="detail-stream-col">
          {approvalCards.map((card) => {
            const resolution = resolvedApprovals[card.id];
            const primaryDecision = card.primaryDecision ?? '已核对供应商状态并放行';
            const secondaryDecision =
              card.secondaryDecision ??
              (card.kind === 'ambiguous_alert'
                ? '已人工核对未生效并确认作废'
                : '已标记为待重跑');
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
                const active = runningTaskIds.includes(task.id);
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
        </div>
      </div>

      <div className="detail-bottom-wrap">
        <div className="detail-bottom-inner">
          <div className="detail-dock-card">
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
          </div>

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
