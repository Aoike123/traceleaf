/**
 * Canvas Group Frame: bounds member nodes, supports collapse/expand, inline rename,
 * and workflow status badge.
 */
import { useState } from 'react';
import type { CanvasGroup, CanvasNode } from '../../../contracts/video-studio.ts';

export interface GroupFrameProps {
  group: CanvasGroup;
  members: CanvasNode[];
  onToggleCollapse: (groupId: string) => void;
  onRename: (groupId: string, label: string) => void;
}

export function computeGroupBounds(members: CanvasNode[]) {
  if (!members.length) {
    return { x: 40, y: 40, w: 280, h: 180 };
  }
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const m of members) {
    minX = Math.min(minX, m.x);
    minY = Math.min(minY, m.y);
    maxX = Math.max(maxX, m.x + m.w);
    maxY = Math.max(maxY, m.y + m.h);
  }
  const padX = 24;
  const padTop = 36;
  const padBot = 24;
  return {
    x: minX - padX,
    y: minY - padTop,
    w: maxX - minX + padX * 2,
    h: maxY - minY + padTop + padBot,
  };
}

export function GroupFrame({
  group,
  members,
  onToggleCollapse,
  onRename,
}: GroupFrameProps) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(group.label);
  const bounds = computeGroupBounds(members);

  const dotColor =
    group.state === 'passed'
      ? 'var(--vw-ok)'
      : group.state === 'running'
        ? 'var(--vw-sel)'
        : group.color ?? 'var(--vw-text-3)';

  return (
    <div
      className={`vw-groupframe${group.state === 'running' ? ' is-running' : ''}`}
      style={{
        left: bounds.x,
        top: bounds.y,
        width: group.collapsed ? 240 : bounds.w,
        height: group.collapsed ? 42 : bounds.h,
        borderColor: group.state === 'running' ? 'var(--vw-sel)' : undefined,
      }}
    >
      <div
        className="vw-groupframe-head"
        style={{
          position: 'relative',
          pointerEvents: 'none',
        }}
      >
        {editing ? (
          <div
            className="vw-glabel"
            style={{ left: 10, top: -12, pointerEvents: 'auto' }}
            onClick={(e) => e.stopPropagation()}
          >
            <span className="vw-glabel-dot" style={{ background: dotColor }} />
            <input
              type="text"
              className="vw-input"
              autoFocus
              style={{ height: 20, width: 120, fontSize: 11, padding: '0 4px' }}
              value={draft}
              onClick={(e) => e.stopPropagation()}
              onChange={(e) => setDraft(e.target.value)}
              onBlur={() => {
                setEditing(false);
                onRename(group.id, draft);
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  setEditing(false);
                  onRename(group.id, draft);
                } else if (e.key === 'Escape') {
                  setEditing(false);
                }
              }}
            />
          </div>
        ) : (
          <button
            type="button"
            className="vw-glabel"
            style={{ left: 10, top: -12, pointerEvents: 'auto' }}
            onClick={(e) => {
              e.stopPropagation();
              onToggleCollapse(group.id);
            }}
            onDoubleClick={(e) => {
              e.stopPropagation();
              setDraft(group.label);
              setEditing(true);
            }}
            title="点击折叠/展开分组，双击重命名"
          >
            <span className="vw-glabel-dot" style={{ background: dotColor }} />
            <span>
              {group.label} · {members.length}
              {group.collapsed ? '（已折叠）' : ''}
            </span>
          </button>
        )}
      </div>
    </div>
  );
}
