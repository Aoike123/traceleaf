import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from 'react';
import { createPortal } from 'react-dom';
import { useEscapeLayer } from '../app/contexts/ShellNavigationContext.tsx';
import {
  useKernelSession,
  useOperationsCatalog,
  useShellNavigation,
} from '../app/WorkbenchContext.tsx';
import type { CeoApprovalCard } from '../lib/bridge/types.ts';
import { CloseIcon, ExternalIcon } from './Icons.tsx';
import { getOrCreateDarkroomPortalRoot } from './shellTelemetryHelpers.ts';

export function PendingAttentionDrawer() {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const session = useKernelSession();
  const [busyId, setBusyId] = useState<string | null>(null);
  const [errorById, setErrorById] = useState<
    Record<string, { message: string; decision: string; payload?: Record<string, unknown> }>
  >({});

  const drawerRef = useRef<HTMLElement | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const wasOpenRef = useRef(false);

  useEscapeLayer(
    2,
    nav.pendingDrawerOpen,
    () => {
      nav.setPendingDrawerOpen(false);
      return true;
    },
    'pending-drawer',
    drawerRef,
  );

  useLayoutEffect(() => {
    if (nav.pendingDrawerOpen && !wasOpenRef.current) {
      wasOpenRef.current = true;
      openerRef.current =
        document.activeElement instanceof HTMLElement ? document.activeElement : null;
      const container = drawerRef.current;
      if (container) {
        const firstFocusable = container.querySelector<HTMLElement>(
          'button:not([disabled]), a[href], input:not([disabled]), textarea:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])',
        );
        (firstFocusable ?? container).focus({ preventScroll: true });
      }
    }
  }, [nav.pendingDrawerOpen]);

  // Runs after App.tsx's useLayoutEffect clears `inert` on `.app-shell-root`.
  useEffect(() => {
    if (!nav.pendingDrawerOpen && wasOpenRef.current) {
      wasOpenRef.current = false;
      const target = openerRef.current;
      openerRef.current = null;
      if (nav.paletteOpen) return;
      const active = typeof document !== 'undefined' ? document.activeElement : null;
      const ownedByDrawer =
        active === null ||
        active.tagName === 'BODY' ||
        active.tagName === 'HTML' ||
        Boolean(drawerRef.current?.contains(active));
      if (ownedByDrawer && target && target.isConnected) {
        target.focus({ preventScroll: true });
      }
    }
  }, [nav.paletteOpen, nav.pendingDrawerOpen]);

  const handleDrawerKeyDown = (e: ReactKeyboardEvent<HTMLElement>) => {
    if (e.key !== 'Tab') return;
    const container = drawerRef.current;
    if (!container) return;
    const focusables = Array.from(
      container.querySelectorAll<HTMLElement>(
        'a[href], button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ),
    ).filter((el) => {
      const style = window.getComputedStyle(el);
      return style.display !== 'none' && style.visibility !== 'hidden';
    });
    if (focusables.length === 0) {
      e.preventDefault();
      container.focus({ preventScroll: true });
      return;
    }
    const first = focusables[0]!;
    const last = focusables[focusables.length - 1]!;
    const active = document.activeElement;
    if (e.shiftKey) {
      if (active === first || active === container || !container.contains(active)) {
        e.preventDefault();
        last.focus();
      }
    } else if (active === last || !container.contains(active)) {
      e.preventDefault();
      first.focus();
    }
  };

  const pendingCards = useMemo(
    () =>
      session.derived.approvalCards.filter((card) => !ops.resolvedApprovals[card.id]),
    [ops.resolvedApprovals, session.derived.approvalCards],
  );

  const portalTarget = nav.pendingDrawerOpen ? getOrCreateDarkroomPortalRoot() : null;
  if (!nav.pendingDrawerOpen || !portalTarget) return null;

  const locateOrigin = (card: CeoApprovalCard) => {
    if (card.unverifiedSource && !card.workspaceId && !card.methodId) {
      return;
    }
    nav.setPendingDrawerOpen(false);
    if (card.primarySpace === 'workshop' || card.methodId) {
      nav.setDeepLinkTarget({
        methodId: card.methodId ?? null,
        methodVersion: card.methodVersion ?? null,
        mediaJobId: card.mediaJobId ?? null,
      });
      nav.setActiveOverlay('combo_hub');
      return;
    }
    if (card.mediaJobId) {
      nav.setDeepLinkTarget({ mediaJobId: card.mediaJobId });
    }
    const studioId = card.studioId ?? card.primarySpace;
    const matchedThread = card.threadId
      ? session.threads.find((t) => t.id === card.threadId)
      : undefined;
    const matchedVideo =
      studioId === 'video' && card.workspaceId
        ? ops.videoProjects.find(
            (p) => p.workspaceId === card.workspaceId || p.id === card.workspaceId,
          )
        : undefined;
    const matchedWorktree =
      studioId === 'code'
        ? matchedThread?.isolation_ref ??
          ops.codeProjects.find((g) => !card.workspaceId || g.workspaceId === card.workspaceId)
            ?.worktrees[0]?.id ??
          null
        : null;

    session.jumpToTarget({
      studioId,
      workspaceId: card.workspaceId ?? null,
      threadId: card.threadId ?? null,
      employeeId: matchedThread?.employee_id ?? undefined,
      videoProject: matchedVideo,
      worktreeId: matchedWorktree,
    });
  };

  const submitResolution = async (
    card: CeoApprovalCard,
    decision: string,
    payload?: Record<string, unknown>,
  ) => {
    if (busyId) return;
    setBusyId(card.id);
    try {
      const res = await session.actions.handleResolveApproval(card.id, decision, payload);
      if (res && !res.ok) {
        setErrorById((prev) => ({
          ...prev,
          [card.id]: {
            message: res.error || '提交确认失败，请重试',
            decision,
            payload,
          },
        }));
      } else {
        setErrorById((prev) => {
          if (!(card.id in prev)) return prev;
          const next = { ...prev };
          delete next[card.id];
          return next;
        });
      }
    } finally {
      setBusyId(null);
    }
  };

  const workspaceLabel = (card: CeoApprovalCard) => {
    if (!card.workspaceId) return card.department;
    const vp = ops.videoProjects.find(
      (p) => p.workspaceId === card.workspaceId || p.id === card.workspaceId,
    );
    if (vp) return vp.label;
    const cg = ops.codeProjects.find(
      (g) => g.workspaceId === card.workspaceId || g.id === card.workspaceId,
    );
    if (cg) return cg.label;
    const ws = ops.tauriWorkspaces.find((w) => w.id === card.workspaceId);
    return ws?.display_name ?? card.workspaceId;
  };

  return createPortal(
    <div
      className="vw-modal-scrim"
      role="presentation"
      onClick={(e) => {
        if (e.target === e.currentTarget) nav.setPendingDrawerOpen(false);
      }}
    >
      <aside
        ref={drawerRef}
        className="pending-drawer"
        role="dialog"
        aria-modal="true"
        aria-label="待审批与核实队列"
        tabIndex={-1}
        onKeyDown={handleDrawerKeyDown}
      >
        <header className="pending-drawer-head">
          <div>
            <strong>待审批与核实队列</strong>
            <span className="dim num" style={{ marginLeft: 8, fontSize: 12 }}>
              {pendingCards.length} 项待处理
            </span>
          </div>
          <button
            type="button"
            className="icon-btn"
            aria-label="关闭待审批抽屉"
            onClick={() => nav.setPendingDrawerOpen(false)}
          >
            <CloseIcon />
          </button>
        </header>

        <div className="pending-drawer-body">
          {pendingCards.length === 0 ? (
            <div className="all-clear-line">
              <span className="dim">当前没有待人工审批或核实的事项</span>
            </div>
          ) : (
            pendingCards.map((card) => {
              const failed = errorById[card.id];
              const originWs = workspaceLabel(card);
              const originThread = card.threadId
                ? session.threads.find((t) => t.id === card.threadId)?.title ?? card.threadId
                : '工作区级告警';
              return (
                <article
                  key={card.id}
                  className={`approval-card ${card.kind === 'ambiguous_alert' ? 'is-ambiguous' : ''}`}
                >
                  <div className="approval-card-head">
                    <span className="approval-card-title">
                      <span
                        className={`sdot ${card.kind === 'ambiguous_alert' ? 'is-crit' : 'is-warn'}`}
                        aria-hidden="true"
                      />
                      <span>{card.title}</span>
                    </span>
                    <span className="approval-card-ttl">{card.waitedLabel}</span>
                  </div>

                  <div className="pending-origin-row">
                    <span className="attribution-pill">
                      {card.unverifiedSource ? '来源未核实（Unverified Source）' : `项目：${originWs}`}
                    </span>
                    <span className="attribution-pill">会话：{originThread}</span>
                    {card.mediaJobId && (
                      <span className="attribution-pill num">任务：{card.mediaJobId}</span>
                    )}
                    {card.methodId && (
                      <span className="attribution-pill num">
                        做法：{card.methodId}
                        {card.methodVersion ? ` v${card.methodVersion}` : ''}
                      </span>
                    )}
                  </div>

                  <p className="approval-card-reason">{card.reason}</p>
                  {card.command && <pre className="approval-card-cmd mono">{card.command}</pre>}

                  <div className="approval-card-acts">
                    <button
                      type="button"
                      className="btn-ink is-compact"
                      disabled={busyId === card.id}
                      onClick={() =>
                        void submitResolution(
                          card,
                          card.primaryDecision ?? card.primaryLabel,
                          card.primaryResolution,
                        )
                      }
                    >
                      {card.primaryLabel}
                    </button>
                    <button
                      type="button"
                      className="btn-ghost is-compact"
                      disabled={busyId === card.id}
                      onClick={() =>
                        void submitResolution(
                          card,
                          card.secondaryDecision ?? card.secondaryLabel,
                          card.secondaryResolution,
                        )
                      }
                    >
                      {card.secondaryLabel}
                    </button>
                    {card.unverifiedSource && !card.workspaceId && !card.methodId ? (
                      <span className="attribution-pill" style={{ marginLeft: 'auto' }}>
                        来源未核实
                      </span>
                    ) : (
                      <button
                        type="button"
                        className="btn-inst is-compact"
                        style={{ marginLeft: 'auto' }}
                        onClick={() => locateOrigin(card)}
                      >
                        <span>{card.spaceLabel ?? '定位来源'}</span>
                        <ExternalIcon />
                      </button>
                    )}
                  </div>

                  {failed && (
                    <div className="error-banner" role="alert" style={{ marginTop: 6 }}>
                      <span>{failed.message}</span>
                      <button
                        type="button"
                        className="btn-inst is-compact"
                        disabled={busyId === card.id}
                        onClick={() =>
                          void submitResolution(card, failed.decision, failed.payload)
                        }
                      >
                        重试
                      </button>
                    </div>
                  )}
                </article>
              );
            })
          )}
        </div>
      </aside>
    </div>,
    portalTarget,
  );
}
