/**
 * SVG Cubic Bezier Lineage Edges (`derive`, `reference`, `depend`) + Draft Edge + Note Pills.
 */
import { useMemo } from 'react';
import type { CanvasEdge, CanvasNode, EdgeKind } from '../../../contracts/video-studio.ts';

export interface DraftLinkLine {
  fromNodeId: string;
  toX: number;
  toY: number;
}

export interface CanvasEdgesProps {
  nodes: CanvasNode[];
  edges: CanvasEdge[];
  selectedEdgeId: string | null;
  draftLink: DraftLinkLine | null;
  onSelectEdge: (edge: CanvasEdge, clientPos: { x: number; y: number }) => void;
}

function edgePathPoints(from: CanvasNode, to: CanvasNode) {
  const sx = from.x + from.w;
  const sy = from.y + from.h / 2;
  const tx = to.x;
  const ty = to.y + to.h / 2;
  const dx = Math.max(48, Math.abs(tx - sx) * 0.48);
  const d = `M ${sx} ${sy} C ${sx + dx} ${sy}, ${tx - dx} ${ty}, ${tx} ${ty}`;
  const midX = (sx + tx) / 2;
  const rawMidY = (sy + ty) / 2;
  const closeToPort = Math.abs(midX - sx) < 120 && Math.abs(rawMidY - sy) < 34;
  return {
    d,
    midX,
    midY: closeToPort ? rawMidY - 34 : rawMidY,
  };
}

export const EDGE_KIND_LABELS: Record<EdgeKind, string> = {
  derive: '派生',
  reference: '参考',
  depend: '依赖',
};

export function CanvasEdges({
  nodes,
  edges,
  selectedEdgeId,
  draftLink,
  onSelectEdge,
}: CanvasEdgesProps) {
  const nodeMap = useMemo(() => new Map(nodes.map((n) => [n.id, n])), [nodes]);

  const draftPath = useMemo(() => {
    if (!draftLink) return null;
    const from = nodeMap.get(draftLink.fromNodeId);
    if (!from) return null;
    const sx = from.x + from.w;
    const sy = from.y + from.h / 2;
    const dx = Math.max(48, Math.abs(draftLink.toX - sx) * 0.45);
    return `M ${sx} ${sy} C ${sx + dx} ${sy}, ${draftLink.toX - dx} ${draftLink.toY}, ${draftLink.toX} ${draftLink.toY}`;
  }, [draftLink, nodeMap]);

  return (
    <>
      <svg className="vw-edges" width="1" height="1" aria-hidden="true">
        <defs>
          <marker
            id="vw-arrow-derive"
            viewBox="0 0 10 10"
            refX="8"
            refY="5"
            markerWidth="6"
            markerHeight="6"
            orient="auto-start-reverse"
          >
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="var(--vw-sel)" />
          </marker>
          <marker
            id="vw-arrow-reference"
            viewBox="0 0 10 10"
            refX="8"
            refY="5"
            markerWidth="6"
            markerHeight="6"
            orient="auto-start-reverse"
          >
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="var(--vw-ok)" />
          </marker>
          <marker
            id="vw-arrow-depend"
            viewBox="0 0 10 10"
            refX="8"
            refY="5"
            markerWidth="6"
            markerHeight="6"
            orient="auto-start-reverse"
          >
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="var(--vw-text-3)" />
          </marker>
        </defs>

        {edges.map((edge) => {
          const from = nodeMap.get(edge.from);
          const to = nodeMap.get(edge.to);
          if (!from || !to) return null;
          const { d } = edgePathPoints(from, to);
          const selected = edge.id === selectedEdgeId;
          return (
            <g key={edge.id}>
              <path
                d={d}
                className={`vw-edge${selected ? ' is-sel' : ''}`}
                data-kind={edge.kind}
                markerEnd={`url(#vw-arrow-${edge.kind})`}
              />
              <path
                d={d}
                className="vw-edge-hit"
                onClick={(e) => {
                  e.stopPropagation();
                  onSelectEdge(edge, { x: e.clientX, y: e.clientY });
                }}
              />
            </g>
          );
        })}

        {draftPath && (
          <path d={draftPath} className="vw-edge is-draft" markerEnd="url(#vw-arrow-derive)" />
        )}
      </svg>

      {edges.map((edge) => {
        const from = nodeMap.get(edge.from);
        const to = nodeMap.get(edge.to);
        if (!from || !to) return null;
        const { midX, midY } = edgePathPoints(from, to);
        const kindLabel = EDGE_KIND_LABELS[edge.kind];
        const edgeAriaLabel = `${kindLabel}${edge.note ? ` ${edge.note}` : ''} · 连线：${from.label} → ${to.label}`;
        return (
          <button
            key={`${edge.id}-control`}
            type="button"
            className={`vw-edge-note${edge.note ? '' : ' is-unannotated'}${edge.id === selectedEdgeId ? ' is-sel' : ''}`}
            aria-label={edgeAriaLabel}
            style={{ left: midX, top: midY }}
            onPointerDown={(e) => e.stopPropagation()}
            onClick={(e) => {
              e.stopPropagation();
              const rect = e.currentTarget.getBoundingClientRect();
              const anchor =
                e.clientX === 0 && e.clientY === 0
                  ? { x: rect.left + rect.width / 2, y: rect.bottom + 4 }
                  : { x: e.clientX, y: e.clientY };
              onSelectEdge(edge, anchor);
            }}
          >
            <span
              style={{
                color:
                  edge.kind === 'derive'
                    ? 'var(--vw-sel-2)'
                    : edge.kind === 'reference'
                      ? 'var(--vw-ok-soft)'
                      : 'var(--vw-text-3)',
                marginRight: edge.note ? 4 : 0,
              }}
            >
              {kindLabel}
            </span>
            {edge.note ? ` ${edge.note}` : ''}
          </button>
        );
      })}
    </>
  );
}
