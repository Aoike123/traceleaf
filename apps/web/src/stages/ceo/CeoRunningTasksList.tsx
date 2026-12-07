import { useEffect, useMemo, useState } from 'react';
import type { RunningTaskSeed, SpaceId } from '../../contracts/os.ts';

export interface CeoRunningTasksListProps {
  tasks: RunningTaskSeed[];
  kernelConnected?: boolean;
  runningTaskIds: string[];
  parallelCount: number;
  liveCostUsd: number;
  onOpenSpace: (space: SpaceId) => void;
}

export function CeoRunningTasksList({
  tasks,
  kernelConnected,
  runningTaskIds,
  parallelCount,
  liveCostUsd,
  onOpenSpace,
}: CeoRunningTasksListProps) {
  const runningSet = useMemo(() => new Set(runningTaskIds), [runningTaskIds]);
  const activeRunningCount = kernelConnected ? parallelCount : runningTaskIds.length;
  const [taskMenu, setTaskMenu] = useState<{ x: number; y: number; space: SpaceId; title: string } | null>(null);

  useEffect(() => {
    if (!taskMenu) return;
    const close = () => setTaskMenu(null);
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') setTaskMenu(null); };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [taskMenu]);

  return (
    <div>
      <div className="sec-row-head">
        <span>正在进行的工作</span>
        <span className="num">
          {activeRunningCount} 项进行中 · 累计花费 ${liveCostUsd.toFixed(2)}
        </span>
      </div>
      <ul className="session-list" style={{ marginTop: 5 }}>
        {tasks.length === 0 && (
          <li className="session-item">
            <div className="session-row" style={{ cursor: 'default' }}>
              <span className="dim">当前暂无进行中的后台任务</span>
            </div>
          </li>
        )}
        {tasks.map((task) => {
          const active = kernelConnected ? task.state === 'running' : runningSet.has(task.id);
          return (
            <li
              className="session-item"
              key={task.id}
              onContextMenu={(e) => {
                e.preventDefault();
                setTaskMenu({ x: e.clientX, y: e.clientY, space: task.space, title: task.title });
              }}
            >
              <div className="session-row">
                <button
                  type="button"
                  className="session-content"
                  style={{ textAlign: 'left' }}
                  onClick={() => onOpenSpace(task.space)}
                >
                  <div className="session-main">
                    {active ? (
                      <span className="ring-pulse" aria-hidden="true" />
                    ) : (
                      <span className="sdot is-warn" aria-hidden="true" />
                    )}
                    <span className="row-title ellipsis">{task.title}</span>
                  </div>
                  <div className="session-sub ellipsis">{task.subtitle}</div>
                </button>
                <div className="session-actions num">
                  <span>{task.elapsed}</span>
                  <span>${task.costUsd.toFixed(2)}</span>
                  <span className="attribution-pill">{active ? '执行中' : '待确认'}</span>
                </div>
              </div>
            </li>
          );
        })}
      </ul>

      {taskMenu && (
        <div
          className="vw-context-menu"
          role="menu"
          style={{
            left: Math.min(taskMenu.x, window.innerWidth - 180),
            top: Math.min(taskMenu.y, window.innerHeight - 90),
          }}
          onClick={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            role="menuitem"
            className="vw-context-menu-item"
            onClick={() => {
              const sp = taskMenu.space;
              setTaskMenu(null);
              onOpenSpace(sp);
            }}
          >
            查看「{taskMenu.title}」
          </button>
        </div>
      )}
    </div>
  );
}
