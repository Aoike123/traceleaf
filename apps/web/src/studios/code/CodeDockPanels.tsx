import { useEffect, useState } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../app/contexts/ShellNavigationContext.tsx';
import type {
  CodeDiffFile,
  MethodVersion,
  PlaybookRun,
  UnifiedMethod,
} from '../../contracts/os.ts';
import type { WorktreeSeedContext } from '../../lib/external-seeds.ts';
import { ChevronIcon, TerminalIcon } from '../../shell/Icons.tsx';
import { PlaybookSteps } from '../../shell/PlaybookSteps.tsx';
import type { CodeReadResult } from './ports/codeStudioPort.ts';
import { splitHunkLines, type PtyHistoryEntry } from './useCodeWorktreeState.ts';

export interface CodeDockPanelsProps {
  run?: PlaybookRun;
  bound?: UnifiedMethod;
  boundVersion?: MethodVersion;
  diffs: CodeDiffFile[];
  totals: { add: number; del: number };
  diffLoading: boolean;
  worktreeBusy: boolean;
  revertingPath: string | null;
  collapsedDiffs: Record<string, boolean>;
  allDiffsCollapsed: boolean;
  readPreview: CodeReadResult | null;
  ptyOpen: boolean;
  ptyInput: string;
  ptyRunning: boolean;
  ptyHistory: PtyHistoryEntry[];
  ptyError: string;
  seedContext?: WorktreeSeedContext | null;
  onToggleDiff: (filePath: string) => void;
  onToggleAllDiffs: () => void;
  onMergeCheck: () => void;
  onInspectFile: (filePath: string) => void;
  onRevertFile: (filePath: string) => void;
  onCloseReadPreview: () => void;
  onTogglePty: () => void;
  onChangePtyInput: (val: string) => void;
  onRunShell: (command: string) => void;
}

export function CodeDockPanels({
  run,
  bound,
  boundVersion,
  diffs,
  totals,
  diffLoading,
  worktreeBusy,
  revertingPath,
  collapsedDiffs,
  allDiffsCollapsed,
  readPreview,
  ptyOpen,
  ptyInput,
  ptyRunning,
  ptyHistory,
  ptyError,
  seedContext,
  onToggleDiff,
  onToggleAllDiffs,
  onMergeCheck,
  onInspectFile,
  onRevertFile,
  onCloseReadPreview,
  onTogglePty,
  onChangePtyInput,
  onRunShell,
}: CodeDockPanelsProps) {
  const shellNav = useOptionalShellNavigation();
  const isEn = shellNav?.lang === 'en';
  const [confirmRevertPath, setConfirmRevertPath] = useState<string | null>(null);
  const [diffMenu, setDiffMenu] = useState<{ x: number; y: number; diff: CodeDiffFile } | null>(null);
  const hasShellNav = Boolean(shellNav);
  const lastPty = ptyHistory.at(-1);

  useEscapeLayer(2, Boolean(diffMenu), () => {
    setDiffMenu(null);
    return true;
  });

  useEffect(() => {
    if (!diffMenu) return;
    const close = () => setDiffMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (!hasShellNav && e.key === 'Escape') setDiffMenu(null);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [diffMenu, hasShellNav]);

  return (
    <>
      {run && bound && boundVersion && (
        <section
          className="code-dock is-subagent ops-section"
          aria-label={isEn ? 'Sub-workflow and execution progress' : '子流程与执行进度'}
        >
          <h3 className="section-title">
            {bound.title} · v{run.version} <small>{isEn ? 'Running' : '进行中'}</small>
          </h3>
          <p>{run.instruction}</p>
          <PlaybookSteps version={boundVersion} activeStep={run.step_id} />
        </section>
      )}

      {diffs.length > 0 ? (
        <div className="code-dock is-diff" style={{ borderBottom: 0, background: 'transparent' }}>
          <div className="diff-summary-bar num">
            <span>
              {isEn ? `Pending diffs (${diffs.length} files)` : `待审变更 ${diffs.length} 个文件`} ·{' '}
              <span style={{ color: 'var(--ok)' }}>+{totals.add}</span>{' '}
              <span style={{ color: 'var(--crit-soft)' }}>-{totals.del}</span>
            </span>
            <div style={{ display: 'inline-flex', gap: 6 }}>
              <button type="button" className="quiet-btn" onClick={onToggleAllDiffs}>
                {isEn ? (allDiffsCollapsed ? 'Expand All' : 'Collapse All') : allDiffsCollapsed ? '全部展开' : '全部折叠'}
              </button>
              <button
                type="button"
                className="btn-inst is-compact"
                disabled={worktreeBusy}
                onClick={onMergeCheck}
              >
                {isEn ? 'Check Merge' : '合并预检'}
              </button>
            </div>
          </div>

          {diffs.map((diff) => {
            const reverted = diff.status === 'reverted';
            const collapsed = !!collapsedDiffs[diff.file_path];
            const isBusy = revertingPath === diff.file_path;
            const confirmingRevert = confirmRevertPath === diff.file_path;
            return (
              <div
                className={`diff-box ${reverted ? 'is-reverted' : ''} ${collapsed ? 'is-collapsed' : ''}`}
                key={diff.file_path}
                onContextMenu={(e) => {
                  e.preventDefault();
                  e.stopPropagation();
                  setDiffMenu({ x: e.clientX, y: e.clientY, diff });
                }}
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
                    onClick={() => onToggleDiff(diff.file_path)}
                  >
                    <ChevronIcon className="chev" size={11} />
                    <span>
                      {diff.file_path}{' '}
                      <span style={{ color: 'var(--ok)' }}>+{diff.additions}</span>{' '}
                      <span style={{ color: 'var(--crit-soft)' }}>-{diff.deletions}</span>
                      {reverted && <span className="dim"> · {isEn ? 'Reverted' : '已还原'}</span>}
                    </span>
                  </button>
                  <div className="action-row">
                    <button
                      type="button"
                      className="quiet-btn"
                      onClick={() => onInspectFile(diff.file_path)}
                    >
                      {isEn ? 'Read File' : '查看文件'}
                    </button>
                    {confirmingRevert ? (
                      <>
                        <button
                          type="button"
                          className="btn-danger is-compact"
                          disabled={reverted || isBusy}
                          onClick={() => {
                            setConfirmRevertPath(null);
                            onRevertFile(diff.file_path);
                          }}
                        >
                          {isBusy ? (isEn ? 'Reverting…' : '还原中…') : isEn ? 'Confirm Revert' : '确认还原'}
                        </button>
                        <button
                          type="button"
                          className="quiet-btn"
                          onClick={() => setConfirmRevertPath(null)}
                        >
                          {isEn ? 'Cancel' : '取消'}
                        </button>
                      </>
                    ) : (
                      <button
                        type="button"
                        className="btn-ghost is-compact"
                        disabled={reverted || isBusy}
                        onClick={() => setConfirmRevertPath(diff.file_path)}
                      >
                        {reverted ? (isEn ? 'Reverted' : '已还原') : isEn ? 'Revert File' : '还原此文件'}
                      </button>
                    )}
                  </div>
                </div>
                {!collapsed && (
                  <div
                    className="diff-lines-scroll"
                    tabIndex={0}
                    role="region"
                    aria-label={isEn ? `${diff.file_path} diff` : `${diff.file_path} 差异`}
                  >
                    {splitHunkLines(diff.hunk).map((line, i) => (
                      <div className={`diff-line ${line.cls}`} key={i}>
                        {line.text}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      ) : (
        <div className="all-clear-line">
          <span>
            {diffLoading
              ? isEn
                ? 'Loading worktree diffs…'
                : '正在读取开发副本变更…'
              : isEn
                ? 'No unmerged file differences in this worktree'
                : '当前隔离副本暂无未合入文件差异'}
          </span>
        </div>
      )}

      {readPreview && (
        <div className="read-preview-sheet">
          <div className="diff-head" style={{ borderRadius: 'var(--r-seg)', marginBottom: 6 }}>
            <span className="mono" style={{ fontSize: 11.5 }}>
              {isEn
                ? `${readPreview.path} · Lines ${readPreview.start_line}-${readPreview.end_line} (${readPreview.total_lines} total)`
                : `${readPreview.path} · 第 ${readPreview.start_line}-${readPreview.end_line} 行（共 ${readPreview.total_lines} 行）`}
            </span>
            <button type="button" className="quiet-btn" onClick={onCloseReadPreview}>
              {isEn ? 'Close Preview' : '关闭预览'}
            </button>
          </div>
          <pre tabIndex={0} style={{ margin: 0, overflowX: 'auto' }}>{readPreview.content}</pre>
        </div>
      )}

      <div>
        <button
          type="button"
          className="pty-bar"
          aria-expanded={ptyOpen}
          onClick={onTogglePty}
        >
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <TerminalIcon />
            <span>{seedContext?.pty.label ?? (isEn ? 'Workspace Terminal' : '工作区终端')}</span>
          </span>
          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            {lastPty && (
              <span className="attribution-pill">
                {lastPty.ptyAllocated ? (isEn ? 'PTY' : '交互终端') : isEn ? 'Stdio' : '标准输出'}
              </span>
            )}
            <span
              style={{
                color: lastPty && lastPty.exitCode !== 0 ? 'var(--crit-soft)' : 'var(--ok)',
              }}
            >
              {lastPty
                ? `exit ${lastPty.exitCode ?? '?'} · ${lastPty.durationMs}ms`
                : seedContext?.pty.status ?? (isEn ? 'Ready' : '就绪')}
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
                    style={{ color: entry.exitCode === 0 ? 'var(--ok)' : 'var(--crit-soft)' }}
                  >
                    [exit {entry.exitCode ?? '?'} · {entry.durationMs}ms ·{' '}
                    {entry.ptyAllocated ? (isEn ? 'PTY' : '交互终端') : isEn ? 'Stdio' : '标准输出'}]
                  </span>
                </div>
                {entry.stdout && <div>{entry.stdout}</div>}
                {entry.stderr && <div style={{ color: 'var(--crit-soft)' }}>{entry.stderr}</div>}
              </div>
            ))}
            {ptyError && (
              <div className="error-banner" role="alert" style={{ marginBottom: 6 }}>
                <span>{ptyError}</span>
                {lastPty && (
                  <button type="button" className="btn-inst is-compact" onClick={() => onRunShell(lastPty.command)}>
                    {isEn ? 'Retry Last Command' : '重试上一命令'}
                  </button>
                )}
              </div>
            )}
            <form
              className="inline-form"
              style={{ marginTop: 6 }}
              onSubmit={(e) => {
                e.preventDefault();
                onRunShell(ptyInput);
              }}
            >
              <span style={{ color: 'var(--fg)' }}>$</span>
              <input
                className="dk-input"
                aria-label={isEn ? 'Run command in worktree' : '在隔离副本中运行命令'}
                placeholder={
                  isEn
                    ? 'Run command in current worktree, press Enter…'
                    : '输入要在当前开发副本中执行的命令，按 Enter 运行…'
                }
                value={ptyInput}
                disabled={ptyRunning}
                onChange={(e) => onChangePtyInput(e.target.value)}
                style={{ flex: '1 1 auto' }}
              />
              <button
                type="submit"
                className="btn-ink is-compact"
                disabled={ptyRunning || !ptyInput.trim()}
              >
                {ptyRunning ? (isEn ? 'Running…' : '执行中…') : isEn ? 'Run' : '运行命令'}
              </button>
            </form>
          </div>
        )}
      </div>
      {diffMenu && (
        <div
          className="vw-context-menu"
          role="menu"
          style={{
            left: Math.min(diffMenu.x, window.innerWidth - 180),
            top: Math.min(diffMenu.y, window.innerHeight - 130),
          }}
          onClick={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            role="menuitem"
            className="vw-context-menu-item"
            onClick={() => {
              const fp = diffMenu.diff.file_path;
              setDiffMenu(null);
              onInspectFile(fp);
            }}
          >
            {isEn ? 'Inspect Full File' : '查看完整文件'}
          </button>
          <button
            type="button"
            role="menuitem"
            className="vw-context-menu-item"
            onClick={() => {
              void navigator.clipboard?.writeText(diffMenu.diff.file_path);
              setDiffMenu(null);
            }}
          >
            {isEn ? 'Copy Relative Path' : '复制相对路径'}
          </button>
          {diffMenu.diff.status !== 'reverted' && (
            <button
              type="button"
              role="menuitem"
              className="vw-context-menu-item is-danger"
              onClick={() => {
                const fp = diffMenu.diff.file_path;
                setDiffMenu(null);
                setConfirmRevertPath(fp);
              }}
            >
              {isEn ? 'Revert File' : '还原此文件'}
            </button>
          )}
        </div>
      )}
    </>
  );
}
