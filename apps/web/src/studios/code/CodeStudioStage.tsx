/**
 * Code Studio stage: live CodeStudioPort worktree isolation, unified diffs,
 * real single-file code_revert & code_read, merge_check readiness, interactive
 * code_shell PTY drawer, pi live streaming (separate reasoning vs output + worked_steps),
 * and per-turn thread forking.
 */
import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type {
  CodeDiffFile,
  CodeShellResult,
  CodeWorktreeStatus,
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
import { Composer, type ComposerQueueItem } from '../../shell/Composer.tsx';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { ChevronIcon, TerminalIcon } from '../../shell/Icons.tsx';
import { useInlineBrowser } from '../../shell/InlineBrowserCard.tsx';
import { PlaybookSteps } from '../../shell/PlaybookSteps.tsx';
import type {
  CodeReadResult,
  CodeStudioPort,
  CodeWorktreeMergeResult,
} from './ports/codeStudioPort.ts';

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
  route: string;
  modelOptions: string[];
  effortOptions: string[];
  routeOptions: string[];
  onSend: (text: string) => Promise<boolean>;
  onSteerTurn?: (text: string) => Promise<void>;
  onCancelTurn?: () => Promise<void>;
  onForkThread?: (fromNodeId: string, title?: string) => Promise<void>;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onChangeModel: (v: string) => void;
  onChangeEffort: (v: string) => void;
  onChangeRoute: (v: string) => void;
  onNotify?: (text: string) => void;
}

interface PtyHistoryEntry {
  id: string;
  command: string;
  exitCode: number | null;
  stdout: string;
  stderr: string;
  ptyAllocated: boolean;
  durationMs: number;
}

function splitHunkLines(hunk: string) {
  return hunk.split('\n').map((line) => {
    if (line.startsWith('@@')) return { cls: 'dim', text: line };
    if (line.startsWith('+')) return { cls: 'add', text: line };
    if (line.startsWith('-')) return { cls: 'del', text: line };
    return { cls: '', text: line };
  });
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
  route,
  modelOptions,
  effortOptions,
  routeOptions,
  onSend,
  onSteerTurn,
  onCancelTurn,
  onForkThread,
  onAddQueue,
  onRemoveQueue,
  onChangeModel,
  onChangeEffort,
  onChangeRoute,
  onNotify,
}: CodeStudioStageProps) {
  const [workedOpen, setWorkedOpen] = useState(true);
  const [ptyOpen, setPtyOpen] = useState(false);
  const [ptyInput, setPtyInput] = useState('');
  const [ptyRunning, setPtyRunning] = useState(false);
  const [ptyHistory, setPtyHistory] = useState<PtyHistoryEntry[]>([]);
  const [ptyError, setPtyError] = useState('');

  const [diffs, setDiffs] = useState<CodeDiffFile[]>([]);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState('');
  const [revertingPath, setRevertingPath] = useState<string | null>(null);
  const [readPreview, setReadPreview] = useState<CodeReadResult | null>(null);
  const [worktreeStatus, setWorktreeStatus] = useState<CodeWorktreeStatus | null>(null);
  const [mergeProbe, setMergeProbe] = useState<CodeWorktreeStatus | null>(null);
  const [mergeResult, setMergeResult] = useState<CodeWorktreeMergeResult | null>(null);
  const [worktreeBusy, setWorktreeBusy] = useState(false);
  const [worktreeListCount, setWorktreeListCount] = useState<number | null>(null);

  const [collapsedDiffs, setCollapsedDiffs] = useState<Record<string, boolean>>({});
  const [openReasoningByMsg, setOpenReasoningByMsg] = useState<Record<string, boolean>>({});
  const [openStepsByMsg, setOpenStepsByMsg] = useState<Record<string, boolean>>({});

  const [mode, setMode] = useState<'free' | 'method'>('free');
  const [methodId, setMethodId] = useState('');
  const [launchError, setLaunchError] = useState('');
  const [launching, setLaunching] = useState(false);
  const launchLock = useRef(false);

  const loadWorktreeState = useCallback(async () => {
    setDiffLoading(true);
    setDiffError('');
    try {
      const [status, liveDiffs] = await Promise.all([
        codePort.getWorktreeStatus(sessionCtx).catch(() => null),
        codePort.getDiff(sessionCtx),
      ]);
      if (status) setWorktreeStatus(status);
      setDiffs(liveDiffs);
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      setDiffLoading(false);
    }
  }, [codePort, sessionCtx]);

  useEffect(() => {
    setMergeProbe(null);
    setMergeResult(null);
    setReadPreview(null);
    setPtyHistory([]);
    setPtyError('');
    void loadWorktreeState();
  }, [loadWorktreeState, worktree]);

  const handlePrepareWorktree = async () => {
    setWorktreeBusy(true);
    setDiffError('');
    try {
      const status = await codePort.prepareWorktree(sessionCtx);
      setWorktreeStatus(status);
      const list = await codePort.listWorktrees(sessionCtx).catch(() => []);
      if (list.length > 0) setWorktreeListCount(list.length);
      onNotify?.(`已就绪隔离副本 ${status.branch}`);
      await loadWorktreeState();
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      setWorktreeBusy(false);
    }
  };

  const handleMergeCheck = async () => {
    setWorktreeBusy(true);
    setDiffError('');
    setMergeResult(null);
    try {
      const probe = await codePort.mergeCheck(sessionCtx);
      setMergeProbe(probe);
      onNotify?.(probe.merge_summary ?? `合入预检：${probe.merge_ready ? '无冲突' : '存在冲突'}`);
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      setWorktreeBusy(false);
    }
  };

  const handleMergeWorktree = async () => {
    if (!mergeProbe?.merge_ready) return;
    setWorktreeBusy(true);
    setDiffError('');
    try {
      const merged = await codePort.mergeWorktree(sessionCtx, mergeProbe.branch);
      setMergeResult(merged);
      setMergeProbe(null);
      onNotify?.(merged.summary);
      await loadWorktreeState();
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      setWorktreeBusy(false);
    }
  };

  const handleRevertFile = async (filePath: string) => {
    setRevertingPath(filePath);
    setDiffError('');
    try {
      const result = await codePort.revertFile(sessionCtx, filePath);
      onNotify?.(`已还原 ${result.path} (${result.outcome})`);
      await loadWorktreeState();
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      setRevertingPath(null);
    }
  };

  const handleInspectFile = async (filePath: string) => {
    setDiffError('');
    try {
      const content = await codePort.readFile(sessionCtx, filePath, { startLine: 1, endLine: 120 });
      setReadPreview(content);
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRunShell = async (rawCommand: string) => {
    const command = rawCommand.trim();
    if (!command || ptyRunning) return;
    setPtyRunning(true);
    setPtyError('');
    setPtyOpen(true);
    try {
      const res: CodeShellResult = await codePort.runShell(sessionCtx, command);
      setPtyHistory((prev) => [
        ...prev,
        {
          id: `pty_${Date.now().toString(36)}_${prev.length}`,
          command: res.command,
          exitCode: res.exit_code,
          stdout: res.stdout,
          stderr: res.stderr,
          ptyAllocated: res.pty_allocated,
          durationMs: res.duration_ms,
        },
      ]);
      setPtyInput('');
      await loadWorktreeState();
    } catch (err) {
      setPtyError(err instanceof Error ? err.message : String(err));
    } finally {
      setPtyRunning(false);
    }
  };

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

  const totals = useMemo(
    () =>
      diffs.reduce(
        (acc, d) => ({ add: acc.add + d.additions, del: acc.del + d.deletions }),
        { add: 0, del: 0 },
      ),
    [diffs],
  );

  const allDiffsCollapsed =
    diffs.length > 0 && diffs.every((d) => !!collapsedDiffs[d.file_path]);

  const toggleAllDiffs = () => {
    const nextState = !allDiffsCollapsed;
    const next: Record<string, boolean> = {};
    for (const d of diffs) next[d.file_path] = nextState;
    setCollapsedDiffs(next);
  };

  const branchLabel =
    worktreeStatus?.branch ??
    seedContext?.branch ??
    activeThread?.isolation_ref ??
    worktree;
  const focusSubLabel =
    seedContext?.fileFocus ??
    worktreeStatus?.root_path ??
    sessionCtx.root_path;

  const lastPty = ptyHistory.at(-1);
  const latestUserMessage = messages.findLast((message) => message.role === 'user');
  const browser = useInlineBrowser(
    activeThread === undefined ? sessionCtx.thread_id : activeThread?.id,
    activeThread?.status === 'running' || messages.some((message) => message.streaming),
  );

  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <div style={{ display: 'flex', alignItems: 'baseline', minWidth: 0, gap: 6 }}>
            <span className="detail-bar-title">
              {seedContext?.title ?? `代码工作台 / ${worktree}`}
            </span>
            <span className="detail-bar-sub mono ellipsis">{focusSubLabel}</span>
            {activeThread?.parent_thread_id && (
              <span className="attribution-pill" style={{ flex: 'none' }}>
                分叉分支
              </span>
            )}
          </div>
          <span className="detail-bar-status num">
            <span className="ring-pulse" aria-hidden="true" />
            <span>
              {activeThread ? `${humanizeThreadStatus(activeThread.status)} · ` : ''}
              {model} ·{' '}
              <span style={{ color: 'var(--ok)' }}>+{totals.add}</span>{' '}
              <span style={{ color: 'var(--crit)' }}>-{totals.del}</span>
            </span>
          </span>
        </div>
      </div>

      {/* Worktree control strip */}
      <div
        className="stage-toolbar"
        style={{
          padding: '6px 20px',
          borderBottom: '1px solid var(--line)',
          background: 'var(--surface-left)',
        }}
      >
        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
          <span className="status-chip mono">{branchLabel}</span>
          {worktreeStatus?.prepared && (
            <span className="dim num" style={{ fontSize: 11 }}>
              隔离副本已挂载{worktreeListCount != null ? ` · 共 ${worktreeListCount} 个` : ''}
            </span>
          )}
        </div>
        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
          <button
            type="button"
            className="btn-xs"
            disabled={worktreeBusy}
            onClick={() => void handlePrepareWorktree()}
          >
            准备隔离副本
          </button>
          <button
            type="button"
            className="quiet-btn"
            disabled={diffLoading}
            onClick={() => void loadWorktreeState()}
          >
            {diffLoading ? '刷新中…' : '刷新改动'}
          </button>
          <button
            type="button"
            className="btn-accent-xs"
            disabled={worktreeBusy}
            onClick={() => void handleMergeCheck()}
          >
            检查可合并性
          </button>
          {mergeProbe?.merge_ready && (
            <button
              type="button"
              className="btn-accent-xs"
              disabled={worktreeBusy}
              onClick={() => void handleMergeWorktree()}
            >
              确认合入主分支
            </button>
          )}
          {(activeThread?.status === 'running' || messages.some((m) => m.streaming)) &&
            onCancelTurn && (
              <button
                type="button"
                className="btn-xs"
                style={{ color: 'var(--crit)' }}
                onClick={() => void onCancelTurn()}
              >
                中断本轮
              </button>
            )}
        </div>
      </div>

      <div className="detail-scroll">
        <div className="detail-stream-col">
          {diffError && <p role="alert">{diffError}</p>}

          {mergeResult && (
            <div className="all-clear-line" style={{ borderColor: 'var(--ok)' }}>
              <span>
                <span
                  className="sdot is-ok"
                  style={{ marginRight: 6, verticalAlign: 1 }}
                  aria-hidden="true"
                />
                {mergeResult.summary}
              </span>
              <button
                type="button"
                className="quiet-btn"
                onClick={() => setMergeResult(null)}
              >
                关闭
              </button>
            </div>
          )}

          {mergeProbe && (
            <div
              className="all-clear-line"
              style={{
                borderColor: mergeProbe.merge_ready ? 'var(--ok)' : 'var(--crit)',
              }}
            >
              <span>
                <span
                  className={`sdot ${mergeProbe.merge_ready ? 'is-ok' : 'is-crit'}`}
                  style={{ marginRight: 6, verticalAlign: 1 }}
                  aria-hidden="true"
                />
                {mergeProbe.merge_summary}
                {mergeProbe.conflicts && mergeProbe.conflicts.length > 0
                  ? `：${mergeProbe.conflicts.join('、')}`
                  : ''}
              </span>
              <div style={{ display: 'inline-flex', gap: 6 }}>
                {mergeProbe.merge_ready && (
                  <button
                    type="button"
                    className="btn-accent-xs"
                    disabled={worktreeBusy}
                    onClick={() => void handleMergeWorktree()}
                  >
                    确认合入主分支
                  </button>
                )}
                <button
                  type="button"
                  className="quiet-btn"
                  onClick={() => setMergeProbe(null)}
                >
                  关闭
                </button>
              </div>
            </div>
          )}

          {messages.length === 0 && seedContext && (
            <div className="stream-prompt-bubble">{seedContext.prompt}</div>
          )}
          {!latestUserMessage && browser.card}
          {browser.notice}
          {messages.length === 0 && seedContext && (
            <>
              <div className="worked-block">
                <button
                  type="button"
                  className="worked-sum"
                  aria-expanded={workedOpen}
                  onClick={() => setWorkedOpen((v) => !v)}
                  style={{ width: '100%' }}
                >
                  <span
                    style={{
                      display: 'inline-flex',
                      transform: workedOpen ? 'rotate(90deg)' : 'none',
                      transition: 'transform .15s var(--ease)',
                    }}
                  >
                    <ChevronIcon className="chev" size={12} />
                  </span>
                  <span>{seedContext.workedSummary}</span>
                  <span className="dim num" style={{ marginLeft: 'auto' }}>
                    {seedContext.workedMeta}
                  </span>
                </button>
                {workedOpen && (
                  <div className="worked-body">
                    {seedContext.workedSteps.map((s) => (
                      <div key={s.id} style={s.tone === 'ok' ? { color: 'var(--ok)' } : undefined}>
                        {s.text}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </>
          )}

          {run && bound && boundVersion && (
            <section className="ops-section" aria-label="已启动的做法">
              <h3 className="section-title">
                {bound.title} · v{run.version} <small>已启动</small>
              </h3>
              <p>{run.instruction}</p>
              <PlaybookSteps version={boundVersion} activeStep={run.step_id} />
            </section>
          )}

          {/* Live pi Thread Messages & Streaming Channels */}
          {messages.map((m) => {
            if (m.role === 'user') {
              return (
                <Fragment key={m.id}>
                  <div className="stream-prompt-bubble">
                    <div>{m.text}</div>
                    {(m.focusLabel || m.trackLabel) && (
                      <div className="dim num" style={{ fontSize: 10.5, marginTop: 3 }}>
                        {[m.focusLabel, m.trackLabel].filter(Boolean).join(' · ')}
                      </div>
                    )}
                  </div>
                  {m === latestUserMessage && browser.card}
                </Fragment>
              );
            }

            const reasoningOpen = !!openReasoningByMsg[m.id];
            const stepsOpen = openStepsByMsg[m.id] ?? m.workedSteps.length > 0;
            return (
              <div
                key={m.id}
                style={{ display: 'flex', flexDirection: 'column', gap: 6 }}
              >
                {m.reasoningText && (
                  <div className="worked-block">
                    <button
                      type="button"
                      className="worked-sum"
                      aria-expanded={reasoningOpen}
                      onClick={() =>
                        setOpenReasoningByMsg((prev) => ({ ...prev, [m.id]: !prev[m.id] }))
                      }
                      style={{ width: '100%' }}
                    >
                      <span
                        style={{
                          display: 'inline-flex',
                          transform: reasoningOpen ? 'rotate(90deg)' : 'none',
                          transition: 'transform .15s var(--ease)',
                        }}
                      >
                        <ChevronIcon className="chev" size={12} />
                      </span>
                      <span>深度思考过程</span>
                      <span className="dim num" style={{ marginLeft: 'auto' }}>
                        {m.reasoningText.length} 字
                      </span>
                    </button>
                    {reasoningOpen && (
                      <div className="worked-body" style={{ whiteSpace: 'pre-wrap' }}>
                        {m.reasoningText}
                      </div>
                    )}
                  </div>
                )}

                {m.workedSteps.length > 0 && (
                  <div className="worked-block">
                    <button
                      type="button"
                      className="worked-sum"
                      aria-expanded={stepsOpen}
                      onClick={() =>
                        setOpenStepsByMsg((prev) => ({ ...prev, [m.id]: !prev[m.id] }))
                      }
                      style={{ width: '100%' }}
                    >
                      <span
                        style={{
                          display: 'inline-flex',
                          transform: stepsOpen ? 'rotate(90deg)' : 'none',
                          transition: 'transform .15s var(--ease)',
                        }}
                      >
                        <ChevronIcon className="chev" size={12} />
                      </span>
                      <span>
                        执行步骤 · {m.workedSteps.length} 项
                        {m.streaming ? '（实时更新中）' : ''}
                      </span>
                    </button>
                    {stepsOpen && (
                      <div className="worked-body">
                        {m.workedSteps.map((st) => (
                          <div
                            key={st.id}
                            style={
                              st.ok === true
                                ? { color: 'var(--ok)' }
                                : st.ok === false
                                  ? { color: 'var(--crit)' }
                                  : undefined
                            }
                          >
                            {st.title}
                            {st.duration_ms != null ? ` (${st.duration_ms}ms)` : ''}
                            {st.detail ? ` · ${st.detail}` : ''}
                            {st.wrote_targets && st.wrote_targets.length > 0
                              ? ` → ${st.wrote_targets.join(', ')}`
                              : ''}
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                )}

                <div className="stream-reply-note" style={{ maxWidth: '100%' }}>
                  <div style={{ color: 'var(--fg)', whiteSpace: 'pre-wrap' }}>
                    {m.text || (m.streaming ? '正在生成回复…' : '')}
                  </div>
                  <div
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: 8,
                      marginTop: 6,
                    }}
                  >
                    <span className="dim num" style={{ fontSize: 10.5 }}>
                      {[
                        m.streaming ? '实时流式输出中' : m.trackLabel,
                        m.tokensSummary,
                        m.costUsd != null ? `$${m.costUsd.toFixed(4)}` : null,
                      ]
                        .filter(Boolean)
                        .join(' · ')}
                    </span>
                    {onForkThread && m.nodeId && !m.streaming && (
                      <button
                        type="button"
                        className="btn-xs"
                        style={{ height: 21 }}
                        onClick={() =>
                          void onForkThread(
                            m.nodeId,
                            `${worktree} · 分叉`,
                          )
                        }
                      >
                        分叉对话
                      </button>
                    )}
                  </div>
                </div>
              </div>
            );
          })}

          {diffs.length > 0 ? (
            <>
              <div className="diff-summary-bar num">
                <span>
                  待审变更 {diffs.length} 个文件 ·{' '}
                  <span style={{ color: 'var(--ok)' }}>+{totals.add}</span>{' '}
                  <span style={{ color: 'var(--crit)' }}>-{totals.del}</span>
                </span>
                <div style={{ display: 'inline-flex', gap: 6 }}>
                  <button type="button" className="quiet-btn" onClick={toggleAllDiffs}>
                    {allDiffsCollapsed ? '全部展开' : '全部折叠'}
                  </button>
                  <button
                    type="button"
                    className="btn-xs"
                    disabled={worktreeBusy}
                    onClick={() => void handleMergeCheck()}
                  >
                    合并预检
                  </button>
                </div>
              </div>

              {diffs.map((diff) => {
                const reverted = diff.status === 'reverted';
                const collapsed = !!collapsedDiffs[diff.file_path];
                const isBusy = revertingPath === diff.file_path;
                return (
                  <div
                    className={`diff-box ${reverted ? 'is-reverted' : ''} ${collapsed ? 'is-collapsed' : ''}`}
                    key={diff.file_path}
                  >
                    <div className="diff-head">
                      <button
                        type="button"
                        className="mono"
                        style={{
                          fontSize: 12,
                          display: 'inline-flex',
                          alignItems: 'center',
                          gap: 6,
                          textAlign: 'left',
                        }}
                        aria-expanded={!collapsed}
                        onClick={() =>
                          setCollapsedDiffs((prev) => ({
                            ...prev,
                            [diff.file_path]: !prev[diff.file_path],
                          }))
                        }
                      >
                        <span
                          style={{
                            display: 'inline-flex',
                            transform: collapsed ? 'none' : 'rotate(90deg)',
                            transition: 'transform .15s var(--ease)',
                          }}
                        >
                          <ChevronIcon className="chev" size={11} />
                        </span>
                        <span>
                          {diff.file_path}{' '}
                          <span style={{ color: 'var(--ok)' }}>+{diff.additions}</span>{' '}
                          <span style={{ color: 'var(--crit)' }}>-{diff.deletions}</span>
                          {reverted && <span className="dim"> · 已还原</span>}
                        </span>
                      </button>
                      <div style={{ display: 'flex', gap: 6 }}>
                        <button
                          type="button"
                          className="quiet-btn"
                          onClick={() => void handleInspectFile(diff.file_path)}
                        >
                          查看文件
                        </button>
                        <button
                          type="button"
                          className="btn-xs"
                          disabled={reverted || isBusy}
                          onClick={() => void handleRevertFile(diff.file_path)}
                        >
                          {isBusy ? '还原中…' : reverted ? '已还原' : '还原此文件'}
                        </button>
                      </div>
                    </div>
                    {!collapsed &&
                      splitHunkLines(diff.hunk).map((line, i) => (
                        <div className={`diff-line ${line.cls}`} key={i}>
                          {line.text}
                        </div>
                      ))}
                  </div>
                );
              })}
            </>
          ) : (
            <div className="all-clear-line">
              <span>{diffLoading ? '正在读取工作区变更…' : '当前 Worktree 暂无未合入文件差异'}</span>
            </div>
          )}

          {readPreview && (
            <div className="diff-box">
              <div className="diff-head">
                <span className="mono" style={{ fontSize: 11.5 }}>
                  {readPreview.path} · 第 {readPreview.start_line}-{readPreview.end_line} 行（共{' '}
                  {readPreview.total_lines} 行）
                </span>
                <button
                  type="button"
                  className="quiet-btn"
                  onClick={() => setReadPreview(null)}
                >
                  关闭预览
                </button>
              </div>
              <pre
                className="mono"
                style={{
                  margin: 0,
                  padding: '8px 10px',
                  fontSize: 11,
                  overflowX: 'auto',
                  maxHeight: 240,
                }}
              >
                {readPreview.content}
              </pre>
            </div>
          )}

          <div>
            <button
              type="button"
              className="pty-bar"
              aria-expanded={ptyOpen}
              onClick={() => setPtyOpen((v) => !v)}
            >
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                <TerminalIcon />
                <span>
                  {seedContext?.pty.label ?? `工作区终端 · ${sessionCtx.root_path}`}
                </span>
              </span>
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                {lastPty && (
                  <span className="attribution-pill">
                    {lastPty.ptyAllocated ? '真实终端' : '管道模式'}
                  </span>
                )}
                <span
                  style={{
                    color:
                      lastPty && lastPty.exitCode !== 0 ? 'var(--crit)' : 'var(--ok)',
                  }}
                >
                  {lastPty
                    ? `exit ${lastPty.exitCode ?? '?'} · ${lastPty.durationMs}ms`
                    : seedContext?.pty.status ?? '就绪'}
                </span>
              </span>
            </button>
            {ptyOpen && (
              <div className="pty-body">
                {ptyHistory.length === 0 && seedContext?.pty.lines && (
                  <div>{seedContext.pty.lines.join('\n')}</div>
                )}
                {ptyHistory.map((entry) => (
                  <div
                    key={entry.id}
                    style={{
                      paddingBottom: 6,
                      marginBottom: 6,
                      borderBottom: '1px solid var(--line)',
                    }}
                  >
                    <div style={{ color: 'var(--fg)' }}>
                      $ {entry.command}{' '}
                      <span
                        className="num"
                        style={{
                          color: entry.exitCode === 0 ? 'var(--ok)' : 'var(--crit)',
                        }}
                      >
                        [exit {entry.exitCode ?? '?'} · {entry.durationMs}ms ·{' '}
                        {entry.ptyAllocated ? 'PTY' : 'pipes'}]
                      </span>
                    </div>
                    {entry.stdout && <div>{entry.stdout}</div>}
                    {entry.stderr && (
                      <div style={{ color: 'var(--crit)' }}>{entry.stderr}</div>
                    )}
                  </div>
                ))}
                {ptyError && <div style={{ color: 'var(--crit)' }}>{ptyError}</div>}
                <form
                  className="inline-form"
                  style={{ marginTop: 6 }}
                  onSubmit={(e) => {
                    e.preventDefault();
                    void handleRunShell(ptyInput);
                  }}
                >
                  <span style={{ color: 'var(--fg)' }}>$</span>
                  <input
                    aria-label="在隔离副本中运行命令"
                    placeholder="输入要在当前开发副本中执行的命令，按 Enter 运行…"
                    value={ptyInput}
                    disabled={ptyRunning}
                    onChange={(e) => setPtyInput(e.target.value)}
                    style={{ flex: '1 1 auto' }}
                  />
                  <button
                    type="submit"
                    className="btn-xs"
                    disabled={ptyRunning || !ptyInput.trim()}
                  >
                    {ptyRunning ? '执行中…' : '运行命令'}
                  </button>
                </form>
              </div>
            )}
          </div>
        </div>
      </div>

      <div className="detail-bottom-wrap">
        <div className="detail-bottom-inner">
          <div className="launch-mode" role="group" aria-label="代码启动模式">
            <button
              type="button"
              className="tab"
              aria-pressed={mode === 'free'}
              onClick={() => setMode('free')}
            >
              直接沟通
            </button>
            <button
              type="button"
              className="tab"
              aria-pressed={mode === 'method'}
              onClick={() => setMode('method')}
            >
              按标准流程
            </button>
          </div>
          {mode === 'method' && (
            <div className="launch-preview">
              {method && version && (
                <>
                  <div className="ops-line">
                    <DarkroomSelect
                      ariaLabel="选择流程"
                      value={method.id}
                      options={methods.filter((m) => m.scope === 'code').map((m) => ({
                        value: m.id,
                        label: `${m.title} · 第${versionForLaunch(m)}版`,
                      }))}
                      onChange={setMethodId}
                    />
                    <button
                      type="button"
                      className="btn-xs"
                      disabled={launching || !firstBinding}
                      onClick={() => void launch(method.title)}
                    >
                      按流程开始
                    </button>
                  </div>
                  <PlaybookSteps version={version} bindings={bindings.data} />
                </>
              )}
              {!method && <p>暂无可用代码流程</p>}
              {(launchError || bindings.error || catalogError) && (
                <p role="alert">{launchError || bindings.error || catalogError}</p>
              )}
            </div>
          )}
          <Composer
            placeholder={
              mode === 'method'
                ? '描述本次需求，AI 将按选定的标准流程逐步推进…'
                : activeThread?.status === 'running' && onSteerTurn
                  ? `当前正在执行，发送消息将实时插话引导 (Steer) ${worktree}…`
                  : `继续向 ${worktree} 提问，或让 AI 补充测试与修复…`
            }
            sendDisabled={mode === 'method' && (!firstBinding || launching)}
            boundRouteLabel={
              mode === 'method' ? firstBinding?.model ?? '按岗位配置分配' : undefined
            }
            queue={queue}
            model={model}
            effort={effort}
            route={route}
            modelOptions={modelOptions}
            effortOptions={effortOptions}
            routeOptions={routeOptions}
            onSend={
              mode === 'method'
                ? launch
                : activeThread?.status === 'running' && onSteerTurn
                  ? async (text) => {
                      await onSteerTurn(text);
                      return true;
                    }
                  : onSend
            }
            onAddQueue={onAddQueue}
            onRemoveQueue={onRemoveQueue}
            onChangeModel={onChangeModel}
            onChangeEffort={onChangeEffort}
            onChangeRoute={onChangeRoute}
            browserTrigger={browser.trigger}
          />
        </div>
      </div>
    </section>
  );
}
