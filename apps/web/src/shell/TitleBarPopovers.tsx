/**
 * Dual Floating Popovers anchored in the 40px TitleBar (replacing fixed RightTelemetryRail):
 * 1. `OverviewTitleTrigger`: Center-right floating `Overview` pill & downward summary card
 *    (rendered ONLY when Subagents, Review +/-, Files, Terminal, Background Tasks, or Artifacts exist).
 * 2. `AgyLensTitleCapsule`: Top-right floating `agy-lens` micro-capsule (`tok/s · ctx% · $`)
 *    expanding downward into the 4-tab floating popover (`实时 | 概览 | 额度 | 历史与清理`).
 */
import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { useEscapeLayer } from '../app/contexts/ShellNavigationContext.tsx';
import type { WorkspaceOverviewSummary } from '../app/WorkspaceViewRegistry.tsx';
import { useWorkbench } from '../app/WorkbenchContext.tsx';
import type { RightTabId } from '../contracts/os.ts';
import { t } from '../lib/i18n.ts';
import { ChevronIcon, CloseIcon, RefreshIcon, TelemetryIcon } from './Icons.tsx';
import { HistoryPane } from './right-rail/history/HistoryPane.tsx';
import { LivePane } from './right-rail/LivePane.tsx';
import { OverviewPane } from './right-rail/OverviewPane.tsx';
import { QuotaPane } from './right-rail/QuotaPane.tsx';
import { RunAttribution } from './right-rail/RunAttributionBar.tsx';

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
  task: '后台任务',
  artifact: '生成产物',
};

function usePopoverPresence(open: boolean, exitMs = 150) {
  const [rendered, setRendered] = useState(open);
  const [closing, setClosing] = useState(false);

  useEffect(() => {
    const reduced =
      typeof window !== 'undefined' &&
      window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;

    if (open) {
      setRendered(true);
      setClosing(false);
      return;
    }
    if (!rendered) return;
    if (reduced) {
      setClosing(false);
      setRendered(false);
      return;
    }
    setClosing(true);
    const timer = window.setTimeout(() => {
      setClosing(false);
      setRendered(false);
    }, exitMs);
    return () => window.clearTimeout(timer);
  }, [exitMs, open, rendered]);

  return { rendered, state: closing ? 'closing' : 'open' } as const;
}

export function OverviewTitleTrigger({
  summary,
}: {
  summary?: WorkspaceOverviewSummary | null;
}) {
  const wb = useWorkbench();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const dialogId = useId();
  const presence = usePopoverPresence(wb.overviewPopoverOpen, 150);

  const reviewTotal =
    (summary?.reviewStats?.additions ?? 0) + (summary?.reviewStats?.deletions ?? 0);
  const subagents = (summary?.subagentsCount ?? 0) + wb.derived.parallelCount;
  const files = summary?.filesCount ?? 0;
  const terminals = summary?.terminalCount ?? 0;
  const tasks = summary?.tasksCount ?? 0;
  const artifacts = summary?.artifactsCount ?? 0;

  const hasContent =
    subagents > 0 ||
    reviewTotal > 0 ||
    files > 0 ||
    terminals > 0 ||
    tasks > 0 ||
    artifacts > 0 ||
    (summary?.items?.length ?? 0) > 0;

  const closeAndRestoreFocus = useCallback(() => {
    wb.setOverviewPopoverOpen(false);
    requestAnimationFrame(() => triggerRef.current?.focus());
  }, [wb]);

  useEscapeLayer(2, wb.overviewPopoverOpen, () => {
    closeAndRestoreFocus();
    return true;
  });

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

  if (!hasContent) return null;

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
        title="工作区实时总览"
      >
        {subagents > 0 && <span className="ring-pulse" aria-hidden="true" />}
        <span>Overview</span>
        {reviewTotal > 0 && summary?.reviewStats && (
          <span className="tb-overview-diff">
            <span className="add">+{summary.reviewStats.additions}</span>{' '}
            <span className="del">-{summary.reviewStats.deletions}</span>
          </span>
        )}
        {subagents > 0 && <span className="dim">· {subagents}</span>}
        <ChevronIcon size={10} />
      </button>

      {presence.rendered && (
        <div
          id={dialogId}
          className="tb-popover-card is-overview"
          data-state={presence.state}
          aria-hidden={presence.state === 'closing' ? true : undefined}
          role="dialog"
          aria-label="当前工作区实时总览"
        >
          <div className="tb-popover-head">
            <strong>工作区实时总览</strong>
            <div className="tb-popover-head-right">
              <span className="tb-popover-meta num">
                {subagents} 并行 · {files} 文件 · {artifacts} 产物
              </span>
              <button
                type="button"
                className="icon-btn"
                aria-label="关闭工作区总览"
                title="关闭"
                onClick={closeAndRestoreFocus}
              >
                <CloseIcon size={11} />
              </button>
            </div>
          </div>

          <div className="tb-overview-stats">
            {subagents > 0 && (
              <div className="tb-ov-stat">
                <span>子任务</span>
                <strong className="num">{subagents}</strong>
              </div>
            )}
            {summary?.reviewStats && reviewTotal > 0 && (
              <div className="tb-ov-stat">
                <span>代码评审</span>
                <strong className="num">
                  <span className="add">+{summary.reviewStats.additions}</span>{' '}
                  <span className="del">-{summary.reviewStats.deletions}</span>
                </strong>
              </div>
            )}
            {files > 0 && (
              <div className="tb-ov-stat">
                <span>活跃文件</span>
                <strong className="num">{files}</strong>
              </div>
            )}
            {terminals > 0 && (
              <div className="tb-ov-stat">
                <span>终端</span>
                <strong className="num">{terminals}</strong>
              </div>
            )}
            {tasks > 0 && (
              <div className="tb-ov-stat">
                <span>后台任务</span>
                <strong className="num">{tasks}</strong>
              </div>
            )}
            {artifacts > 0 && (
              <div className="tb-ov-stat">
                <span>产物</span>
                <strong className="num">{artifacts}</strong>
              </div>
            )}
          </div>

          {summary?.items && summary.items.length > 0 && (
            <div className="tb-overview-list">
              {summary.items.map((item) => (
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
  const lensDialogId = useId();
  const isTauriMode = wb.bridge.mode === 'tauri';
  const presence = usePopoverPresence(wb.lensPopoverOpen, 150);

  const ov = wb.derived.overviewMetrics;
  const ctxPct =
    ov.contextWindow > 0 ? Math.min(100, Math.round((ov.usedTokens / ov.contextWindow) * 100)) : 0;
  const tokSecLabel = ov.streamTokPerSec > 0 ? `${ov.streamTokPerSec.toFixed(0)} tok/s` : '待机';

  const activeLensTab: RightTabId =
    wb.rtab === 'live' || wb.rtab === 'overview' || wb.rtab === 'quota' || wb.rtab === 'history'
      ? wb.rtab
      : 'overview';

  useEscapeLayer(2, wb.lensPopoverOpen, () => {
    wb.setLensPopoverOpen(false);
    requestAnimationFrame(() => triggerRef.current?.focus());
    return true;
  });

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
          id={lensDialogId}
          className="tb-popover-card is-lens"
          data-state={presence.state}
          aria-hidden={presence.state === 'closing' ? true : undefined}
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
