/**
 * Code Studio stage (3-column WorkspaceViewRegistry):
 * - Registers `leftSlot` (Dept → Employee header + Code projects / Worktree & fork tree)
 * - Renders `centerStage` (worktree strip, inline approval/ambiguous cards, conversation stream,
 *   collapsible diffs & PTY, and bottom `CodeLaunchBar` with unified `Composer`)
 * - Registers `rightSlot` (`CodeRightInspector`: changed files, live preview, branch & 2-step merge)
 * - Registers `overviewSummary` (live subagents, review +/- diff stats, files, terminals)
 */
import { useEffect, useMemo, useRef, useState } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../app/contexts/ShellNavigationContext.tsx';
import { useOptionalWorkbench } from '../../app/WorkbenchContext.tsx';
import { useRegisterWorkspaceView } from '../../app/WorkspaceViewRegistry.tsx';
import type {
  PlaybookLaunchRequest,
  PlaybookRun,
  ScopeBinding,
  StudioSessionCtx,
  ThreadRecord,
  UnifiedMethod,
} from '../../contracts/os.ts';
import type { WorktreeSeedContext } from '../../lib/external-seeds.ts';
import { humanizeThreadStatus } from '../../lib/humanize.ts';
import { versionForLaunch } from '../../lib/playbook-resolver.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import { useStepBindings } from '../../lib/use-playbooks.ts';
import type { ComposerQueueItem } from '../../shell/Composer.tsx';
import { ChevronIcon, PlusIcon } from '../../shell/Icons.tsx';
import { InlineAttentionCards } from '../../shell/InlineAttentionCards.tsx';
import { useInlineBrowser } from '../../shell/InlineBrowserCard.tsx';
import { filterScopedPendingAttentions } from '../../lib/bridge/attention-cards.ts';
import { CodeConversationStream } from './CodeConversationStream.tsx';
import { CodeDockPanels } from './CodeDockPanels.tsx';
import { CodeLaunchBar } from './CodeLaunchBar.tsx';
import { CodeRightInspector } from './CodeRightInspector.tsx';
import type { CodeStudioPort } from './ports/codeStudioPort.ts';
import { useCodeWorktreeState } from './useCodeWorktreeState.ts';

export interface CodeStudioStageProps {
  worktree: string;
  codePort: CodeStudioPort;
  sessionCtx: StudioSessionCtx;
  activeThread?: ThreadRecord | null;
  seedContext?: WorktreeSeedContext | null;
  methods: UnifiedMethod[];
  scope: ScopeBinding;
  run?: PlaybookRun;
  catalogError?: string;
  onLaunch: (request: PlaybookLaunchRequest) => Promise<void>;
  messages: ThreadTurnMessage[];
  queue: ComposerQueueItem[];
  model: string;
  effort: string;
  modelOptions: string[];
  effortOptions: string[];
  onSend: (text: string) => Promise<boolean>;
  onSteerTurn?: (text: string, pinnedThreadId?: string) => Promise<{ ok: boolean; error?: string }>;
  onCancelTurn?: () => Promise<void>;
  onForkThread?: (fromNodeId: string, title?: string) => Promise<void>;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onRetryQueueHead?: () => void;
  onDispatchQueueHead?: () => void;
  onChangeModel: (v: string) => void;
  onChangeEffort: (v: string) => void;
  onNotify?: (text: string) => void;
}

export function CodeStudioStage({
  worktree,
  codePort,
  sessionCtx,
  activeThread,
  seedContext,
  methods,
  scope,
  run,
  catalogError,
  onLaunch,
  messages,
  queue,
  model,
  effort,
  modelOptions,
  effortOptions,
  onSend,
  onSteerTurn,
  onCancelTurn,
  onForkThread,
  onAddQueue,
  onRemoveQueue,
  onRetryQueueHead,
  onDispatchQueueHead,
  onChangeModel,
  onChangeEffort,
  onNotify,
}: CodeStudioStageProps) {
  const wb = useOptionalWorkbench();
  const shellNav = useOptionalShellNavigation();
  const isEn = (shellNav?.lang ?? wb?.lang) === 'en';
  const [mode, setMode] = useState<'free' | 'method'>('free');
  const [methodId, setMethodId] = useState('');
  const [launchError, setLaunchError] = useState('');
  const [launching, setLaunching] = useState(false);
  const [creatingWt, setCreatingWt] = useState(false);
  const [draftWtName, setDraftWtName] = useState('');
  const [stripMenu, setStripMenu] = useState<{ x: number; y: number } | null>(null);
  const [confirmStripMerge, setConfirmStripMerge] = useState(false);
  const launchLock = useRef(false);
  const hasShellNav = Boolean(shellNav);

  useEscapeLayer(
    2,
    Boolean(stripMenu),
    () => {
      setStripMenu(null);
      return true;
    },
    'strip-menu',
  );

  useEscapeLayer(
    3,
    creatingWt,
    () => {
      setCreatingWt(false);
      return true;
    },
    'inline-rename',
  );

  const wt = useCodeWorktreeState({ worktree, codePort, sessionCtx, onNotify });
  const wtRef = useRef(wt);
  wtRef.current = wt;
  const wbRef = useRef(wb);
  wbRef.current = wb;

  useEffect(() => {
    if (!stripMenu) return;
    const close = () => setStripMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (!hasShellNav && e.key === 'Escape') setStripMenu(null);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [hasShellNav, stripMenu]);

  const method =
    methods.find((m) => m.id === methodId && m.scope === 'code') ??
    methods.find((m) => m.scope === 'code');
  const version = method?.versions.find((v) => v.version === versionForLaunch(method));
  const bound = methods.find((m) => m.id === run?.method_id);
  const boundVersion = bound?.versions.find((v) => v.version === run?.version);
  const bindings = useStepBindings(mode === 'method' ? method?.id : undefined, version, scope);
  const firstBinding = version?.steps[0] && bindings.data?.[version.steps[0].id];

  const launch = async (instruction: string) => {
    if (!scope.id || !method || !version || !firstBinding || launchLock.current) return false;
    launchLock.current = true;
    setLaunching(true);
    setLaunchError('');
    try {
      await onLaunch({
        workspace_id: scope.id,
        worktree_id: worktree,
        method_id: method.id,
        version: version.version,
        instruction,
        scope,
      });
      setMode('free');
      return true;
    } catch (err) {
      setLaunchError(String(err));
      return false;
    } finally {
      launchLock.current = false;
      setLaunching(false);
    }
  };

  const branchLabel = worktreeStatusLabel(
    wt.worktreeStatus?.branch,
    seedContext?.branch,
    activeThread?.isolation_ref,
    worktree,
  );
  const isRunning = activeThread?.status === 'running' || messages.some((m) => m.streaming);
  const browser = useInlineBrowser(
    activeThread === undefined ? sessionCtx.thread_id : activeThread?.id,
    isRunning,
  );

  // Inline AttentionItem & fail-closed ambiguous_alert cards strictly scoped by (workspace_id, thread_id)
  const inlineAttentions = useMemo(
    () =>
      filterScopedPendingAttentions({
        pendingItems: wb?.pendingItems,
        resolvedApprovals: wb?.resolvedApprovals ?? {},
        studioId: 'code',
        workspaceId: sessionCtx.workspace_id || scope.id,
        threadId: activeThread?.id ?? sessionCtx.thread_id,
      }),
    [activeThread?.id, scope.id, sessionCtx.thread_id, sessionCtx.workspace_id, wb?.pendingItems, wb?.resolvedApprovals],
  );

  // Register Left Slot (Dept -> Employee switcher + Worktrees / Threads)
  const leftSlot = useMemo(() => {
    const curWb = wbRef.current;
    if (!curWb) return null;
    const expandedSet = new Set(curWb.expandedProjectIds);
    const forkedThreads = curWb.threads.filter(
      (th) =>
        !th.archived &&
        Boolean(th.parent_thread_id) &&
        th.studio_id === 'code' &&
        !curWb.codeProjects.some((g) =>
          g.worktrees.some((w) => w.id === th.id || w.id === th.isolation_ref),
        ),
    );
    return (
      <div className="code-left-slot">
        <div className="left-sec-head">
          <span className="left-sec-label">{isEn ? 'Branches & Threads' : '代码分支与会话'}</span>
          <button
            type="button"
            className="left-plus-btn"
            title={isEn ? 'New Worktree' : '新建分支'}
            aria-label={isEn ? 'New Worktree' : '新建分支'}
            onClick={() => {
              setDraftWtName('');
              setCreatingWt((v) => !v);
            }}
          >
            <PlusIcon />
          </button>
        </div>

        {creatingWt && (
          <div className="rail-inline-create">
            <input
              autoFocus
              aria-label={isEn ? 'New worktree name' : '新建分支名称'}
              value={draftWtName}
              placeholder={isEn ? 'New branch name, press Enter' : '输入新分支名称，回车创建'}
              onChange={(e) => setDraftWtName(e.target.value)}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing || e.keyCode === 229) return;
                if (e.key === 'Enter') {
                  e.preventDefault();
                  const trimmed = draftWtName.trim();
                  if (trimmed) wbRef.current?.createWorktree(trimmed);
                  setDraftWtName('');
                  setCreatingWt(false);
                } else if (!hasShellNav && e.key === 'Escape') {
                  setCreatingWt(false);
                }
              }}
            />
          </div>
        )}

        {curWb.codeProjects.map((group) => {
          const expanded = expandedSet.has(group.id);
          return (
            <div className="project-group" key={group.id}>
              <button
                type="button"
                className={`project-group-head ${expanded ? 'is-active' : ''}`}
                aria-expanded={expanded}
                onClick={() => wbRef.current?.handleToggleProject(group.id)}
              >
                <ChevronIcon size={10} />
                <span className="ellipsis" style={{ flex: 1 }}>
                  {group.label}
                </span>
                <span className="dim num">{group.count}</span>
              </button>
              {expanded && (
                <div className="project-group-items">
                  {group.worktrees.map((w) => {
                    const isSameWorkspace =
                      !group.workspaceId ||
                      !curWb.activeWorkspaceId ||
                      group.workspaceId === curWb.activeWorkspaceId;
                    return (
                    <button
                      key={`${group.id}:${w.id}`}
                      type="button"
                      className={`wt-row ${curWb.activeWorktreeId === w.id && isSameWorkspace ? 'is-active' : ''}`}
                      onClick={() =>
                        wbRef.current?.handleSelectWorktree(w.id, 'code', group.workspaceId ?? null)
                      }
                    >
                      <span
                        className={`sdot ${
                          w.status === 'running'
                            ? 'is-ok'
                            : w.status === 'review'
                              ? 'is-warn'
                              : 'is-idle'
                        }`}
                        aria-hidden="true"
                      />
                      <span className="ellipsis" style={{ flex: 1 }}>
                        {w.label}
                      </span>
                      <span className="wt-stat num">
                        {w.additions != null || w.deletions != null ? (
                          <>
                            <span className="add">+{w.additions ?? 0}</span>{' '}
                            <span className="del">-{w.deletions ?? 0}</span>
                          </>
                        ) : (
                          w.stat
                        )}
                      </span>
                    </button>
                    );
                  })}
                </div>
              )}
            </div>
          );
        })}

        {forkedThreads.map((th) => (
          <button
            key={th.id}
            type="button"
            className={`wt-row ${curWb.activeThreadId === th.id ? 'is-active' : ''}`}
            onClick={() => wbRef.current?.selectThread(th.id, 'code')}
          >
            <span
              className={`sdot ${th.status === 'running' ? 'is-ok' : 'is-warn'}`}
              aria-hidden="true"
            />
            <span className="ellipsis" style={{ flex: 1 }}>
              {th.title}
            </span>
            <span className="wt-stat">{isEn ? 'Fork' : '分叉'}</span>
          </button>
        ))}
      </div>
    );
  }, [
    creatingWt,
    draftWtName,
    wb?.activeDepartment?.id,
    wb?.activeDepartment?.name,
    wb?.activeEmployee?.id,
    wb?.activeEmployee?.name,
    wb?.activeThreadId,
    wb?.activeWorktreeId,
    wb?.codeProjects,
    wb?.expandedProjectIds,
    wb?.threads,
  ]);

  // Register Right Slot (Files / Live Preview / Git branch & 2-step merge)
  const rightSlot = useMemo(
    () => (
      <CodeRightInspector
        worktree={worktree}
        branchLabel={branchLabel}
        diffs={wt.diffs}
        totals={wt.totals}
        diffLoading={wt.diffLoading}
        worktreeBusy={wt.worktreeBusy}
        revertingPath={wt.revertingPath}
        readPreview={wt.readPreview}
        worktreeStatus={wt.worktreeStatus}
        mergeProbe={wt.mergeProbe}
        mergeResult={wt.mergeResult}
        seedContext={seedContext}
        onRefresh={() => void wtRef.current.loadWorktreeState()}
        onInspectFile={(fp) => void wtRef.current.handleInspectFile(fp)}
        onRevertFile={(fp) => void wtRef.current.handleRevertFile(fp)}
        onClosePreview={() => wtRef.current.setReadPreview(null)}
        onMergeCheck={() => void wtRef.current.handleMergeCheck()}
        onMergeWorktree={() => void wtRef.current.handleMergeWorktree()}
        onDismissMergeProbe={() => wtRef.current.setMergeProbe(null)}
        onDismissMergeResult={() => wtRef.current.setMergeResult(null)}
      />
    ),
    [
      branchLabel,
      seedContext,
      worktree,
      wt.diffLoading,
      wt.diffs,
      wt.mergeProbe,
      wt.mergeResult,
      wt.readPreview,
      wt.revertingPath,
      wt.totals,
      wt.worktreeBusy,
      wt.worktreeStatus,
    ],
  );

  // Register Center-Right TitleBar `工作区活动` Popover summary (deduplicated by task/thread ID)
  const overviewSummary = useMemo(
    () => ({
      subagentsCount: 0,
      reviewStats: { additions: wt.totals.add, deletions: wt.totals.del },
      filesCount: wt.diffs.length,
      terminalCount: wt.ptyOpen ? 1 : 0,
      tasksCount: isRunning ? 1 : 0,
      activeTaskIds: isRunning && activeThread?.id ? [activeThread.id] : [],
      artifactsCount: 0,
      items: [
        ...(isRunning && activeThread?.id
          ? [
              {
                id: `task:${activeThread.id}`,
                category: 'task' as const,
                title:
                  activeThread.title ||
                  (isEn ? `${branchLabel} thread task` : `${branchLabel} 对话任务`),
                meta: isEn ? 'Running' : '运行中',
              },
            ]
          : []),
        ...wt.diffs.slice(0, 4).map((d) => ({
          id: `diff:${d.file_path}`,
          category: 'review' as const,
          title: d.file_path,
          meta: `+${d.additions} -${d.deletions}`,
          actionLabel: isEn ? 'View' : '查看',
          onAction: () => void wtRef.current.handleInspectFile(d.file_path),
        })),
        ...(wt.ptyOpen
          ? [
              {
                id: 'pty:active',
                category: 'terminal' as const,
                title: isEn ? `${branchLabel} Terminal` : `${branchLabel} 隔离终端`,
                meta: wt.ptyRunning
                  ? isEn
                    ? 'Running'
                    : '运行中'
                  : isEn
                    ? 'Ready'
                    : '就绪',
              },
            ]
          : []),
      ],
    }),
    [
      activeThread?.id,
      activeThread?.title,
      branchLabel,
      isEn,
      isRunning,
      wt.diffs,
      wt.ptyOpen,
      wt.ptyRunning,
      wt.totals.add,
      wt.totals.del,
    ],
  );

  const slots = useMemo(
    () => ({ leftSlot, rightSlot, overviewSummary }),
    [leftSlot, overviewSummary, rightSlot],
  );
  useRegisterWorkspaceView(slots);

  return (
    <section className="space-view">
      {/* 36px Worktree Strip — streamlined to <=3 visible actions */}
      <div
        className="worktree-strip"
        onContextMenu={(e) => {
          e.preventDefault();
          setStripMenu({ x: e.clientX, y: e.clientY });
        }}
      >
        <div className="wt-strip-meta">
          <span className="status-chip mono">{branchLabel}</span>
          {activeThread?.parent_thread_id && (
            <span className="attribution-pill">{isEn ? 'Forked Branch' : '分叉分支'}</span>
          )}
          <span className="dim num" style={{ fontSize: 11.5 }}>
            {activeThread ? `${humanizeThreadStatus(activeThread.status)} · ` : ''}
            {model || (isEn ? 'Auto Match' : '自动匹配')} ·{' '}
            <span className="ok-ink">+{wt.totals.add}</span>{' '}
            <span className="crit-ink">-{wt.totals.del}</span>
          </span>
        </div>
        <div className="action-row" style={{ flex: 'none' }}>
          {!wt.worktreeStatus?.prepared && (
            <button
              type="button"
              className="btn-inst is-compact"
              disabled={wt.worktreeBusy}
              onClick={() => void wt.handlePrepareWorktree()}
            >
              {isEn ? 'Prepare Worktree' : '准备隔离副本'}
            </button>
          )}
          <button
            type="button"
            className="btn-ghost is-compact"
            onClick={() => wt.setPtyOpen((v) => !v)}
          >
            {isEn ? (wt.ptyOpen ? 'Hide Terminal' : 'Terminal') : wt.ptyOpen ? '收起终端' : '终端'}
          </button>
          <button
            type="button"
            className="btn-ghost is-compact"
            disabled={wt.diffLoading}
            onClick={() => void wt.loadWorktreeState()}
          >
            {isEn ? (wt.diffLoading ? 'Refreshing…' : 'Refresh') : wt.diffLoading ? '刷新中…' : '刷新'}
          </button>
          {isRunning && onCancelTurn && (
            <button
              type="button"
              className="btn-danger is-compact"
              onClick={() => void onCancelTurn()}
            >
              {isEn ? 'Abort Turn' : '中断本轮'}
            </button>
          )}
        </div>
      </div>

      <div className="detail-scroll">
        <div className="detail-stream-col">
          {/* Inline AttentionItem & fail-closed ambiguous_alert cards */}
          <InlineAttentionCards
            items={inlineAttentions}
            onResolve={wb?.actions.handleResolveApproval}
          />

          {wt.diffError && (
            <div className="error-banner" role="alert">
              <span>{wt.diffError}</span>
              <button
                type="button"
                className="btn-inst is-compact"
                onClick={() => void wt.loadWorktreeState()}
              >
                {isEn ? 'Retry' : '重试读取'}
              </button>
            </div>
          )}

          {wt.mergeResult && (
            <div className="all-clear-line" style={{ borderColor: 'var(--ok)' }}>
              <span>
                <span className="sdot is-ok" style={{ marginRight: 6, verticalAlign: 1 }} aria-hidden="true" />
                {wt.mergeResult.summary}
              </span>
              <button
                type="button"
                className="btn-ghost is-compact"
                onClick={() => wt.setMergeResult(null)}
              >
                {isEn ? 'Close' : '关闭'}
              </button>
            </div>
          )}

          {wt.mergeProbe && (
            <div
              className="all-clear-line"
              style={{ borderColor: wt.mergeProbe.merge_ready ? 'var(--ok)' : 'var(--crit)' }}
            >
              <span>
                <span
                  className={`sdot ${wt.mergeProbe.merge_ready ? 'is-ok' : 'is-crit'}`}
                  style={{ marginRight: 6, verticalAlign: 1 }}
                  aria-hidden="true"
                />
                {wt.mergeProbe.merge_summary}
                {wt.mergeProbe.conflicts && mergeProbeText(wt.mergeProbe.conflicts)}
              </span>
              <div className="action-row">
                {wt.mergeProbe.merge_ready && (
                  confirmStripMerge ? (
                    <div className="inline-confirm">
                      <button
                        type="button"
                        className="btn-danger is-compact"
                        disabled={wt.worktreeBusy}
                        onClick={() => {
                          setConfirmStripMerge(false);
                          void wt.handleMergeWorktree();
                        }}
                      >
                        {isEn ? 'Confirm Merge' : '确认合入主分支'}
                      </button>
                      <button
                        type="button"
                        className="btn-ghost is-compact"
                        onClick={() => setConfirmStripMerge(false)}
                      >
                        {isEn ? 'Cancel' : '取消'}
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      className="btn-ink is-compact"
                      disabled={wt.worktreeBusy}
                      onClick={() => setConfirmStripMerge(true)}
                    >
                      {isEn ? 'Merge to Main…' : '合入主分支…'}
                    </button>
                  )
                )}
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  onClick={() => wt.setMergeProbe(null)}
                >
                  {isEn ? 'Close' : '关闭'}
                </button>
              </div>
            </div>
          )}

          <CodeConversationStream
            worktree={worktree}
            messages={messages}
            seedContext={seedContext}
            browserCard={browser.card}
            browserNotice={browser.notice}
            onForkThread={onForkThread}
          />

          <CodeDockPanels
            run={run}
            bound={bound}
            boundVersion={boundVersion}
            diffs={wt.diffs}
            totals={wt.totals}
            diffLoading={wt.diffLoading}
            worktreeBusy={wt.worktreeBusy}
            revertingPath={wt.revertingPath}
            collapsedDiffs={wt.collapsedDiffs}
            allDiffsCollapsed={wt.allDiffsCollapsed}
            readPreview={wt.readPreview}
            ptyOpen={wt.ptyOpen}
            ptyInput={wt.ptyInput}
            ptyRunning={wt.ptyRunning}
            ptyHistory={wt.ptyHistory}
            ptyError={wt.ptyError}
            seedContext={seedContext}
            onToggleDiff={(fp) =>
              wt.setCollapsedDiffs((prev) => ({ ...prev, [fp]: !prev[fp] }))
            }
            onToggleAllDiffs={wt.toggleAllDiffs}
            onMergeCheck={() => void wt.handleMergeCheck()}
            onInspectFile={(fp) => void wt.handleInspectFile(fp)}
            onRevertFile={(fp) => void wt.handleRevertFile(fp)}
            onCloseReadPreview={() => wt.setReadPreview(null)}
            onTogglePty={() => wt.setPtyOpen((v) => !v)}
            onChangePtyInput={wt.setPtyInput}
            onRunShell={(cmd) => void wt.handleRunShell(cmd)}
          />
        </div>
      </div>

      <CodeLaunchBar
        worktree={worktree}
        mode={mode}
        onChangeMode={setMode}
        methods={methods}
        method={method}
        version={version}
        bindingsData={bindings.data}
        firstBinding={firstBinding}
        launching={launching}
        launchError={launchError}
        bindingsError={bindings.error}
        catalogError={catalogError}
        onSelectMethod={setMethodId}
        onLaunch={launch}
        activeThread={activeThread}
        queue={queue}
        model={model}
        effort={effort}
        modelOptions={modelOptions}
        effortOptions={effortOptions}
        onSend={onSend}
        onSteerTurn={onSteerTurn}
        onAddQueue={onAddQueue}
        onRemoveQueue={onRemoveQueue}
        onRetryQueueHead={onRetryQueueHead}
        onDispatchQueueHead={onDispatchQueueHead}
        onChangeModel={onChangeModel}
        onChangeEffort={onChangeEffort}
        browserTrigger={browser.trigger}
      />

      {stripMenu && (
        <div
          className="vw-context-menu"
          role="menu"
          style={{
            left: Math.min(stripMenu.x, window.innerWidth - 180),
            top: Math.min(stripMenu.y, window.innerHeight - 130),
          }}
          onClick={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            role="menuitem"
            className="vw-context-menu-item"
            onClick={() => {
              setStripMenu(null);
              void wt.loadWorktreeState();
            }}
          >
            {isEn ? 'Refresh Diffs' : '刷新改动对比'}
          </button>
          <button
            type="button"
            role="menuitem"
            className="vw-context-menu-item"
            onClick={() => {
              setStripMenu(null);
              void wt.handleMergeCheck();
            }}
          >
            {isEn ? 'Check Merge Readiness' : '检查可合并性'}
          </button>
          <button
            type="button"
            role="menuitem"
            className="vw-context-menu-item"
            onClick={() => {
              setStripMenu(null);
              wt.setPtyOpen((v) => !v);
            }}
          >
            {isEn
              ? wt.ptyOpen
                ? 'Hide Workspace Terminal'
                : 'Show Workspace Terminal'
              : wt.ptyOpen
                ? '收起工作区终端'
                : '展开工作区终端'}
          </button>
        </div>
      )}
    </section>
  );
}

function worktreeStatusLabel(
  statusBranch?: string | null,
  seedBranch?: string | null,
  isolationRef?: string | null,
  fallback?: string,
) {
  return statusBranch ?? seedBranch ?? isolationRef ?? fallback ?? 'main';
}

function mergeProbeText(conflicts: string[]) {
  return conflicts.length > 0 ? `：${conflicts.join('、')}` : '';
}
