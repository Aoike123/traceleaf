/**
 * Live concurrent sessions pane with O(1) Set filtering, pi thread/branch
 * tree indicators, and live Tauri thread projection.
 */
import { useMemo, useState } from 'react';
import type { LiveSessionViewData, SpaceId, ThreadRecord } from '../../contracts/os.ts';
import type { ThreadSummary } from '../../lib/bridge.ts';
import { humanizeRoleId, humanizeThreadStatus } from '../../lib/humanize.ts';
import type { LiveScopeId, LiveSourceId } from '../../lib/telemetry-models.ts';

export interface LivePaneProps {
  sessions: LiveSessionViewData[];
  threads?: ThreadRecord[];
  branchLeavesByThread?: Record<string, string[]>;
  isTauriMode?: boolean;
  tauriThreads?: ThreadSummary[] | null;
  activeThreadId?: string | null;
  onOpenSpace: (space: SpaceId) => void;
  onSelectThread?: (threadId: string, space: SpaceId) => void;
  onForkThread?: (threadId: string, fromNodeId: string, title?: string) => void;
  onSwitchBranch?: (threadId: string, leafNodeId: string) => void;
  onCancelTurn?: (threadId: string) => void;
}

interface ProjectedSession extends LiveSessionViewData {
  parentThreadId?: string | null;
  activeLeafId?: string | null;
  branchLeaves?: string[];
  isThread?: boolean;
}

export function LivePane({
  sessions,
  threads,
  branchLeavesByThread,
  isTauriMode,
  tauriThreads,
  activeThreadId,
  onOpenSpace,
  onSelectThread,
  onForkThread,
  onSwitchBranch,
  onCancelTurn,
}: LivePaneProps) {
  const [scope, setScope] = useState<LiveScopeId>('all');
  const [source, setSource] = useState<LiveSourceId>('all');
  const [search, setSearch] = useState('');
  const [stoppedIds, setStoppedIds] = useState<string[]>([]);
  const [confirmStopId, setConfirmStopId] = useState<string | null>(null);

  const effectiveSessions = useMemo<ProjectedSession[]>(() => {
    const threadSource =
      isTauriMode && tauriThreads && tauriThreads.length > 0
        ? tauriThreads
        : threads && threads.length > 0
          ? threads
          : null;

    if (threadSource) {
      const byId = new Map(threadSource.map((t) => [t.id, t]));
      return threadSource
        .filter((t) => !t.archived)
        .map((t) => {
          const trackSource: LiveSessionViewData['source'] =
            t.track.track === 'external_cli'
              ? t.track.backend === 'dsh'
                ? 'dsh'
                : 'codex'
              : 'team';
          const elapsedSec = Math.max(0, Math.floor((Date.now() - t.updated_at_ms) / 1000));
          const mins = String(Math.floor(elapsedSec / 60)).padStart(2, '0');
          const secs = String(elapsedSec % 60).padStart(2, '0');
          const parentTitle = t.parent_thread_id ? byId.get(t.parent_thread_id)?.title : null;
          const trackModelOrPool =
            t.track.track === 'adaptive'
              ? (t.track.model ?? t.track.pool_chain[0] ?? '自适应')
              : t.track.track === 'native'
                ? (t.track.model ?? t.track.pool_id)
                : t.track.model;
          return {
            id: t.id,
            title: t.title,
            subtitle: `${humanizeRoleId(t.role_id)} · ${trackModelOrPool} · ${humanizeThreadStatus(t.status)}${parentTitle ? ` · 分叉自 ${parentTitle}` : ''}`,
            space: t.studio_id === 'code' ? 'code' : 'video',
            source: trackSource,
            elapsed: `${mins}:${secs}`,
            status: t.status === 'running' ? 'running' : 'review',
            parentThreadId: t.parent_thread_id,
            activeLeafId: t.active_leaf_id,
            branchLeaves: branchLeavesByThread?.[t.id] ?? [],
            isThread: true,
          };
        });
    }
    return sessions;
  }, [branchLeavesByThread, isTauriMode, sessions, tauriThreads, threads]);

  const stoppedSet = useMemo(() => new Set(stoppedIds), [stoppedIds]);
  const visible = useMemo(() => {
    const query = search.trim().toLowerCase();
    return effectiveSessions.filter((s) => {
      if (stoppedSet.has(s.id)) return false;
      if (source !== 'all' && s.source !== source) return false;
      if (scope === 'session' && s.space !== 'code') return false;
      if (scope === 'project' && s.space !== 'video') return false;
      if (query) {
        return (
          s.title.toLowerCase().includes(query) || s.subtitle.toLowerCase().includes(query)
        );
      }
      return true;
    });
  }, [effectiveSessions, stoppedSet, source, scope, search]);

  const runningCount = visible.filter((session) => session.status === 'running').length;

  return (
    <>
      <div className="seg is-3col live-seg" role="tablist" aria-label="实时范围" style={{ marginBottom: 8 }}>
        {(
          [
            ['session', '本会话'],
            ['project', '本项目'],
            ['all', '全部'],
          ] as const
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            role="tab"
            className="seg-btn"
            aria-selected={scope === id}
            onClick={() => setScope(id)}
          >
            {label}
          </button>
        ))}
      </div>
      <div className="live-counts lbl num" role="status" aria-live="polite">
        <span>
          <i className="sdot is-ok" aria-hidden="true" /> 运行中 {runningCount}
        </span>
        <span>
          <i className="sdot is-warn" aria-hidden="true" /> 待复核{' '}
          {Math.max(0, visible.length - runningCount)}
        </span>
        <span>共 {visible.length} 个会话</span>
      </div>
      <div className="filter-row">
        <div className="period-bar" role="group" aria-label="来源筛选">
          {(
            [
              ['all', '全部'],
              ['codex', '代码'],
              ['dsh', '调研'],
              ['team', '团队'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              className="pill"
              aria-pressed={source === id}
              onClick={() => setSource(id)}
            >
              {label}
            </button>
          ))}
        </div>
        <button
          type="button"
          className="btn-xs"
          style={{ minHeight: 24 }}
          onClick={() => {
            setStoppedIds([]);
            setConfirmStopId(null);
          }}
        >
          恢复全部
        </button>
      </div>
      <input
        className="search-input"
        type="search"
        value={search}
        placeholder="搜索会话 / 分支 / 模型 / 工作区…"
        onChange={(e) => setSearch(e.target.value)}
      />
      <ul className="session-list">
        {visible.length === 0 && (
          <li className="session-item">
            <div className="session-row" style={{ cursor: 'default' }}>
              <span className="dim">没有匹配的实时会话</span>
            </div>
          </li>
        )}
        {visible.map((s) => {
          const isActive = activeThreadId === s.id;
          return (
            <li className="session-item" key={s.id}>
              <div className="session-row">
                <button
                  type="button"
                  className="session-content"
                  style={{ textAlign: 'left' }}
                  onClick={() => {
                    if (s.isThread && onSelectThread) onSelectThread(s.id, s.space);
                    else onOpenSpace(s.space);
                  }}
                >
                  <div className="session-main">
                    {s.status === 'running' ? (
                      <span className="ring-pulse" aria-hidden="true" />
                    ) : (
                      <span
                        className={`sdot ${isActive ? 'is-ok' : 'is-warn'}`}
                        aria-hidden="true"
                      />
                    )}
                    <span className="row-title ellipsis">{s.title}</span>
                    {s.parentThreadId && (
                      <span className="attribution-pill" style={{ flex: 'none' }}>
                        分叉分支
                      </span>
                    )}
                    {isActive && (
                      <span className="attribution-pill" style={{ flex: 'none', color: 'var(--ok)' }}>
                        当前
                      </span>
                    )}
                  </div>
                  <div className="session-sub ellipsis num">{s.subtitle}</div>
                </button>
                {confirmStopId === s.id ? (
                  <span className="stop-confirm">
                    {s.isThread && s.status === 'running' ? '确认中止运行？' : '仅暂停预览？'}
                    <button
                      type="button"
                      className="btn-xs"
                      style={{ minHeight: 24, padding: '0 8px' }}
                      onClick={() => {
                        if (s.isThread && s.status === 'running') {
                          onCancelTurn?.(s.id);
                        } else {
                          setStoppedIds((prev) => [...prev, s.id]);
                        }
                        setConfirmStopId(null);
                      }}
                    >
                      {s.isThread && s.status === 'running' ? '中止' : '隐藏'}
                    </button>
                    <button
                      type="button"
                      className="quiet-btn"
                      onClick={() => setConfirmStopId(null)}
                    >
                      取消
                    </button>
                  </span>
                ) : (
                  <span className="session-actions num">
                    <span>{s.elapsed}</span>
                    {s.isThread && s.activeLeafId && onForkThread && (
                      <button
                        type="button"
                        className="quiet-btn"
                        onClick={() => onForkThread(s.id, s.activeLeafId!)}
                        title="从当前节点分叉新分支"
                      >
                        分叉
                      </button>
                    )}
                    <button
                      type="button"
                      className="quiet-btn"
                      onClick={() => setConfirmStopId(s.id)}
                      title={s.isThread && s.status === 'running' ? '中止当前运行' : '从实况列表隐藏预览'}
                    >
                      {s.isThread && s.status === 'running' ? '停止' : '隐藏'}
                    </button>
                  </span>
                )}
              </div>
              {s.isThread && s.branchLeaves && s.branchLeaves.length > 1 && onSwitchBranch && (
                <div
                  className="period-bar"
                  style={{ padding: '0 8px 6px 24px', flexWrap: 'wrap' }}
                  role="group"
                  aria-label="切换分支"
                >
                  <span className="dim" style={{ fontSize: 10.5 }}>
                    分支:
                  </span>
                  {s.branchLeaves.map((leafId, idx) => (
                    <button
                      key={leafId}
                      type="button"
                      className="pill"
                      aria-pressed={s.activeLeafId === leafId}
                      onClick={() => onSwitchBranch(s.id, leafId)}
                      title={`切换至分支 #${idx + 1}`}
                    >
                      #{idx + 1}
                    </button>
                  ))}
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </>
  );
}
