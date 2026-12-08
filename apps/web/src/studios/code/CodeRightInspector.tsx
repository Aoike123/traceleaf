/**
 * Code Studio Right Slot (`rightSlot` registered in WorkspaceViewRegistry):
 * - Tab 1 (`文件`): Changed files + project files list, clickable live file preview & inline 2-step revert
 * - Tab 2 (`分支`): Worktree branch & Git readiness check + inline 2-step merge confirmation
 */
import { useState } from 'react';
import { useOptionalShellNavigation } from '../../app/contexts/ShellNavigationContext.tsx';
import type { CodeDiffFile, CodeWorktreeStatus } from '../../contracts/os.ts';
import type { WorktreeSeedContext } from '../../lib/external-seeds.ts';
import { BranchIcon, CloseIcon, FolderIcon, RefreshIcon } from '../../shell/Icons.tsx';
import type { CodeReadResult, CodeWorktreeMergeResult } from './ports/codeStudioPort.ts';

export interface CodeRightInspectorProps {
  worktree: string;
  branchLabel: string;
  diffs: CodeDiffFile[];
  totals: { add: number; del: number };
  diffLoading: boolean;
  worktreeBusy: boolean;
  revertingPath: string | null;
  readPreview: CodeReadResult | null;
  worktreeStatus: CodeWorktreeStatus | null;
  mergeProbe: CodeWorktreeStatus | null;
  mergeResult: CodeWorktreeMergeResult | null;
  seedContext?: WorktreeSeedContext | null;
  onRefresh: () => void;
  onInspectFile: (filePath: string) => void;
  onRevertFile: (filePath: string) => void;
  onClosePreview: () => void;
  onMergeCheck: () => void;
  onMergeWorktree: () => void;
  onDismissMergeProbe: () => void;
  onDismissMergeResult: () => void;
}

export function CodeRightInspector({
  worktree,
  branchLabel,
  diffs,
  totals,
  diffLoading,
  worktreeBusy,
  revertingPath,
  readPreview,
  worktreeStatus,
  mergeProbe,
  mergeResult,
  seedContext,
  onRefresh,
  onInspectFile,
  onRevertFile,
  onClosePreview,
  onMergeCheck,
  onMergeWorktree,
  onDismissMergeProbe,
  onDismissMergeResult,
}: CodeRightInspectorProps) {
  const isEn = useOptionalShellNavigation()?.lang === 'en';
  const [tab, setTab] = useState<'files' | 'git'>('files');
  const [confirmRevert, setConfirmRevert] = useState<string | null>(null);
  const [confirmMerge, setConfirmMerge] = useState(false);

  const projectFiles =
    diffs.length > 0
      ? diffs.map((d) => ({
          path: d.file_path,
          add: d.additions,
          del: d.deletions,
          status: d.status,
        }))
      : seedContext?.fileFocus
        ? [
            {
              path: seedContext.fileFocus,
              add: 0,
              del: 0,
              status: 'modified' as const,
            },
          ]
        : [];

  return (
    <div className="right-slot-panel">
      <header className="bar">
        <nav className="tabs" role="tablist" aria-label={isEn ? 'Code Workspace Inspector' : '代码工作区检视'}>
          <button
            type="button"
            role="tab"
            className="tab"
            aria-selected={tab === 'files'}
            onClick={() => setTab('files')}
          >
            {isEn ? `Files (${projectFiles.length})` : `文件 (${projectFiles.length})`}
          </button>
          <button
            type="button"
            role="tab"
            className="tab"
            aria-selected={tab === 'git'}
            onClick={() => setTab('git')}
          >
            {isEn ? 'Branch & Merge' : '分支与合入'}
          </button>
        </nav>
        <div className="bar-actions">
          <button
            type="button"
            className="icon-btn"
            disabled={diffLoading}
            onClick={onRefresh}
            title={isEn ? 'Refresh diffs' : '刷新改动'}
            aria-label={isEn ? 'Refresh diffs' : '刷新改动'}
          >
            <RefreshIcon />
          </button>
        </div>
      </header>

      <div className="pane">
        {tab === 'files' && (
          <div className="code-right-files">
            <div className="code-right-summary">
              <span className="dim">{isEn ? 'Diff Summary' : '变更统计'}</span>
              <span className="num">
                <span className="add">+{totals.add}</span>{' '}
                <span className="del">-{totals.del}</span>
              </span>
            </div>

            {projectFiles.length === 0 ? (
              <div className="dim" style={{ fontSize: 12, padding: '8px 0' }}>
                {isEn
                  ? 'No uncommitted file changes in this worktree'
                  : '当前隔离副本暂无未提交的文件改动'}
              </div>
            ) : (
              <div className="code-file-list">
                {projectFiles.map((f) => {
                  const active = readPreview?.path === f.path;
                  return (
                    <div
                      key={f.path}
                      className={`code-file-row ${active ? 'is-active' : ''}`}
                    >
                      <button
                        type="button"
                        className="code-file-btn"
                        onClick={() => onInspectFile(f.path)}
                      >
                        <FolderIcon size={12} />
                        <span className="mono ellipsis">{f.path}</span>
                        <span className="num code-file-stat">
                          <span className="add">+{f.add}</span>{' '}
                          <span className="del">-{f.del}</span>
                        </span>
                      </button>
                      {f.status !== 'reverted' && (
                        confirmRevert === f.path ? (
                          <div className="inline-confirm">
                            <button
                              type="button"
                              className="btn-danger is-compact"
                              disabled={revertingPath === f.path}
                              onClick={() => {
                                onRevertFile(f.path);
                                setConfirmRevert(null);
                              }}
                            >
                              {isEn ? 'Confirm Revert' : '确认还原'}
                            </button>
                            <button
                              type="button"
                              className="btn-ghost is-compact"
                              onClick={() => setConfirmRevert(null)}
                            >
                              {isEn ? 'Cancel' : '取消'}
                            </button>
                          </div>
                        ) : (
                          <button
                            type="button"
                            className="btn-ghost is-compact"
                            onClick={() => setConfirmRevert(f.path)}
                          >
                            {isEn ? 'Revert' : '还原'}
                          </button>
                        )
                      )}
                    </div>
                  );
                })}
              </div>
            )}

            {readPreview && (
              <div className="code-file-preview">
                <div className="code-preview-head">
                  <strong className="mono ellipsis">{readPreview.path}</strong>
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={onClosePreview}
                    title={isEn ? 'Close file preview' : '关闭文件预览'}
                    aria-label={isEn ? 'Close file preview' : '关闭文件预览'}
                  >
                    <CloseIcon />
                  </button>
                </div>
                <pre className="code-preview-body mono">
                  {readPreview.content}
                </pre>
              </div>
            )}
          </div>
        )}

        {tab === 'git' && (
          <div className="code-right-git">
            <div className="code-git-card">
              <div className="code-git-row">
                <span className="dim">{isEn ? 'Active Branch' : '当前分支'}</span>
                <span className="mono" style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                  <BranchIcon size={12} />
                  {branchLabel}
                </span>
              </div>
              <div className="code-git-row">
                <span className="dim">{isEn ? 'Worktree' : '隔离副本'}</span>
                <span>
                  {worktreeStatus?.prepared
                    ? isEn
                      ? 'Prepared'
                      : '已挂载隔离副本'
                    : isEn
                      ? `Workspace ${worktree}`
                      : `工作区 ${worktree}`}
                </span>
              </div>
              {worktreeStatus && (
                <div className="code-git-row">
                  <span className="dim">{isEn ? 'Dirty Files' : '未提交变更'}</span>
                  <span className="num">
                    {isEn ? `${worktreeStatus.dirty_files} files` : `${worktreeStatus.dirty_files} 个文件`}
                  </span>
                </div>
              )}
            </div>

            <div className="action-row" style={{ marginTop: 10 }}>
              <button
                type="button"
                className="btn-ink"
                disabled={worktreeBusy}
                onClick={onMergeCheck}
              >
                {isEn ? 'Check Merge Readiness' : '检查可合并性'}
              </button>
            </div>

            {mergeProbe && (
              <div className="code-git-probe">
                <div className="code-git-probe-msg">
                  <span
                    className={`sdot ${mergeProbe.merge_ready ? 'is-ok' : 'is-crit'}`}
                    aria-hidden="true"
                  />
                  <span>
                    {mergeProbe.merge_summary}
                    {mergeProbe.conflicts && mergeProbe.conflicts.length > 0
                      ? `：${mergeProbe.conflicts.join('、')}`
                      : ''}
                  </span>
                </div>
                <div className="action-row" style={{ marginTop: 8 }}>
                  {mergeProbe.merge_ready && (
                    confirmMerge ? (
                      <div className="inline-confirm">
                        <button
                          type="button"
                          className="btn-danger is-compact"
                          disabled={worktreeBusy}
                          onClick={() => {
                            setConfirmMerge(false);
                            onMergeWorktree();
                          }}
                        >
                          {isEn ? 'Confirm Merge' : '确认合入主分支'}
                        </button>
                        <button
                          type="button"
                          className="btn-ghost is-compact"
                          onClick={() => setConfirmMerge(false)}
                        >
                          {isEn ? 'Cancel' : '取消'}
                        </button>
                      </div>
                    ) : (
                      <button
                        type="button"
                        className="btn-ink is-compact"
                        disabled={worktreeBusy}
                        onClick={() => setConfirmMerge(true)}
                      >
                        {isEn ? 'Merge to Main…' : '合入主分支…'}
                      </button>
                    )
                  )}
                  <button
                    type="button"
                    className="btn-ghost is-compact"
                    onClick={onDismissMergeProbe}
                  >
                    {isEn ? 'Dismiss' : '收起'}
                  </button>
                </div>
              </div>
            )}

            {mergeResult && (
              <div className="code-git-probe">
                <div className="code-git-probe-msg">
                  <span className="sdot is-ok" aria-hidden="true" />
                  <span>{mergeResult.summary}</span>
                </div>
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  onClick={onDismissMergeResult}
                >
                  {isEn ? 'Close' : '关闭'}
                </button>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
