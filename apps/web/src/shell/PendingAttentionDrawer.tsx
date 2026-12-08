import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from 'react';
import {
  SurfaceHostProvider,
  useEscapeLayer,
} from '../app/contexts/ShellNavigationContext.tsx';
import {
  useKernelSession,
  useOperationsCatalog,
  useShellNavigation,
} from '../app/WorkbenchContext.tsx';
import type { CeoApprovalCard } from '../lib/bridge/types.ts';
import { OverlayPortal } from '../studios/video/components/OverlayPortal.tsx';
import { CloseIcon, ExternalIcon } from './Icons.tsx';
import {
  getOrCreateDarkroomPortalRoot,
  resolveNextAttentionFocusId,
} from './shellTelemetryHelpers.ts';

export { resolveNextAttentionFocusId };

const CARD_LABEL_EN: Record<string, string> = {
  '确认并核实已完成计费': 'Confirm Billed & Completed',
  '标记未计费/需重试': 'Mark Unbilled / Retry',
  '确认进入下一阶段': 'Approve Next Phase',
  '退回继续修改': 'Return for Revision',
  '确认改动并合并': 'Approve & Merge',
  '暂缓合并': 'Defer Merge',
  '批准放行': 'Approve',
  '暂缓处理': 'Defer',
  '前往代码工作台': 'Open Code Studio',
  '前往视频画布': 'Open Video Canvas',
  '查看做法与门禁': 'Inspect Method & Gates',
};

function localizeCardLabel(raw: string, isEn: boolean): string {
  if (!isEn) return raw;
  return CARD_LABEL_EN[raw] ?? raw;
}

export function PendingAttentionDrawer() {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const session = useKernelSession();
  const isEn = nav.lang === 'en';
  const [busyId, setBusyId] = useState<string | null>(null);
  const [errorById, setErrorById] = useState<
    Record<string, { message: string; decision: string; payload?: Record<string, unknown> }>
  >({});

  const drawerRef = useRef<HTMLElement | null>(null);
  const closeBtnRef = useRef<HTMLButtonElement | null>(null);
  const cardPrimaryBtnRefs = useRef<Record<string, HTMLButtonElement | null>>({});
  const pendingFocusAdvanceRef = useRef<{
    resolvedId: string;
    snapshot: CeoApprovalCard[];
  } | null>(null);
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
      if (ownedByDrawer) {
        const isUsableTarget =
          target &&
          target !== document.body &&
          target !== document.documentElement &&
          target.isConnected &&
          getComputedStyle(target).display !== 'none' &&
          getComputedStyle(target).visibility !== 'hidden';
        if (isUsableTarget) {
          target.focus({ preventScroll: true });
        } else {
          const fallback =
            Array.from(document.querySelectorAll<HTMLElement>('.titlebar .tb-overflow-btn')).find(
              (el) => {
                const s = getComputedStyle(el);
                return s.display !== 'none' && s.visibility !== 'hidden';
              },
            ) ?? document.querySelector<HTMLElement>('.center-stage');
          fallback?.focus({ preventScroll: true });
        }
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

  useEffect(() => {
    const req = pendingFocusAdvanceRef.current;
    if (!req) return;
    if (pendingCards.some((c) => c.id === req.resolvedId)) return;
    pendingFocusAdvanceRef.current = null;
    const nextId = resolveNextAttentionFocusId(req.snapshot, req.resolvedId, pendingCards);
    requestAnimationFrame(() => {
      if (nextId && cardPrimaryBtnRefs.current[nextId]) {
        cardPrimaryBtnRefs.current[nextId]?.focus({ preventScroll: true });
      } else {
        closeBtnRef.current?.focus({ preventScroll: true });
      }
    });
  }, [pendingCards]);

  // Generic focus fallback if ANY focused descendant inside the open drawer unmounts unexpectedly
  useEffect(() => {
    if (!nav.pendingDrawerOpen || nav.paletteOpen) return;
    const container = drawerRef.current;
    if (!container) return;

    const recoverLostFocus = () => {
      if (!nav.pendingDrawerOpen || nav.paletteOpen) return;
      const active = document.activeElement;
      if (active && container.contains(active) && !(active as HTMLButtonElement).disabled) {
        return;
      }
      const nextBtn = container.querySelector<HTMLElement>(
        '.approval-card button:not([disabled]), button:not([disabled]), [tabindex]:not([tabindex="-1"])',
      );
      (nextBtn ?? closeBtnRef.current ?? container).focus({ preventScroll: true });
    };

    const observer =
      typeof MutationObserver !== 'undefined'
        ? new MutationObserver(() => {
            queueMicrotask(recoverLostFocus);
            requestAnimationFrame(recoverLostFocus);
          })
        : null;
    observer?.observe(container, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['disabled'],
    });
    recoverLostFocus();
    return () => observer?.disconnect();
  }, [nav.paletteOpen, nav.pendingDrawerOpen, pendingCards]);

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
    if (busyId !== null) return;
    const snapshot = [...pendingCards];
    setBusyId(card.id);
    try {
      const res = await session.actions.handleResolveApproval(card.id, decision, payload);
      if (res && !res.ok) {
        setErrorById((prev) => ({
          ...prev,
          [card.id]: {
            message: res.error || (isEn ? 'Submission failed, please retry' : '提交确认失败，请重试'),
            decision,
            payload,
          },
        }));
      } else {
        pendingFocusAdvanceRef.current = { resolvedId: card.id, snapshot };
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

  return (
    <OverlayPortal priority={82} modal hostSurfaceId="pending-drawer">
      <SurfaceHostProvider surfaceId="pending-drawer">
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
        aria-label={isEn ? 'Pending Approvals & Verification Queue' : '待审批与核实队列'}
        tabIndex={-1}
        onKeyDown={handleDrawerKeyDown}
      >
        <header className="pending-drawer-head">
          <div>
            <strong>{isEn ? 'Pending Approvals & Verification' : '待审批与核实队列'}</strong>
            <span className="dim num" style={{ marginLeft: 8, fontSize: 12 }}>
              {isEn ? `${pendingCards.length} pending` : `${pendingCards.length} 项待处理`}
            </span>
          </div>
          <button
            ref={closeBtnRef}
            type="button"
            className="icon-btn"
            aria-label={isEn ? 'Close pending drawer' : '关闭待审批抽屉'}
            onClick={() => nav.setPendingDrawerOpen(false)}
          >
            <CloseIcon />
          </button>
        </header>

        <div className="pending-drawer-body">
          {pendingCards.length === 0 ? (
            <div className="all-clear-line">
              <span className="dim">
                {isEn
                  ? 'No pending approvals or verifications'
                  : '当前没有待人工审批或核实的事项'}
              </span>
            </div>
          ) : (
            pendingCards.map((card) => {
              const failed = errorById[card.id];
              const isCardBusy = busyId === card.id;
              const globalLocked = busyId !== null;
              const originWs = workspaceLabel(card);
              const originThread = card.threadId
                ? session.threads.find((t) => t.id === card.threadId)?.title ?? card.threadId
                : isEn
                  ? 'Workspace Alert'
                  : '工作区级告警';
              return (
                <article
                  key={card.id}
                  aria-busy={isCardBusy || undefined}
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
                    <span className="approval-card-ttl">
                      {isCardBusy ? (isEn ? 'Processing…' : '处理中…') : card.waitedLabel}
                    </span>
                  </div>

                  <div className="pending-origin-row">
                    <span className="attribution-pill">
                      {card.unverifiedSource
                        ? isEn
                          ? 'Unverified Source'
                          : '来源未核实（Unverified Source）'
                        : isEn
                          ? `Project: ${originWs}`
                          : `项目：${originWs}`}
                    </span>
                    <span className="attribution-pill">
                      {isEn ? `Thread: ${originThread}` : `会话：${originThread}`}
                    </span>
                    {card.mediaJobId && (
                      <span className="attribution-pill num">
                        {isEn ? `Job: ${card.mediaJobId}` : `任务：${card.mediaJobId}`}
                      </span>
                    )}
                    {card.methodId && (
                      <span className="attribution-pill num">
                        {isEn ? `Method: ${card.methodId}` : `做法：${card.methodId}`}
                        {card.methodVersion ? ` v${card.methodVersion}` : ''}
                      </span>
                    )}
                  </div>

                  <p className="approval-card-reason">{card.reason}</p>
                  {card.command && <pre className="approval-card-cmd mono">{card.command}</pre>}

                  <div className="approval-card-acts">
                    <button
                      ref={(el) => {
                        cardPrimaryBtnRefs.current[card.id] = el;
                      }}
                      type="button"
                      className="btn-ink is-compact"
                      disabled={globalLocked}
                      onClick={() =>
                        void submitResolution(
                          card,
                          card.primaryDecision ?? card.primaryLabel,
                          card.primaryResolution,
                        )
                      }
                    >
                      {isCardBusy
                        ? isEn
                          ? 'Submitting…'
                          : '提交中…'
                        : localizeCardLabel(card.primaryLabel, isEn)}
                    </button>
                    <button
                      type="button"
                      className="btn-ghost is-compact"
                      disabled={globalLocked}
                      onClick={() =>
                        void submitResolution(
                          card,
                          card.secondaryDecision ?? card.secondaryLabel,
                          card.secondaryResolution,
                        )
                      }
                    >
                      {localizeCardLabel(card.secondaryLabel, isEn)}
                    </button>
                    {card.unverifiedSource && !card.workspaceId && !card.methodId ? (
                      <span className="attribution-pill" style={{ marginLeft: 'auto' }}>
                        {isEn ? 'Unverified' : '来源未核实'}
                      </span>
                    ) : (
                      <button
                        type="button"
                        className="btn-inst is-compact"
                        disabled={globalLocked}
                        style={{ marginLeft: 'auto' }}
                        onClick={() => locateOrigin(card)}
                      >
                        <span>
                          {localizeCardLabel(
                            card.spaceLabel ?? (isEn ? 'Locate Source' : '定位来源'),
                            isEn,
                          )}
                        </span>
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
                        disabled={globalLocked}
                        onClick={() =>
                          void submitResolution(card, failed.decision, failed.payload)
                        }
                      >
                        {isEn ? 'Retry' : '重试'}
                      </button>
                    </div>
                  )}
                </article>
              );
            })
          )}
        </div>
          </aside>
        </div>
      </SurfaceHostProvider>
    </OverlayPortal>
  );
}
