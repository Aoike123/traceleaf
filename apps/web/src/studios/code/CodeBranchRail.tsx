import { useState } from 'react';
import { useOptionalWorkbench } from '../../app/WorkbenchContext.tsx';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../app/contexts/ShellNavigationContext.tsx';
import { ChevronIcon, PlusIcon } from '../../shell/Icons.tsx';

export function CodeBranchRail() {
  const curWb = useOptionalWorkbench();
  const nav = useOptionalShellNavigation();
  const hasShellNav = Boolean(nav);
  const isEn = nav?.lang === 'en';
  const [creatingWt, setCreatingWt] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [draftWtName, setDraftWtName] = useState('');
  useEscapeLayer(3, creatingWt, () => { setCreatingWt(false); return true; }, 'inline-rename');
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
            disabled={busy}
            onKeyDown={async (e) => {
              if (e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === 'Enter') {
                e.preventDefault();
                const trimmed = draftWtName.trim();
                if (!trimmed || busy) return;
                setError('');
                setBusy(true);
                try {
                  await curWb.createWorktree(trimmed, curWb.activeWorkspaceId ?? undefined);
                  setDraftWtName('');
                  setCreatingWt(false);
                } catch (cause) {
                  setError(cause instanceof Error ? cause.message : String(cause));
                } finally {
                  setBusy(false);
                }
              } else if (!hasShellNav && e.key === 'Escape') {
                setCreatingWt(false);
              }
            }}
          />
          {error && <p role="alert">{error}</p>}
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
              onClick={() => curWb.handleToggleProject(group.id)}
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
                      curWb.handleSelectWorktree(w.id, 'code', group.workspaceId ?? null)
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
          onClick={() => curWb.selectThread(th.id, 'code')}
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
}
