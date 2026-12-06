import { Code2, GitBranch, RotateCcw, Terminal } from 'lucide-react';
import { useState } from 'react';
import type { CodeDiffFile, WorkspaceRecord } from '../../contracts/os.ts';

interface CodeStudioStageProps {
  workspace: WorkspaceRecord | undefined;
  diffs: CodeDiffFile[];
  onRevertFile: (worktreeId: string, filePath: string) => void;
  onFocusFile: (filePath: string) => void;
}

export function CodeStudioStage({
  workspace,
  diffs,
  onRevertFile,
  onFocusFile,
}: CodeStudioStageProps) {
  const worktrees = Array.from(new Set(diffs.map((d) => d.worktree_id)));
  const [selectedWt, setSelectedWt] = useState<string>(worktrees[0] ?? 'wt-os-pool-sem');

  const wtDiffs = diffs.filter((d) => d.worktree_id === selectedWt);
  const activeBranch = wtDiffs[0]?.branch ?? 'feat/worktree';

  return (
    <div className="stage-scroll">
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 12,
          flexWrap: 'wrap',
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          <Code2 size={16} strokeWidth={1.6} style={{ color: 'var(--vw-sel-2)' }} />
          <div>
            <div style={{ fontSize: 15, fontWeight: 600 }}>
              Code Studio · {workspace?.display_name ?? 'Meridian'}
            </div>
            <div className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
              {workspace?.root_path ?? '—'} · 自动 Git Worktree 并发隔离（项目目录零隐藏状态）
            </div>
          </div>
        </div>

        <span className="chip mono">
          <GitBranch size={11} />
          <span>{activeBranch}</span>
        </span>
      </div>

      {/* Worktree Selector */}
      <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
        {worktrees.map((wt) => (
          <button
            key={wt}
            type="button"
            className={`btn ${selectedWt === wt ? 'btn-primary' : 'btn-secondary'}`}
            onClick={() => setSelectedWt(wt)}
          >
            <GitBranch size={12} />
            <span className="mono">{wt}</span>
          </button>
        ))}
      </div>

      {/* Inline Diff Reviewer */}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        {wtDiffs.map((file) => (
          <div key={`${file.worktree_id}:${file.file_path}`} className="card-specimen">
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
                marginBottom: 8,
              }}
            >
              <button
                type="button"
                className="btn btn-ghost mono"
                style={{ padding: '0 4px', color: 'var(--vw-text)' }}
                onClick={() => onFocusFile(file.file_path)}
              >
                {file.file_path}
              </button>

              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <span className="mono" style={{ fontSize: 11, color: 'var(--vw-ok-soft)' }}>
                  +{file.additions}
                </span>
                <span className="mono" style={{ fontSize: 11, color: 'var(--vw-err-text)' }}>
                  -{file.deletions}
                </span>
                <span
                  className={`chip ${file.status === 'reverted' ? 'chip-amber' : ''}`}
                  style={{ height: 20, fontSize: 10 }}
                >
                  {file.status}
                </span>
                <button
                  type="button"
                  className="btn btn-secondary"
                  style={{ height: 24 }}
                  disabled={file.status === 'reverted'}
                  onClick={() => onRevertFile(file.worktree_id, file.file_path)}
                >
                  <RotateCcw size={11} />
                  <span>{file.status === 'reverted' ? '已还原' : '还原此文件'}</span>
                </button>
              </div>
            </div>

            <pre
              className="mono"
              style={{
                margin: 0,
                padding: 10,
                borderRadius: 'var(--vw-r)',
                background: 'var(--vw-monitor)',
                color: '#ECEEEB',
                fontSize: 11,
                lineHeight: 1.55,
                overflowX: 'auto',
                border: '1px solid var(--vw-line)',
              }}
            >
              {file.hunk}
            </pre>
          </div>
        ))}
      </div>

      {/* Embedded PTY Terminal Viewport */}
      <div className="card-specimen">
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 8 }}>
          <span className="panel-title" style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <Terminal size={13} />
            <span>嵌入式 PTY 终端（`portable-pty` 将在 Tauri Rust 内核挂载实时会话）</span>
          </span>
          <span className="chip mono">{selectedWt}</span>
        </div>
        <pre
          className="mono"
          style={{
            margin: 0,
            padding: 10,
            borderRadius: 'var(--vw-r)',
            background: 'var(--vw-monitor)',
            color: '#9EA6B2',
            fontSize: 11,
            lineHeight: 1.55,
            border: '1px solid var(--vw-line)',
          }}
        >
          {`$ cargo test -p os-pool -- --nocapture\n[preview] awaiting MSVC Build Tools + Tauri desktop attachment for live PTY stream`}
        </pre>
      </div>
    </div>
  );
}
