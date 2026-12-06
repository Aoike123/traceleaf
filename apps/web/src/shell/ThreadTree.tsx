import { GitBranch, Plus, Sparkles } from 'lucide-react';
import type { StudioId, ThreadNode, ThreadRecord, WorkspaceRecord } from '../contracts/os.ts';
import { listBranchLeaves } from '../lib/thread-tree.ts';

interface ThreadTreeProps {
  workspaces: WorkspaceRecord[];
  threads: ThreadRecord[];
  nodes: ThreadNode[];
  activeThreadId: string;
  onSelectThread: (threadId: string) => void;
  onSwitchLeaf: (threadId: string, leafId: string) => void;
  onCreateThread: (studioId: StudioId, workspaceId: string) => void;
}

const STATUS_DOT: Record<ThreadRecord['status'], string> = {
  idle: 'var(--vw-text-3)',
  running: 'var(--vw-ok)',
  blocked: 'var(--vw-err)',
  done: 'var(--vw-sel)',
  error: 'var(--vw-err)',
};

export function ThreadTree({
  workspaces,
  threads,
  nodes,
  activeThreadId,
  onSelectThread,
  onSwitchLeaf,
  onCreateThread,
}: ThreadTreeProps) {
  return (
    <aside className="thread-tree-panel" aria-label="线程树">
      <div className="panel-header">
        <span className="panel-title">线程树 · pi Fork</span>
        <span className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
          {threads.length} 路
        </span>
      </div>

      <div style={{ flex: 1, overflowY: 'auto', padding: 8, display: 'flex', flexDirection: 'column', gap: 12 }}>
        {workspaces.map((ws) => {
          const wsThreads = threads.filter((t) => t.workspace_id === ws.id && !t.archived);
          return (
            <div key={ws.id} style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  padding: '2px 4px',
                }}
              >
                <div style={{ minWidth: 0 }}>
                  <div
                    style={{
                      fontSize: 11,
                      fontWeight: 600,
                      color: 'var(--vw-text-2)',
                      overflow: 'hidden',
                      textOverflow: 'ellipsis',
                      whiteSpace: 'nowrap',
                    }}
                    title={ws.root_path}
                  >
                    {ws.studio_id === 'video' ? '视频部' : '代码部'} · {ws.display_name}
                  </div>
                </div>
                <button
                  type="button"
                  className="btn btn-ghost"
                  title="在该工作区新建线程"
                  onClick={() => onCreateThread(ws.studio_id, ws.id)}
                >
                  <Plus size={12} />
                </button>
              </div>

              {wsThreads.map((thr) => {
                const isActive = thr.id === activeThreadId;
                const thrNodes = nodes.filter((n) => n.thread_id === thr.id);
                const leaves = listBranchLeaves(thrNodes);
                const isChild = Boolean(thr.parent_thread_id);

                return (
                  <div
                    key={thr.id}
                    style={{
                      marginLeft: isChild ? 12 : 0,
                      borderLeft: isChild ? '1px solid var(--vw-line)' : 'none',
                      paddingLeft: isChild ? 8 : 0,
                    }}
                  >
                    <button
                      type="button"
                      onClick={() => onSelectThread(thr.id)}
                      style={{
                        width: '100%',
                        textAlign: 'left',
                        padding: '7px 8px',
                        borderRadius: 'var(--vw-r)',
                        border: isActive
                          ? '1.5px solid var(--vw-sel)'
                          : '1px solid var(--vw-line-1)',
                        background: isActive ? 'var(--vw-sel-weak)' : 'var(--vw-card)',
                        cursor: 'pointer',
                        display: 'flex',
                        flexDirection: 'column',
                        gap: 4,
                      }}
                    >
                      <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                        <span
                          style={{
                            width: 7,
                            height: 7,
                            borderRadius: '50%',
                            background: STATUS_DOT[thr.status],
                            flexShrink: 0,
                          }}
                        />
                        <span
                          style={{
                            fontSize: 12,
                            fontWeight: 500,
                            color: 'var(--vw-text)',
                            overflow: 'hidden',
                            textOverflow: 'ellipsis',
                            whiteSpace: 'nowrap',
                          }}
                        >
                          {thr.title}
                        </span>
                      </div>

                      <div
                        className="mono"
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          justifyContent: 'space-between',
                          fontSize: 10,
                          color: 'var(--vw-text-3)',
                        }}
                      >
                        <span>
                          {thr.track.track === 'native' ? 'Track A' : `Track B:${thr.track.backend}`}
                        </span>
                        {thr.isolation_ref && (
                          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 3 }}>
                            <GitBranch size={10} />
                            {thr.isolation_ref}
                          </span>
                        )}
                      </div>
                    </button>

                    {leaves.length > 1 && isActive && (
                      <div
                        style={{
                          display: 'flex',
                          flexWrap: 'wrap',
                          gap: 4,
                          marginTop: 4,
                          paddingLeft: 4,
                        }}
                      >
                        {leaves.map((leaf, idx) => {
                          const selectedLeaf = thr.active_leaf_id === leaf.leafNode.id;
                          return (
                            <button
                              key={leaf.leafNode.id}
                              type="button"
                              className={`chip ${selectedLeaf ? 'chip-amber' : ''}`}
                              style={{ cursor: 'pointer', height: 20, fontSize: 10 }}
                              onClick={() => onSwitchLeaf(thr.id, leaf.leafNode.id)}
                            >
                              <Sparkles size={10} />
                              <span>分支 {idx + 1}</span>
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          );
        })}
      </div>
    </aside>
  );
}
