import type { MouseEvent, PointerEvent } from 'react';
import type { CanvasNode } from '../../../contracts/video-studio.ts';
import { VIDEO_NODE_KIND_META } from '../../../lib/studio-options.ts';
import { NodeCardPreview } from './NodeCardPreview.tsx';
import { formatNodeDragTransform, type HandleDir } from './useCanvasGestures.ts';

export interface CanvasNodeCardProps {
  node: CanvasNode;
  zoom: number;
  selected: boolean;
  singleSelected: boolean;
  hovered: boolean;
  dragging?: boolean;
  dragOffset?: { dx: number; dy: number } | null;
  isLinkSource?: boolean;
  isLinkMode?: boolean;
  mediaUrl?: string;
  excerpt?: string;
  onMouseEnter: () => void;
  onMouseLeave: () => void;
  onPointerDown: (e: PointerEvent<HTMLDivElement>) => void;
  onClick?: (e: MouseEvent<HTMLDivElement>) => void;
  onOpenNode: () => void;
  onFocusSelect: () => void;
  onContextMenu: (e: MouseEvent<HTMLDivElement>) => void;
  onResolveStale: () => void;
  onPortPointerDown: (e: PointerEvent<HTMLButtonElement>) => void;
  onPortActivate?: () => void;
  onResizePointerDown: (e: PointerEvent<HTMLDivElement>, dir: HandleDir) => void;
}

export function CanvasNodeCard({
  node,
  zoom,
  selected,
  singleSelected,
  hovered,
  dragging = false,
  dragOffset = null,
  isLinkSource = false,
  isLinkMode = false,
  mediaUrl,
  excerpt,
  onMouseEnter,
  onMouseLeave,
  onPointerDown,
  onClick,
  onOpenNode,
  onFocusSelect,
  onContextMenu,
  onResolveStale,
  onPortPointerDown,
  onPortActivate,
  onResizePointerDown,
}: CanvasNodeCardProps) {
  const stale = node.freshness === 'stale';
  // Keep neighbouring handle centres at least one full hit target apart on screen.
  const halfW = Math.max(node.w / 2, 26 / zoom);
  const halfH = Math.max(node.h / 2, 26 / zoom);
  const reading = Boolean(node.leaseHolder);

  return (
    <div
      tabIndex={0}
      role="group"
      aria-label={`${node.label}（${VIDEO_NODE_KIND_META[node.kind].label}${selected ? '，已选中' : ''}）`}
      aria-keyshortcuts="Enter Space"
      data-node-id={node.id}
      data-selected={selected ? 'true' : 'false'}
      className={`vw-node${selected ? ' is-sel' : ''}${stale ? ' is-stale' : ''}${reading ? ' is-reading' : ''}${dragging ? ' is-dragging' : ''}`}
      style={{
        left: node.x,
        top: node.y,
        width: node.w,
        height: node.h,
        ...(dragOffset ? { transform: formatNodeDragTransform(dragOffset.dx, dragOffset.dy) } : {}),
      }}
      onMouseEnter={onMouseEnter}
      onMouseLeave={onMouseLeave}
      onPointerDown={onPointerDown}
      onClick={onClick}
      onContextMenu={onContextMenu}
      onDoubleClick={(e) => {
        e.stopPropagation();
        onOpenNode();
      }}
      onKeyDown={(e) => {
        if (e.target !== e.currentTarget) return;
        if (e.key === 'Enter') {
          e.preventDefault();
          onOpenNode();
        } else if (e.key === ' ') {
          e.preventDefault();
          onFocusSelect();
        }
      }}
    >
      <div className="vw-node-outer-title">
        <span>{node.label}</span>
        {node.role === 'reference' && node.referenceStatus && (
          <span style={{ color: 'var(--vw-ok-soft)' }}>
            · {node.referenceStatus === 'confirmed' ? '已确认参考' : node.referenceStatus === 'candidate' ? '候选参考' : '已排除'}
          </span>
        )}
      </div>

      <NodeCardPreview node={node} mediaUrl={mediaUrl} excerpt={excerpt} />

      {stale && (
        <button
          type="button"
          className="vw-stale-badge"
          title={node.staleReason || '上游素材已变更，点击确认保留现版'}
          onPointerDown={(e) => e.stopPropagation()}
          onClick={(e) => {
            e.stopPropagation();
            onResolveStale();
          }}
        >
          <span className="vw-stale-badge-pill">上游已更新 · 确认现版</span>
        </button>
      )}

      <div className="vw-node-foot">
        <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
          {node.asset}
        </span>
        <span className="vw-mono">{VIDEO_NODE_KIND_META[node.kind].label}</span>
      </div>

      {(selected || hovered || isLinkSource || isLinkMode) && (
        <button
          type="button"
          className={`vw-port${isLinkSource ? ' is-active' : ''}`}
          style={{ left: `calc(${node.w / 2 + halfW}px + 28px * var(--inv-zoom, 1))`, top: node.h / 2 }}
          title={
            isLinkSource
              ? '已选为连线起点（再次点击取消）'
              : isLinkMode
                ? `点击连接到 ${node.label}`
                : '拖拽或点击建立派生或参考连线'
          }
          aria-label={
            isLinkSource
              ? `取消从 ${node.label} 拉出连线`
              : isLinkMode
                ? `连接到 ${node.label}`
                : `从 ${node.label} 拉出连线`
          }
          aria-pressed={isLinkSource}
          onPointerDown={onPortPointerDown}
          onKeyDown={(e) => {
            if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault();
              e.stopPropagation();
              onPortActivate?.();
            }
          }}
        >
          {isLinkMode && !isLinkSource ? '→' : '+'}
        </button>
      )}

      {selected && singleSelected && (
        <>
          {(['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w'] as const).map((dir) => {
            const left = node.w / 2 + (dir.includes('w') ? -halfW : dir.includes('e') ? halfW : 0);
            const top = node.h / 2 + (dir.includes('n') ? -halfH : dir.includes('s') ? halfH : 0);
            return (
              <div
                key={dir}
                className={`vw-handle is-${dir}`}
                style={{ left, top }}
                onPointerDown={(e) => onResizePointerDown(e, dir)}
              />
            );
          })}
        </>
      )}
    </div>
  );
}
