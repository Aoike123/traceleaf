import { useEffect, useMemo, useState } from 'react';
import type { SpaceId } from '../../contracts/os.ts';
import type { CeoApprovalCard } from '../../lib/bridge.ts';
import { ShieldIcon } from '../../shell/Icons.tsx';

export interface ApprovalQueueSectionProps {
  approvals: CeoApprovalCard[];
  resolvedApprovals: Record<string, string>;
  pendingCount: number;
  inboxError?: string;
  onRetryInbox?: () => void;
  onResolveApproval: (
    id: string,
    decision: string,
    resolutionPayload?: Record<string, unknown>,
  ) => void;
  onOpenSpace: (space: SpaceId) => void;
}

export function ApprovalQueueSection({
  approvals,
  resolvedApprovals,
  pendingCount,
  inboxError,
  onRetryInbox,
  onResolveApproval,
  onOpenSpace,
}: ApprovalQueueSectionProps) {
  const [openDetails, setOpenDetails] = useState<Record<string, boolean>>({});
  const [deptFilter, setDeptFilter] = useState<'all' | 'video' | 'code'>('all');
  const [showAllCards, setShowAllCards] = useState(false);
  const [approvalFilter, setApprovalFilter] = useState<'pending' | 'all'>('all');
  const [cardMenu, setCardMenu] = useState<{ x: number; y: number; card: CeoApprovalCard } | null>(null);

  const hasResolved = Object.keys(resolvedApprovals).length > 0;

  useEffect(() => {
    if (!cardMenu) return;
    const close = () => setCardMenu(null);
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') setCardMenu(null); };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [cardMenu]);

  const filteredApprovals = useMemo(() => {
    return approvals.filter((c) => {
      if (approvalFilter === 'pending' && resolvedApprovals[c.id]) return false;
      if (deptFilter !== 'all' && c.primarySpace !== deptFilter) return false;
      return true;
    });
  }, [approvalFilter, approvals, deptFilter, resolvedApprovals]);

  const visibleApprovals = showAllCards ? filteredApprovals : filteredApprovals.slice(0, 3);
  const hiddenCount = Math.max(0, filteredApprovals.length - visibleApprovals.length);

  return (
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

      {inboxError && (
        <div className="error-banner" role="alert">
          <span>{inboxError}</span>
          {onRetryInbox && (
            <button type="button" className="btn-xs" onClick={onRetryInbox}>
              重试加载
            </button>
          )}
        </div>
      )}

      {!inboxError && pendingCount === 0 && (
        <div className="all-clear-line">
          <span>
            <span className="sdot is-ok" style={{ marginRight: 6, verticalAlign: 1 }} aria-hidden="true" />
            当前没有需要你确认的卡点，所有任务都在顺利推进
          </span>
          {hasResolved && approvalFilter === 'pending' && (
            <button type="button" className="quiet-btn" onClick={() => setApprovalFilter('all')}>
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
          (card.kind === 'ambiguous_alert' ? '已人工核对未生效并确认作废' : '已暂缓处理');
        const spaceLabel =
          card.spaceLabel ?? (card.primarySpace === 'code' ? '查看代码改动' : '查看视频画面');

        return (
          <div
            className={`approval-card ${resolution ? 'is-resolved' : ''}`}
            key={card.id}
            onContextMenu={(e) => {
              e.preventDefault();
              setCardMenu({ x: e.clientX, y: e.clientY, card });
            }}
          >
            <div className="approval-card-head">
              <span className="approval-card-title">
                <ShieldIcon />
                <span>{card.title}</span>
              </span>
              <span className="approval-card-ttl num">{card.waitedLabel}</span>
            </div>
            <div className="approval-card-reason">{card.reason}</div>
            {detailOpen && <pre className="approval-card-cmd mono">{card.command}</pre>}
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
              {card.command && (
                <button
                  type="button"
                  className="quiet-btn"
                  style={{ marginLeft: 'auto', fontSize: 11.5 }}
                  aria-expanded={detailOpen}
                  onClick={() =>
                    setOpenDetails((prev) => ({ ...prev, [card.id]: !prev[card.id] }))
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
            {showAllCards ? '收起部分待确认事项' : `展开其余 ${hiddenCount} 项待确认事项`}
          </button>
        </div>
      )}

      {cardMenu && (
        <div
          className="vw-context-menu"
          role="menu"
          style={{
            left: Math.min(cardMenu.x, window.innerWidth - 180),
            top: Math.min(cardMenu.y, window.innerHeight - 130),
          }}
          onClick={(e) => e.stopPropagation()}
        >
          {!resolvedApprovals[cardMenu.card.id] && (
            <button
              type="button"
              role="menuitem"
              className="vw-context-menu-item"
              onClick={() => {
                const c = cardMenu.card;
                setCardMenu(null);
                onResolveApproval(c.id, c.primaryDecision ?? '已人工核对并确认放行', c.primaryResolution);
              }}
            >
              {cardMenu.card.primaryLabel}
            </button>
          )}
          <button
            type="button"
            role="menuitem"
            className="vw-context-menu-item"
            onClick={() => {
              const sp = cardMenu.card.primarySpace;
              setCardMenu(null);
              onOpenSpace(sp);
            }}
          >
            前往对应工作区
          </button>
        </div>
      )}
    </>
  );
}
