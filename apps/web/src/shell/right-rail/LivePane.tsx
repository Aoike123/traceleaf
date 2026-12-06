/**
 * Live concurrent sessions pane with O(1) Set filtering for stopped sessions.
 */
import { useMemo } from 'react';
import type {
  LiveScopeId,
  LiveSessionFixture,
  LiveSourceId,
  SpaceId,
} from '../../lib/workspace-fixtures.ts';

export interface LivePaneProps {
  sessions: LiveSessionFixture[];
  scope: LiveScopeId;
  source: LiveSourceId;
  search: string;
  stoppedIds: string[];
  confirmStopId: string | null;
  onChangeScope: (s: LiveScopeId) => void;
  onChangeSource: (s: LiveSourceId) => void;
  onChangeSearch: (v: string) => void;
  onAskStop: (id: string | null) => void;
  onConfirmStop: (id: string) => void;
  onOpenSpace: (space: SpaceId) => void;
  onDirectRun: () => void;
}

export function LivePane({
  sessions,
  scope,
  source,
  search,
  stoppedIds,
  confirmStopId,
  onChangeScope,
  onChangeSource,
  onChangeSearch,
  onAskStop,
  onConfirmStop,
  onOpenSpace,
  onDirectRun,
}: LivePaneProps) {
  const stoppedSet = useMemo(() => new Set(stoppedIds), [stoppedIds]);
  const visible = useMemo(() => {
    const query = search.trim().toLowerCase();
    return sessions.filter((s) => {
      if (stoppedSet.has(s.id)) return false;
      if (source !== 'all' && s.source !== source) return false;
      if (scope === 'session' && s.space !== 'code') return false;
      if (scope === 'project' && s.space !== 'video') return false;
      if (query) {
        return s.title.toLowerCase().includes(query) || s.subtitle.toLowerCase().includes(query);
      }
      return true;
    });
  }, [sessions, stoppedSet, source, scope, search]);

  return (
    <>
      <div className="seg" style={{ marginBottom: 8 }}>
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
            className="seg-btn"
            aria-selected={scope === id}
            onClick={() => onChangeScope(id)}
          >
            {label}
          </button>
        ))}
      </div>
      <div className="filter-row">
        <div className="period-bar">
          {(
            [
              ['all', '全部'],
              ['codex', 'Codex'],
              ['dsh', 'DSH'],
              ['team', '团队'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              className="pill"
              aria-selected={source === id}
              onClick={() => onChangeSource(id)}
            >
              {label}
            </button>
          ))}
        </div>
        <button type="button" className="btn-xs" style={{ height: 22 }} onClick={onDirectRun}>
          直发
        </button>
      </div>
      <input
        className="search-input"
        type="search"
        value={search}
        placeholder="搜索会话 / 模型 / 工作区…"
        onChange={(e) => onChangeSearch(e.target.value)}
      />
      <ul className="session-list">
        {visible.length === 0 && (
          <li className="session-item">
            <div className="session-row" style={{ cursor: 'default' }}>
              <span className="dim">没有匹配的实时会话</span>
            </div>
          </li>
        )}
        {visible.map((s) => (
          <li className="session-item" key={s.id}>
            <div className="session-row">
              <button
                type="button"
                className="session-content"
                style={{ textAlign: 'left' }}
                onClick={() => onOpenSpace(s.space)}
              >
                <div className="session-main">
                  {s.status === 'running' ? (
                    <span className="ring-pulse" aria-hidden="true" />
                  ) : (
                    <span className="sdot is-warn" aria-hidden="true" />
                  )}
                  <span className="row-title ellipsis">{s.title}</span>
                </div>
                <div className="session-sub ellipsis num">{s.subtitle}</div>
              </button>
              {confirmStopId === s.id ? (
                <span className="stop-confirm">
                  确认停止？
                  <button
                    type="button"
                    className="btn-xs"
                    style={{ height: 20 }}
                    onClick={() => onConfirmStop(s.id)}
                  >
                    停止
                  </button>
                  <button type="button" className="quiet-btn" onClick={() => onAskStop(null)}>
                    取消
                  </button>
                </span>
              ) : (
                <span className="session-actions num">
                  <span>{s.elapsed}</span>
                  <button
                    type="button"
                    className="quiet-btn"
                    onClick={() => onAskStop(s.id)}
                    title="停止会话"
                  >
                    停止
                  </button>
                </span>
              )}
            </div>
          </li>
        ))}
      </ul>
    </>
  );
}
