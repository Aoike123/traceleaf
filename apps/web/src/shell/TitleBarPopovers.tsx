/**
 * Dual Floating Popovers anchored in the 40px TitleBar (replacing fixed RightTelemetryRail):
 * 1. `OverviewTitleTrigger`: Center-right floating `工作区活动` pill & downward summary card
 *    (deduplicated by task/thread ID, with stable empty state).
 * 2. `AgyLensTitleCapsule`: Top-right floating `agy-lens` micro-capsule (`tok/s · ctx% · $`)
 *    expanding downward into the 4-tab floating popover (`实时 | 成本与额度 | 额度 | 历史与清理`).
 */
import { memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useEscapeLayer } from '../app/contexts/ShellNavigationContext.tsx';
import type {
  WorkspaceOverviewSummary,
} from '../app/WorkspaceViewRegistry.tsx';
import {
  useKernelSession,
  useOperationsCatalog,
  useShellNavigation,
} from '../app/WorkbenchContext.tsx';
import type { RightTabId } from '../contracts/os.ts';
import { t } from '../lib/i18n.ts';
import { ChevronIcon, CloseIcon, RefreshIcon, TelemetryIcon } from './Icons.tsx';
import {
  derivePopoverPresenceState,
  restoreFocusIfScoped,
  shouldCommitExitCleanup,
  syncInertState,
} from './popoverFocus.ts';
import { HistoryPane } from './right-rail/history/HistoryPane.tsx';
import { LivePane } from './right-rail/LivePane.tsx';
import { OverviewPane } from './right-rail/OverviewPane.tsx';
import { QuotaPane } from './right-rail/QuotaPane.tsx';
import { RunAttribution } from './right-rail/RunAttributionBar.tsx';
import {
  deduplicateWorkspaceActivity,
  getOrCreateDarkroomPortalRoot,
  type DeduplicatedWorkspaceActivity,
} from './shellTelemetryHelpers.ts';

export { deduplicateWorkspaceActivity, type DeduplicatedWorkspaceActivity };

const LENS_TABS: Array<{
  id: RightTabId;
  key: 'rtab.live' | 'rtab.overview' | 'rtab.quota' | 'rtab.history';
}> = [
  { id: 'live', key: 'rtab.live' },
  { id: 'overview', key: 'rtab.overview' },
  { id: 'quota', key: 'rtab.quota' },
  { id: 'history', key: 'rtab.history' },
];

const CATEGORY_LABELS: Record<
  NonNullable<WorkspaceOverviewSummary['items']>[number]['category'],
  { zh: string; en: string }
> = {
  subagent: { zh: '并行子任务', en: 'Subagent' },
  review: { zh: '代码变更', en: 'Review' },
  file: { zh: '活跃文件', en: 'File' },
  terminal: { zh: '终端会话', en: 'Terminal' },
  task: { zh: '活跃任务', en: 'Task' },
  artifact: { zh: '生成产物', en: 'Artifact' },
};

function usePopoverPresence(open: boolean, exitMs = 150) {
  const [rendered, setRendered] = useState(open);
  const instanceTokenRef = useRef(open ? 1 : 0);
  const wasOpenRef = useRef(open);
  const exitTimerRef = useRef<number | null>(null);

  if (open && !wasOpenRef.current) {
    instanceTokenRef.current += 1;
    if (exitTimerRef.current !== null && typeof window !== 'undefined') {
      window.clearTimeout(exitTimerRef.current);
      exitTimerRef.current = null;
    }
  }
  wasOpenRef.current = open;

  const reduced =
    typeof window !== 'undefined' &&
    Boolean(window.matchMedia?.('(prefers-reduced-motion: reduce)').matches);
  const presence = derivePopoverPresenceState({
    open,
    rendered,
    reducedMotion: reduced,
  });

  useEffect(() => {
    if (open) {
      if (exitTimerRef.current !== null) {
        window.clearTimeout(exitTimerRef.current);
        exitTimerRef.current = null;
      }
      setRendered(true);
      return;
    }
    if (!rendered) return;
    if (reduced) {
      setRendered(false);
      return;
    }
    const closingToken = instanceTokenRef.current;
    const timer = window.setTimeout(() => {
      if (exitTimerRef.current === timer) {
        exitTimerRef.current = null;
      }
      if (shouldCommitExitCleanup(instanceTokenRef.current, closingToken, wasOpenRef.current)) {
        setRendered(false);
      }
    }, exitMs);
    exitTimerRef.current = timer;
    return () => {
      window.clearTimeout(timer);
      if (exitTimerRef.current === timer) {
        exitTimerRef.current = null;
      }
    };
  }, [exitMs, open, reduced, rendered]);

  return {
    rendered: presence.rendered,
    state: presence.state,
    inert: presence.inert,
  } as const;
}

export const OverviewTitleTrigger = memo(function OverviewTitleTrigger({
  summary,
}: {
  summary?: WorkspaceOverviewSummary | null;
}) {
  const nav = useShellNavigation();
  const session = useKernelSession();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const dialogId = useId();
  const presence = usePopoverPresence(nav.overviewPopoverOpen, 150);
  const isEn = nav.lang === 'en';

  const threadWorkspaceById = useMemo(() => {
    const map = new Map<string, string>();
    for (const th of session.threads) {
      if (th.id && th.workspace_id) map.set(th.id, th.workspace_id);
    }
    for (const th of session.tauriThreads ?? []) {
      if (th.id && th.workspace_id && !map.has(th.id)) {
        map.set(th.id, th.workspace_id);
      }
    }
    return map;
  }, [session.tauriThreads, session.threads]);

  const activity = useMemo(
    () =>
      deduplicateWorkspaceActivity({
        summary,
        runningTasks: session.derived.runningTasks,
        runningTaskIds: nav.runningTaskIds,
        activeWorkspaceId: session.activeWorkspaceId,
        threadWorkspaceById,
      }),
    [summary, threadWorkspaceById, session.activeWorkspaceId, session.derived.runningTasks, nav.runningTaskIds],
  );
  const activeCount = activity.taskCount + activity.subagentsCount;

  const setPopoverRef = useCallback(
    (node: HTMLDivElement | null) => {
      popoverRef.current = node;
      if (node) {
        syncInertState(node, presence.inert);
      }
    },
    [presence.inert],
  );

  useLayoutEffect(() => {
    syncInertState(popoverRef.current, presence.rendered && presence.inert);
  }, [presence.inert, presence.rendered]);

  const closeAndRestoreFocus = useCallback(() => {
    const triggerEl = triggerRef.current;
    const fallbackTrigger =
      triggerEl &&
      triggerEl.isConnected &&
      typeof getComputedStyle === 'function' &&
      getComputedStyle(triggerEl).display !== 'none'
        ? triggerEl
        : typeof document !== 'undefined'
          ? document.querySelector<HTMLElement>('.titlebar .tb-overflow-btn')
          : null;
    restoreFocusIfScoped({
      trigger: fallbackTrigger,
      popover: popoverRef.current,
      activeElement: typeof document !== 'undefined' ? document.activeElement : null,
      competingUiOpen: nav.paletteOpen || nav.lensPopoverOpen,
    });
    nav.setOverviewPopoverOpen(false);
  }, [nav]);

  useEscapeLayer(
    2,
    nav.overviewPopoverOpen,
    () => {
      closeAndRestoreFocus();
      return true;
    },
    'overview-popover',
  );

  useEffect(() => {
    if (!nav.overviewPopoverOpen) return;
    const handlePointerDown = (e: PointerEvent) => {
      const target = e.target;
      if (!(target instanceof Node)) return;
      if (rootRef.current?.contains(target) || popoverRef.current?.contains(target)) return;
      nav.setOverviewPopoverOpen(false);
    };
    window.addEventListener('pointerdown', handlePointerDown);
    return () => window.removeEventListener('pointerdown', handlePointerDown);
  }, [nav, nav.overviewPopoverOpen]);

  const [anchorPos, setAnchorPos] = useState<{ top: number; right: number }>({ top: 44, right: 8 });
  useLayoutEffect(() => {
    if (!presence.rendered) return;
    const updatePos = () => {
      const triggerEl = triggerRef.current;
      const useTrigger =
        triggerEl &&
        triggerEl.isConnected &&
        typeof getComputedStyle === 'function' &&
        getComputedStyle(triggerEl).display !== 'none';
      const anchorEl = useTrigger
        ? triggerEl
        : document.querySelector<HTMLElement>('.titlebar .tb-overflow-btn');
      const rect = anchorEl?.getBoundingClientRect();
      if (!rect) return;
      setAnchorPos({
        top: Math.max(44, Math.round(rect.bottom + 6)),
        right: Math.max(8, Math.round(window.innerWidth - rect.right)),
      });
    };
    updatePos();
    window.addEventListener('resize', updatePos);
    return () => window.removeEventListener('resize', updatePos);
  }, [presence.rendered]);

  const portalRoot = presence.rendered ? getOrCreateDarkroomPortalRoot() : null;
  const overviewPopoverNode = presence.rendered ? (
    <div
      ref={setPopoverRef}
      id={dialogId}
      className="tb-popover-card is-overview"
      style={{
        position: 'fixed',
        top: anchorPos.top,
        right: anchorPos.right,
        left: 'auto',
        zIndex: 70,
      }}
      data-state={presence.state}
      aria-hidden={presence.inert ? true : undefined}
      role="dialog"
      aria-label={isEn ? 'Workspace Activity' : '工作区活动'}
    >
      <div className="tb-popover-head">
        <strong>{isEn ? 'Workspace Activity' : '工作区活动'}</strong>
        <div className="tb-popover-head-right">
          <span className="tb-popover-meta num">
            {isEn
              ? `${activeCount} active · ${activity.filesCount} files · ${activity.artifactsCount} outputs`
              : `${activeCount} 活跃 · ${activity.filesCount} 文件 · ${activity.artifactsCount} 产物`}
          </span>
          <button
            type="button"
            className="icon-btn"
            aria-label={isEn ? 'Close workspace activity' : '关闭工作区活动'}
            title={isEn ? 'Close' : '关闭'}
            onClick={closeAndRestoreFocus}
          >
            <CloseIcon size={11} />
          </button>
        </div>
      </div>

      {(activity.taskCount > 0 ||
        activity.subagentsCount > 0 ||
        activity.reviewTotal > 0 ||
        activity.filesCount > 0 ||
        activity.terminalCount > 0 ||
        activity.artifactsCount > 0) && (
        <div className="tb-overview-stats">
          {activity.taskCount > 0 && (
            <div className="tb-ov-stat">
              <span>{isEn ? 'Active Tasks' : '活跃任务'}</span>
              <strong className="num">{activity.taskCount}</strong>
            </div>
          )}
          {activity.subagentsCount > 0 && (
            <div className="tb-ov-stat">
              <span>{isEn ? 'Subagents' : '子任务'}</span>
              <strong className="num">{activity.subagentsCount}</strong>
            </div>
          )}
          {activity.reviewTotal > 0 && (
            <div className="tb-ov-stat">
              <span>{isEn ? 'Code Review' : '代码评审'}</span>
              <strong className="num">
                <span className="add">+{activity.reviewAdditions}</span>{' '}
                <span className="del">-{activity.reviewDeletions}</span>
              </strong>
            </div>
          )}
          {activity.filesCount > 0 && (
            <div className="tb-ov-stat">
              <span>{isEn ? 'Active Files' : '活跃文件'}</span>
              <strong className="num">{activity.filesCount}</strong>
            </div>
          )}
          {activity.terminalCount > 0 && (
            <div className="tb-ov-stat">
              <span>{isEn ? 'Terminals' : '终端'}</span>
              <strong className="num">{activity.terminalCount}</strong>
            </div>
          )}
          {activity.artifactsCount > 0 && (
            <div className="tb-ov-stat">
              <span>{isEn ? 'Outputs' : '产物'}</span>
              <strong className="num">{activity.artifactsCount}</strong>
            </div>
          )}
        </div>
      )}

      {activity.items.length > 0 ? (
        <div className="tb-overview-list">
          {activity.items.map((item) => (
            <div className="tb-overview-row" key={item.id}>
              <span className="tb-ov-tag">
                {isEn ? CATEGORY_LABELS[item.category].en : CATEGORY_LABELS[item.category].zh}
              </span>
              <div className="tb-ov-main ellipsis">
                <span className="ellipsis">{item.title}</span>
                {item.meta && <span className="dim num">{item.meta}</span>}
              </div>
              {item.onAction && (
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  onClick={() => {
                    nav.setOverviewPopoverOpen(false);
                    item.onAction?.();
                  }}
                >
                  {item.actionLabel ?? (isEn ? 'View' : '查看')}
                </button>
              )}
            </div>
          ))}
        </div>
      ) : (
        <div className="tb-overview-empty">
          <span>{isEn ? 'No active tasks or changes in this workspace' : '当前工作区暂无活跃任务或变更明细'}</span>
          <span className="dim">
            {isEn
              ? 'Running tasks, code diffs, or terminal sessions are grouped here by task ID.'
              : '当有进行中的任务、代码改动或终端会话时，会按任务去重汇总在此。'}
          </span>
        </div>
      )}
      {activity.crossWorkspaceTaskCount > 0 && (
        <div className="tb-overview-cross-ws">
          <span className="dim">{isEn ? 'Parallel in other workspaces (isolated)' : '其他工作区并行中（已隔离）'}</span>
          <span className="tb-ov-tag num">
            {isEn ? `${activity.crossWorkspaceTaskCount} items` : `${activity.crossWorkspaceTaskCount} 项`}
          </span>
        </div>
      )}
    </div>
  ) : null;

  return (
    <div className="tb-popover-anchor" ref={rootRef}>
      <button
        ref={triggerRef}
        type="button"
        className={`tb-chip num is-clickable ${nav.overviewPopoverOpen ? 'is-open' : ''}`}
        aria-expanded={nav.overviewPopoverOpen}
        aria-haspopup="dialog"
        aria-controls={presence.rendered ? dialogId : undefined}
        onClick={() => {
          nav.setLensPopoverOpen(false);
          nav.setOverviewPopoverOpen((v) => !v);
        }}
        title={isEn ? 'Workspace Activity' : '工作区活动'}
      >
        <span
          aria-hidden="true"
          style={{
            width: 10,
            height: 10,
            flex: 'none',
            display: 'inline-flex',
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          {activeCount > 0 ? <span className="ring-pulse" /> : <span className="sdot is-idle" />}
        </span>
        <span>{isEn ? 'Workspace Activity' : '工作区活动'}</span>
        <span
          className="tb-overview-status-slot num"
          style={{
            display: 'inline-flex',
            alignItems: 'center',
            justifyContent: 'flex-end',
            gap: 4,
            minWidth: '8.5ch',
            flex: 'none',
          }}
        >
          <span
            className="tb-overview-diff"
            aria-hidden={activity.reviewTotal === 0 ? true : undefined}
            style={{
              minWidth: '5.5ch',
              justifyContent: 'flex-end',
              visibility: activity.reviewTotal > 0 ? 'visible' : 'hidden',
            }}
          >
            <span className="add">+{activity.reviewAdditions}</span>{' '}
            <span className="del">-{activity.reviewDeletions}</span>
          </span>
          <span className="dim" style={{ minWidth: '2.6ch', textAlign: 'right' }}>
            · {activeCount}
          </span>
        </span>
        <ChevronIcon size={10} />
      </button>

      {overviewPopoverNode && (portalRoot ? createPortal(overviewPopoverNode, portalRoot) : overviewPopoverNode)}
    </div>
  );
});

export const AgyLensTitleCapsule = memo(function AgyLensTitleCapsule() {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const session = useKernelSession();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const lensDialogId = useId();
  const isTauriMode = ops.bridge.mode === 'tauri';
  const presence = usePopoverPresence(nav.lensPopoverOpen, 150);
  const isEn = nav.lang === 'en';

  const setPopoverRef = useCallback(
    (node: HTMLDivElement | null) => {
      popoverRef.current = node;
      if (node) {
        syncInertState(node, presence.inert);
      }
    },
    [presence.inert],
  );

  useLayoutEffect(() => {
    syncInertState(popoverRef.current, presence.rendered && presence.inert);
  }, [presence.inert, presence.rendered]);

  const ov = session.derived.overviewMetrics;
  const ctxPct =
    ov.contextWindow > 0 ? Math.min(100, Math.round((ov.usedTokens / ov.contextWindow) * 100)) : 0;
  const tokSecLabel =
    ov.streamTokPerSec > 0
      ? `${ov.streamTokPerSec.toFixed(0)} tok/s`
      : isEn
        ? 'Idle'
        : '待机';

  const activeLensTab: RightTabId =
    nav.rtab === 'live' || nav.rtab === 'overview' || nav.rtab === 'quota' || nav.rtab === 'history'
      ? nav.rtab
      : 'overview';

  const closeAndRestoreFocus = useCallback(() => {
    const triggerEl = triggerRef.current;
    const fallbackTrigger =
      triggerEl &&
      triggerEl.isConnected &&
      typeof getComputedStyle === 'function' &&
      getComputedStyle(triggerEl).display !== 'none'
        ? triggerEl
        : typeof document !== 'undefined'
          ? document.querySelector<HTMLElement>('.titlebar .tb-overflow-btn')
          : null;
    restoreFocusIfScoped({
      trigger: fallbackTrigger,
      popover: popoverRef.current,
      activeElement: typeof document !== 'undefined' ? document.activeElement : null,
      competingUiOpen: nav.paletteOpen || nav.overviewPopoverOpen,
    });
    nav.setLensPopoverOpen(false);
  }, [nav]);

  useEscapeLayer(
    2,
    nav.lensPopoverOpen,
    () => {
      closeAndRestoreFocus();
      return true;
    },
    'lens-popover',
  );

  useEffect(() => {
    if (!nav.lensPopoverOpen) return;
    const handlePointerDown = (e: PointerEvent) => {
      const target = e.target;
      if (!(target instanceof Node)) return;
      if (rootRef.current?.contains(target) || popoverRef.current?.contains(target)) return;
      nav.setLensPopoverOpen(false);
    };
    window.addEventListener('pointerdown', handlePointerDown);
    return () => window.removeEventListener('pointerdown', handlePointerDown);
  }, [nav, nav.lensPopoverOpen]);

  const [lensAnchorPos, setLensAnchorPos] = useState<{ top: number; right: number }>({ top: 44, right: 8 });
  useLayoutEffect(() => {
    if (!presence.rendered) return;
    const updatePos = () => {
      const triggerEl = triggerRef.current;
      const useTrigger =
        triggerEl &&
        triggerEl.isConnected &&
        typeof getComputedStyle === 'function' &&
        getComputedStyle(triggerEl).display !== 'none';
      const anchorEl = useTrigger
        ? triggerEl
        : document.querySelector<HTMLElement>('.titlebar .tb-overflow-btn');
      const rect = anchorEl?.getBoundingClientRect();
      if (!rect) return;
      setLensAnchorPos({
        top: Math.max(44, Math.round(rect.bottom + 6)),
        right: Math.max(8, Math.round(window.innerWidth - rect.right)),
      });
    };
    updatePos();
    window.addEventListener('resize', updatePos);
    return () => window.removeEventListener('resize', updatePos);
  }, [presence.rendered]);

  const lensPortalRoot = presence.rendered ? getOrCreateDarkroomPortalRoot() : null;
  const lensPopoverNode = presence.rendered ? (
    <div
      ref={setPopoverRef}
      id={lensDialogId}
      className="tb-popover-card is-lens"
      style={{
        position: 'fixed',
        top: lensAnchorPos.top,
        right: lensAnchorPos.right,
        left: 'auto',
        zIndex: 70,
      }}
      data-state={presence.state}
      aria-hidden={presence.inert ? true : undefined}
      role="dialog"
      aria-label={isEn ? 'agy-lens Telemetry Panel' : 'agy-lens 遥测面板'}
    >
          <header className="bar">
            <nav className="tabs" role="tablist">
              {LENS_TABS.map((tab) => (
                <button
                  key={tab.id}
                  type="button"
                  role="tab"
                  className="tab"
                  aria-selected={activeLensTab === tab.id}
                  onClick={() => nav.setRtab(tab.id)}
                >
                  {tab.id === 'history' ? (isEn ? 'History & Cleanup' : '历史与清理') : t(nav.lang, tab.key)}
                </button>
              ))}
            </nav>
            <div className="bar-actions">
              <button
                type="button"
                className="icon-btn"
                title={t(nav.lang, 'rtab.refresh')}
                aria-label={t(nav.lang, 'rtab.refresh')}
                onClick={session.refreshTelemetry}
              >
                <RefreshIcon />
              </button>
              <div className="lang-pill">
                <button
                  type="button"
                  aria-pressed={nav.lang === 'en'}
                  onClick={() => nav.setLang('en')}
                >
                  EN
                </button>
                <button
                  type="button"
                  aria-pressed={nav.lang === 'zh'}
                  onClick={() => nav.setLang('zh')}
                >
                  中
                </button>
              </div>
            </div>
          </header>

          <div className="tb-lens-body">
            {activeLensTab === 'overview' && (
              <div className="pane">
                <OverviewPane data={session.derived.overviewMetrics} isTauriMode={isTauriMode} />
              </div>
            )}

            {activeLensTab === 'quota' && (
              <div className="pane">
                <QuotaPane data={session.derived.quotaMetrics} />
              </div>
            )}

            {activeLensTab === 'history' && (
              <div className="pane">
                <HistoryPane
                  data={session.derived.historyMetrics}
                  isTauriMode={isTauriMode}
                  cleanupItems={ops.cleanupItems}
                  cleanedIds={nav.cleanedIds}
                  onClean={(ids) =>
                    nav.setCleanedIds((prev) => Array.from(new Set([...prev, ...ids])))
                  }
                  onCleanAll={() =>
                    nav.setCleanedIds(ops.cleanupItems.map((item) => item.id))
                  }
                />
              </div>
            )}

            {activeLensTab === 'live' && (
              <div className="pane">
                <RunAttribution
                  key={
                    session.derived.currentRun?.id ??
                    (nav.lastStudio === 'code' ? session.worktree : session.derived.activeVideoProject.label)
                  }
                  playbookRun={session.derived.currentRun}
                  methodTitle={session.derived.currentMethod?.title}
                  stepTitle={session.derived.currentStep?.title}
                  binding={session.derived.currentBinding}
                  contextLabel={
                    nav.lastStudio === 'code' ? session.worktree : session.derived.activeVideoProject.label
                  }
                  freeModel={nav.model}
                  bindingError={
                    ops.methodsData.length === 0 ? ops.catalogError : (ops.methodsError || ops.accountError || session.derived.bindings.error)
                  }
                  onChangeRunTier={session.changeRunTier}
                />
                <LivePane
                  sessions={ops.liveSessions}
                  threads={session.threads}
                  branchLeavesByThread={session.branchLeavesByThread}
                  isTauriMode={isTauriMode}
                  tauriThreads={session.tauriThreads}
                  activeThreadId={session.activeThreadId}
                  onOpenSpace={nav.selectSpace}
                  onSelectThread={(threadId, space) => {
                    nav.setLensPopoverOpen(false);
                    const matched =
                      session.threads.find((th) => th.id === threadId) ??
                      session.tauriThreads?.find((th) => th.id === threadId);
                    if (matched) {
                      session.jumpToTarget({
                        studioId: space ?? matched.studio_id,
                        workspaceId: matched.workspace_id,
                        worktreeId: matched.isolation_ref ?? null,
                        employeeId: matched.employee_id ?? null,
                        threadId: matched.id,
                      });
                    } else {
                      session.selectThread(threadId, space);
                    }
                  }}
                  onForkThread={(threadId, fromNodeId, title) => {
                    void session.forkThread(threadId, fromNodeId, title);
                  }}
                  onSwitchBranch={(threadId, leafNodeId) => {
                    void session.switchBranch(threadId, leafNodeId);
                  }}
                  onCancelTurn={(threadId) => {
                    void session.cancelTurn(threadId);
                  }}
                />
              </div>
            )}
          </div>
        </div>
  ) : null;

  return (
    <div className="tb-popover-anchor" ref={rootRef}>
      <button
        ref={triggerRef}
        type="button"
        className={`tb-chip tb-lens-pill num is-clickable ${nav.lensPopoverOpen ? 'is-open' : ''}`}
        aria-expanded={nav.lensPopoverOpen}
        aria-haspopup="dialog"
        aria-controls={presence.rendered ? lensDialogId : undefined}
        onClick={() => {
          nav.setOverviewPopoverOpen(false);
          nav.setLensPopoverOpen((v) => !v);
        }}
        title={isEn ? 'Open agy-lens compute & cost telemetry' : '打开 agy-lens 算力与费用监测'}
      >
        <TelemetryIcon size={12} />
        <span style={{ minWidth: '7.5ch', textAlign: 'right' }}>{tokSecLabel}</span>
        <span className="dim">·</span>
        <span style={{ minWidth: '6ch', textAlign: 'right' }}>ctx {ctxPct}%</span>
        <span className="dim">·</span>
        <strong style={{ minWidth: '5.2ch', textAlign: 'right' }}>${session.derived.liveCostUsd.toFixed(2)}</strong>
      </button>

      {lensPopoverNode && (lensPortalRoot ? createPortal(lensPopoverNode, lensPortalRoot) : lensPopoverNode)}
    </div>
  );
});
