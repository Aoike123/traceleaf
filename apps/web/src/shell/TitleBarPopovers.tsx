/**
 * Dual Floating Popovers anchored in the 40px TitleBar (replacing fixed RightTelemetryRail):
 * 1. `OverviewTitleTrigger`: Center-right floating `工作区活动` pill & downward summary card
 *    (deduplicated by task/thread ID, with stable empty state).
 * 2. `AgyLensTitleCapsule`: Top-right floating `agy-lens` micro-capsule (`tok/s · ctx% · $`)
 *    expanding downward into the 4-tab floating popover (`实时 | 成本与额度 | 额度 | 历史与清理`).
 */
import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useEscapeLayer } from '../app/contexts/ShellNavigationContext.tsx';
import type {
  WorkspaceOverviewSummary,
} from '../app/WorkspaceViewRegistry.tsx';
import { useWorkbench } from '../app/WorkbenchContext.tsx';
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
  string
> = {
  subagent: '并行子任务',
  review: '代码变更',
  file: '活跃文件',
  terminal: '终端会话',
  task: '活跃任务',
  artifact: '生成产物',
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

export function OverviewTitleTrigger({
  summary,
}: {
  summary?: WorkspaceOverviewSummary | null;
}) {
  const wb = useWorkbench();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const dialogId = useId();
  const presence = usePopoverPresence(wb.overviewPopoverOpen, 150);

  const threadWorkspaceById = useMemo(() => {
    const map = new Map<string, string>();
    for (const th of wb.threads) {
      if (th.id && th.workspace_id) map.set(th.id, th.workspace_id);
    }
    for (const th of wb.tauriThreads ?? []) {
      if (th.id && th.workspace_id && !map.has(th.id)) {
        map.set(th.id, th.workspace_id);
      }
    }
    return map;
  }, [wb.tauriThreads, wb.threads]);

  const activity = useMemo(
    () =>
      deduplicateWorkspaceActivity({
        summary,
        runningTasks: wb.derived.runningTasks,
        runningTaskIds: wb.runningTaskIds,
        activeWorkspaceId: wb.activeWorkspaceId,
        threadWorkspaceById,
      }),
    [summary, threadWorkspaceById, wb.activeWorkspaceId, wb.derived.runningTasks, wb.runningTaskIds],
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
    restoreFocusIfScoped({
      trigger: triggerRef.current,
      popover: popoverRef.current,
      activeElement: typeof document !== 'undefined' ? document.activeElement : null,
      competingUiOpen: wb.paletteOpen || wb.lensPopoverOpen,
    });
    wb.setOverviewPopoverOpen(false);
  }, [wb]);

  useEscapeLayer(
    2,
    wb.overviewPopoverOpen,
    () => {
      closeAndRestoreFocus();
      return true;
    },
    'overview-popover',
  );

  useEffect(() => {
    if (!wb.overviewPopoverOpen) return;
    const handlePointerDown = (e: PointerEvent) => {
      if (rootRef.current && e.target instanceof Node && !rootRef.current.contains(e.target)) {
        wb.setOverviewPopoverOpen(false);
      }
    };
    window.addEventListener('pointerdown', handlePointerDown);
    return () => window.removeEventListener('pointerdown', handlePointerDown);
  }, [wb, wb.overviewPopoverOpen]);

  return (
    <div className="tb-popover-anchor" ref={rootRef}>
      <button
        ref={triggerRef}
        type="button"
        className={`tb-chip num is-clickable ${wb.overviewPopoverOpen ? 'is-open' : ''}`}
        aria-expanded={wb.overviewPopoverOpen}
        aria-haspopup="dialog"
        aria-controls={presence.rendered ? dialogId : undefined}
        onClick={() => {
          wb.setLensPopoverOpen(false);
          wb.setOverviewPopoverOpen((v) => !v);
        }}
        title="工作区活动"
      >
        {activeCount > 0 && <span className="ring-pulse" aria-hidden="true" />}
        <span>工作区活动</span>
        {activity.reviewTotal > 0 && (
          <span className="tb-overview-diff">
            <span className="add">+{activity.reviewAdditions}</span>{' '}
            <span className="del">-{activity.reviewDeletions}</span>
          </span>
        )}
        <span className="dim">· {activeCount}</span>
        <ChevronIcon size={10} />
      </button>

      {presence.rendered && (
        <div
          ref={setPopoverRef}
          id={dialogId}
          className="tb-popover-card is-overview"
          data-state={presence.state}
          aria-hidden={presence.inert ? true : undefined}
          role="dialog"
          aria-label="工作区活动"
        >
          <div className="tb-popover-head">
            <strong>工作区活动</strong>
            <div className="tb-popover-head-right">
              <span className="tb-popover-meta num">
                {activeCount} 活跃 · {activity.filesCount} 文件 · {activity.artifactsCount} 产物
              </span>
              <button
                type="button"
                className="icon-btn"
                aria-label="关闭工作区活动"
                title="关闭"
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
                  <span>活跃任务</span>
                  <strong className="num">{activity.taskCount}</strong>
                </div>
              )}
              {activity.subagentsCount > 0 && (
                <div className="tb-ov-stat">
                  <span>子任务</span>
                  <strong className="num">{activity.subagentsCount}</strong>
                </div>
              )}
              {activity.reviewTotal > 0 && (
                <div className="tb-ov-stat">
                  <span>代码评审</span>
                  <strong className="num">
                    <span className="add">+{activity.reviewAdditions}</span>{' '}
                    <span className="del">-{activity.reviewDeletions}</span>
                  </strong>
                </div>
              )}
              {activity.filesCount > 0 && (
                <div className="tb-ov-stat">
                  <span>活跃文件</span>
                  <strong className="num">{activity.filesCount}</strong>
                </div>
              )}
              {activity.terminalCount > 0 && (
                <div className="tb-ov-stat">
                  <span>终端</span>
                  <strong className="num">{activity.terminalCount}</strong>
                </div>
              )}
              {activity.artifactsCount > 0 && (
                <div className="tb-ov-stat">
                  <span>产物</span>
                  <strong className="num">{activity.artifactsCount}</strong>
                </div>
              )}
            </div>
          )}

          {activity.items.length > 0 ? (
            <div className="tb-overview-list">
              {activity.items.map((item) => (
                <div className="tb-overview-row" key={item.id}>
                  <span className="tb-ov-tag">{CATEGORY_LABELS[item.category]}</span>
                  <div className="tb-ov-main ellipsis">
                    <span className="ellipsis">{item.title}</span>
                    {item.meta && <span className="dim num">{item.meta}</span>}
                  </div>
                  {item.onAction && (
                    <button
                      type="button"
                      className="btn-ghost is-compact"
                      onClick={() => {
                        wb.setOverviewPopoverOpen(false);
                        item.onAction?.();
                      }}
                    >
                      {item.actionLabel ?? '查看'}
                    </button>
                  )}
                </div>
              ))}
            </div>
          ) : (
            <div className="tb-overview-empty">
              <span>当前工作区暂无活跃任务或变更明细</span>
              <span className="dim">当有进行中的任务、代码改动或终端会话时，会按任务去重汇总在此。</span>
            </div>
          )}
          {activity.crossWorkspaceTaskCount > 0 && (
            <div className="tb-overview-cross-ws">
              <span className="dim">其他工作区并行中（已隔离）</span>
              <span className="tb-ov-tag num">{activity.crossWorkspaceTaskCount} 项</span>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export function AgyLensTitleCapsule() {
  const wb = useWorkbench();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const lensDialogId = useId();
  const isTauriMode = wb.bridge.mode === 'tauri';
  const presence = usePopoverPresence(wb.lensPopoverOpen, 150);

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

  const ov = wb.derived.overviewMetrics;
  const ctxPct =
    ov.contextWindow > 0 ? Math.min(100, Math.round((ov.usedTokens / ov.contextWindow) * 100)) : 0;
  const tokSecLabel = ov.streamTokPerSec > 0 ? `${ov.streamTokPerSec.toFixed(0)} tok/s` : '待机';

  const activeLensTab: RightTabId =
    wb.rtab === 'live' || wb.rtab === 'overview' || wb.rtab === 'quota' || wb.rtab === 'history'
      ? wb.rtab
      : 'overview';

  const closeAndRestoreFocus = useCallback(() => {
    restoreFocusIfScoped({
      trigger: triggerRef.current,
      popover: popoverRef.current,
      activeElement: typeof document !== 'undefined' ? document.activeElement : null,
      competingUiOpen: wb.paletteOpen || wb.overviewPopoverOpen,
    });
    wb.setLensPopoverOpen(false);
  }, [wb]);

  useEscapeLayer(
    2,
    wb.lensPopoverOpen,
    () => {
      closeAndRestoreFocus();
      return true;
    },
    'lens-popover',
  );

  useEffect(() => {
    if (!wb.lensPopoverOpen) return;
    const handlePointerDown = (e: PointerEvent) => {
      if (rootRef.current && e.target instanceof Node && !rootRef.current.contains(e.target)) {
        wb.setLensPopoverOpen(false);
      }
    };
    window.addEventListener('pointerdown', handlePointerDown);
    return () => window.removeEventListener('pointerdown', handlePointerDown);
  }, [wb, wb.lensPopoverOpen]);

  return (
    <div className="tb-popover-anchor" ref={rootRef}>
      <button
        ref={triggerRef}
        type="button"
        className={`tb-chip tb-lens-pill num is-clickable ${wb.lensPopoverOpen ? 'is-open' : ''}`}
        aria-expanded={wb.lensPopoverOpen}
        aria-haspopup="dialog"
        aria-controls={presence.rendered ? lensDialogId : undefined}
        onClick={() => {
          wb.setOverviewPopoverOpen(false);
          wb.setLensPopoverOpen((v) => !v);
        }}
        title="打开 agy-lens 算力与费用监测"
      >
        <TelemetryIcon size={12} />
        <span>{tokSecLabel}</span>
        <span className="dim">·</span>
        <span>ctx {ctxPct}%</span>
        <span className="dim">·</span>
        <strong>${wb.derived.liveCostUsd.toFixed(2)}</strong>
      </button>

      {presence.rendered && (
        <div
          ref={setPopoverRef}
          id={lensDialogId}
          className="tb-popover-card is-lens"
          data-state={presence.state}
          aria-hidden={presence.inert ? true : undefined}
          role="dialog"
          aria-label="agy-lens 遥测面板"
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
                  onClick={() => wb.setRtab(tab.id)}
                >
                  {tab.id === 'history' ? '历史与清理' : t(wb.lang, tab.key)}
                </button>
              ))}
            </nav>
            <div className="bar-actions">
              <button
                type="button"
                className="icon-btn"
                title={t(wb.lang, 'rtab.refresh')}
                aria-label={t(wb.lang, 'rtab.refresh')}
                onClick={wb.refreshTelemetry}
              >
                <RefreshIcon />
              </button>
              <div className="lang-pill">
                <button
                  type="button"
                  aria-pressed={wb.lang === 'en'}
                  onClick={() => wb.setLang('en')}
                >
                  EN
                </button>
                <button
                  type="button"
                  aria-pressed={wb.lang === 'zh'}
                  onClick={() => wb.setLang('zh')}
                >
                  中
                </button>
              </div>
            </div>
          </header>

          <div className="tb-lens-body">
            {activeLensTab === 'overview' && (
              <div className="pane">
                <OverviewPane data={wb.derived.overviewMetrics} isTauriMode={isTauriMode} />
              </div>
            )}

            {activeLensTab === 'quota' && (
              <div className="pane">
                <QuotaPane data={wb.derived.quotaMetrics} />
              </div>
            )}

            {activeLensTab === 'history' && (
              <div className="pane">
                <HistoryPane
                  data={wb.derived.historyMetrics}
                  isTauriMode={isTauriMode}
                  cleanupItems={wb.cleanupItems}
                  cleanedIds={wb.cleanedIds}
                  onClean={(ids) =>
                    wb.setCleanedIds((prev) => Array.from(new Set([...prev, ...ids])))
                  }
                  onCleanAll={() =>
                    wb.setCleanedIds(wb.cleanupItems.map((item) => item.id))
                  }
                />
              </div>
            )}

            {activeLensTab === 'live' && (
              <div className="pane">
                <RunAttribution
                  key={
                    wb.derived.currentRun?.id ??
                    (wb.lastStudio === 'code' ? wb.worktree : wb.derived.activeVideoProject.label)
                  }
                  playbookRun={wb.derived.currentRun}
                  methodTitle={wb.derived.currentMethod?.title}
                  stepTitle={wb.derived.currentStep?.title}
                  binding={wb.derived.currentBinding}
                  contextLabel={
                    wb.lastStudio === 'code' ? wb.worktree : wb.derived.activeVideoProject.label
                  }
                  freeModel={wb.model}
                  bindingError={
                    wb.methodsData.length === 0 ? wb.catalogError : wb.playbookError
                  }
                  onChangeRunTier={wb.changeRunTier}
                />
                <LivePane
                  sessions={wb.liveSessions}
                  threads={wb.threads}
                  branchLeavesByThread={wb.branchLeavesByThread}
                  isTauriMode={isTauriMode}
                  tauriThreads={wb.tauriThreads}
                  activeThreadId={wb.activeThreadId}
                  onOpenSpace={wb.selectSpace}
                  onSelectThread={(threadId, space) => {
                    wb.setLensPopoverOpen(false);
                    wb.selectThread(threadId, space);
                  }}
                  onForkThread={(threadId, fromNodeId, title) => {
                    void wb.forkThread(threadId, fromNodeId, title);
                  }}
                  onSwitchBranch={(threadId, leafNodeId) => {
                    void wb.switchBranch(threadId, leafNodeId);
                  }}
                  onCancelTurn={(threadId) => {
                    void wb.cancelTurn(threadId);
                  }}
                />
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
