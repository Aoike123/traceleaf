/**
 * Code Studio stage (3-column WorkspaceViewRegistry):
 * - Registers `leftSlot` (Dept → Employee header + Code projects / Worktree & fork tree)
 * - Renders `centerStage` (worktree strip, inline approval/ambiguous cards, conversation stream,
 *   collapsible diffs & PTY, and bottom `CodeLaunchBar` with unified `Composer`)
 * - Registers `rightSlot` (`CodeRightInspector`: changed files, live preview, branch & 2-step merge)
 * - Registers `overviewSummary` (live subagents, review +/- diff stats, files, terminals)
 */
import { useEffect, useMemo, useRef, useState } from 'react';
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
import { BotIcon, ChevronIcon, PlusIcon } from '../../shell/Icons.tsx';
import { useInlineBrowser } from '../../shell/InlineBrowserCard.tsx';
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
  onSteerTurn?: (text: string) => Promise<void>;
  onCancelTurn?: () => Promise<void>;
  onForkThread?: (fromNodeId: string, title?: string) => Promise<void>;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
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
  onChangeModel,
  onChangeEffort,
  onNotify,
}: CodeStudioStageProps) {
  const wb = useOptionalWorkbench();
  const [mode, setMode] = useState<'free' | 'method'>('free');
  const [methodId, setMethodId] = useState('');
  const [launchError, setLaunchError] = useState('');
  const [launching, setLaunching] = useState(false);
  const [creatingWt, setCreatingWt] = useState(false);
  const [draftWtName, setDraftWtName] = useState('');
  const [stripMenu, setStripMenu] = useState<{ x: number; y: number } | null>(null);
  const [confirmStripMerge, setConfirmStripMerge] = useState(false);
  const launchLock = useRef(false);

  const wt = useCodeWorktreeState({ worktree, codePort, sessionCtx, onNotify });
  const wtRef = useRef(wt);
  wtRef.current = wt;
  const wbRef = useRef(wb);
  wbRef.current = wb;

  useEffect(() => {
    if (!stripMenu) return;
    const close = () => setStripMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setStripMenu(null);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [stripMenu]);

  const method =
    methods.find((m) => m.id === methodId && m.scope === 'code') ??
    methods.find((m) => m.scope === 'code');
  const version = method?.versions.find((v) => v.version === versionForLaunch(method));
  const bound = methods.find((m) => m.id === run?.method_id);
  const boundVersion = bound?.versions.find((v) => v.version === run?.version);
  const bindings = useStepBindings(mode === 'method' ? method?.id : undefined, version, scope);
  const firstBinding = version?.steps[0] && bindings.data?.[version.steps[0].id];

  const launch = async (instruction: string) => {
    if (!method || !version || !firstBinding || launchLock.current) return false;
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

  // Inline AttentionItem & fail-closed ambiguous_alert cards for Code studio / active thread
  const inlineAttentions = useMemo(() => {
    if (!wb?.pendingItems) return [];
    return wb.pendingItems.filter(
      (item) =>
        item.status === 'pending' &&
        !wb.resolvedApprovals[item.id] &&
        (item.studio_id === 'code' ||
          item.kind === 'ambiguous_alert' ||
          (activeThread?.id && item.thread_id === activeThread.id)),
    );
  }, [activeThread?.id, wb?.pendingItems, wb?.resolvedApprovals]);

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
        {curWb.activeEmployee && (
          <button
            type="button"
            className="left-emp-card"
            onClick={() => wbRef.current?.setActiveOverlay('org')}
            title="切换部门或数字员工"
          >
            <BotIcon size={13} />
            <div className="left-emp-meta ellipsis">
              <span className="dim" style={{ fontSize: 10.5 }}>
                {curWb.activeDepartment?.name ?? '研发部'}
              </span>
              <strong className="ellipsis">{curWb.activeEmployee.name}</strong>
            </div>
            <span className="dim" style={{ fontSize: 10.5 }}>切换</span>
          </button>
        )}

        <div className="left-sec-head">
          <span className="left-sec-label">代码分支与会话</span>
          <button
            type="button"
            className="left-plus-btn"
            title="新建分支"
            aria-label="新建分支"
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
              value={draftWtName}
              placeholder="输入新分支名称，回车创建"
              onChange={(e) => setDraftWtName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault();
                  const trimmed = draftWtName.trim();
                  if (trimmed) wbRef.current?.createWorktree(trimmed);
                  setDraftWtName('');
                  setCreatingWt(false);
                } else if (e.key === 'Escape') {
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
                  {group.worktrees.map((w) => (
                    <button
                      key={w.id}
                      type="button"
                      className={`wt-row ${curWb.activeWorktreeId === w.id ? 'is-active' : ''}`}
                      onClick={() => wbRef.current?.handleSelectWorktree(w.id, 'code')}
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
                  ))}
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
            <span className="wt-stat">分叉</span>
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

  // Register Center-Right TitleBar `Overview` Popover summary
  const overviewSummary = useMemo(
    () => ({
      subagentsCount: isRunning ? 1 : 0,
      reviewStats: { additions: wt.totals.add, deletions: wt.totals.del },
      filesCount: wt.diffs.length,
      terminalCount: wt.ptyOpen ? 1 : 0,
      tasksCount: isRunning ? 1 : 0,
      artifactsCount: 0,
      items: [
        ...wt.diffs.slice(0, 4).map((d) => ({
          id: `diff:${d.file_path}`,
          category: 'review' as const,
          title: d.file_path,
          meta: `+${d.additions} -${d.deletions}`,
          actionLabel: '查看',
          onAction: () => void wtRef.current.handleInspectFile(d.file_path),
        })),
        ...(wt.ptyOpen
          ? [
              {
                id: 'pty:active',
                category: 'terminal' as const,
                title: `${branchLabel} 隔离终端`,
                meta: wt.ptyRunning ? '运行中' : '就绪',
              },
            ]
          : []),
      ],
    }),
    [branchLabel, isRunning, wt.diffs, wt.ptyOpen, wt.ptyRunning, wt.totals.add, wt.totals.del],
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
        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
          <span className="status-chip mono">{branchLabel}</span>
          {activeThread?.parent_thread_id && <span className="attribution-pill">分叉分支</span>}
          <span className="dim num" style={{ fontSize: 11.5 }}>
            {activeThread ? `${humanizeThreadStatus(activeThread.status)} · ` : ''}
            {model || '自动匹配'} ·{' '}
            <span style={{ color: 'var(--ok)' }}>+{wt.totals.add}</span>{' '}
            <span style={{ color: 'var(--crit-soft)' }}>-{wt.totals.del}</span>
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
              准备隔离副本
            </button>
          )}
          <button
            type="button"
            className="btn-ghost is-compact"
            onClick={() => wt.setPtyOpen((v) => !v)}
          >
            {wt.ptyOpen ? '收起终端' : '终端'}
          </button>
          <button
            type="button"
            className="btn-ghost is-compact"
            disabled={wt.diffLoading}
            onClick={() => void wt.loadWorktreeState()}
          >
            {wt.diffLoading ? '刷新中…' : '刷新'}
          </button>
          {isRunning && onCancelTurn && (
            <button
              type="button"
              className="btn-danger is-compact"
              onClick={() => void onCancelTurn()}
            >
              中断本轮
            </button>
          )}
        </div>
      </div>

      <div className="detail-scroll">
        <div className="detail-stream-col">
          {/* Inline AttentionItem & fail-closed ambiguous_alert cards */}
          {inlineAttentions.map((item) => (
            <div
              key={item.id}
              role="alert"
              className={`inline-attention-card ${
                item.kind === 'ambiguous_alert' ? 'is-ambiguous' : ''
              }`}
            >
              <div className="inline-attention-head">
                <span
                  className={`sdot ${
                    item.kind === 'ambiguous_alert' ? 'is-crit' : 'is-warn'
                  }`}
                  aria-hidden="true"
                />
                <strong>
                  {typeof item.payload_json?.title === 'string' && item.payload_json.title
                    ? item.payload_json.title
                    : item.kind === 'ambiguous_alert'
                      ? '状态未明安全锁定'
                      : '待人工确认'}
                </strong>
                {item.kind === 'ambiguous_alert' && (
                  <span className="attribution-pill">状态未明 · 已锁定</span>
                )}
              </div>
              <p className="dim" style={{ fontSize: 12, margin: '4px 0 8px' }}>
                {item.summary}
              </p>
              <div className="action-row">
                <button
                  type="button"
                  className="btn-ink is-compact"
                  onClick={() =>
                    wb?.actions.handleResolveApproval(item.id, '已确认放行继续', {
                      approved: true,
                      verified: true,
                    })
                  }
                >
                  {item.kind === 'ambiguous_alert' ? '确认无重复副作用并解除锁定' : '批准继续'}
                </button>
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  onClick={() =>
                    wb?.actions.handleResolveApproval(item.id, '已拒绝取消', {
                      approved: false,
                      verified: false,
                    })
                  }
                >
                  驳回
                </button>
              </div>
            </div>
          ))}

          {wt.diffError && (
            <div className="error-banner" role="alert">
              <span>{wt.diffError}</span>
              <button
                type="button"
                className="btn-inst is-compact"
                onClick={() => void wt.loadWorktreeState()}
              >
                重试读取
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
                关闭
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
                        确认合入主分支
                      </button>
                      <button
                        type="button"
                        className="btn-ghost is-compact"
                        onClick={() => setConfirmStripMerge(false)}
                      >
                        取消
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      className="btn-ink is-compact"
                      disabled={wt.worktreeBusy}
                      onClick={() => setConfirmStripMerge(true)}
                    >
                      合入主分支…
                    </button>
                  )
                )}
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  onClick={() => wt.setMergeProbe(null)}
                >
                  关闭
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
            刷新改动对比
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
            检查可合并性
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
            {wt.ptyOpen ? '收起工作区终端' : '展开工作区终端'}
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
