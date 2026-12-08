/**
 * SVG Cubic Bezier Lineage Edges (`derive`, `reference`, `depend`) + Draft Edge + Note Pills.
 */
import { useEffect, useMemo, useRef, type CSSProperties, type MutableRefObject } from 'react';
import type { CanvasEdge, CanvasNode, EdgeKind } from '../../../contracts/video-studio.ts';
import {
  applyNodePreviewOffset,
  computeEdgePathPoints,
  type LiveNodePreviewOffset,
} from './useCanvasGestures.ts';

export { applyNodePreviewOffset, computeEdgePathPoints, type LiveNodePreviewOffset };

export interface DraftLinkLine {
  fromNodeId: string;
  toX: number;
  toY: number;
}

export type LiveEdgeSyncFn = (offsets: ReadonlyMap<string, LiveNodePreviewOffset>) => void;

export interface CanvasEdgesProps {
  nodes: CanvasNode[];
  edges: CanvasEdge[];
  selectedEdgeId: string | null;
  draftLink: DraftLinkLine | null;
  nodePreviewOffsets?: ReadonlyMap<string, LiveNodePreviewOffset>;
  invZoom?: number;
  liveEdgeSyncRef?: MutableRefObject<LiveEdgeSyncFn | null>;
  onSelectEdge: (edge: CanvasEdge, clientPos: { x: number; y: number }) => void;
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
  nodePreviewOffsets,
  invZoom,
  liveEdgeSyncRef,
  onSelectEdge,
}: CanvasEdgesProps) {
  const pathRefs = useRef<Map<string, SVGPathElement>>(new Map());
  const hitRefs = useRef<Map<string, SVGPathElement>>(new Map());
  const noteRefs = useRef<Map<string, HTMLButtonElement>>(new Map());

  const baseNodeMap = useMemo(() => new Map(nodes.map((n) => [n.id, n])), [nodes]);
  const nodeMap = useMemo(() => {
    if (!nodePreviewOffsets || nodePreviewOffsets.size === 0) return baseNodeMap;
    const next = new Map<string, CanvasNode>();
    for (const n of nodes) {
      next.set(n.id, applyNodePreviewOffset(n, nodePreviewOffsets.get(n.id)));
    }
    return next;
  }, [baseNodeMap, nodePreviewOffsets, nodes]);

  useEffect(() => {
    if (!liveEdgeSyncRef) return;
    liveEdgeSyncRef.current = (offsets) => {
      for (const edge of edges) {
        const baseFrom = baseNodeMap.get(edge.from);
        const baseTo = baseNodeMap.get(edge.to);
        if (!baseFrom || !baseTo) continue;
        const basePts = computeEdgePathPoints(baseFrom, baseTo);
        const nextFrom = applyNodePreviewOffset(baseFrom, offsets.get(edge.from));
        const nextTo = applyNodePreviewOffset(baseTo, offsets.get(edge.to));
        const nextPts =
          nextFrom === baseFrom && nextTo === baseTo
            ? basePts
            : computeEdgePathPoints(nextFrom, nextTo);

        const pathEl = pathRefs.current.get(edge.id);
        if (pathEl && pathEl.getAttribute('d') !== nextPts.d) {
          pathEl.setAttribute('d', nextPts.d);
        }
        const hitEl = hitRefs.current.get(edge.id);
        if (hitEl && hitEl.getAttribute('d') !== nextPts.d) {
          hitEl.setAttribute('d', nextPts.d);
        }
        const noteEl = noteRefs.current.get(edge.id);
        if (noteEl) {
          const dMidX = nextPts.midX - basePts.midX;
          const dMidY = nextPts.midY - basePts.midY;
          noteEl.style.transform =
            dMidX === 0 && dMidY === 0
              ? ''
              : `translate(-50%, -50%) translate3d(${dMidX}px, ${dMidY}px, 0)`;
        }
      }
    };
    return () => {
      liveEdgeSyncRef.current = null;
    };
  }, [baseNodeMap, edges, liveEdgeSyncRef]);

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
          const { d } = computeEdgePathPoints(from, to);
          const selected = edge.id === selectedEdgeId;
          return (
            <g key={edge.id}>
              <path
                ref={(el) => {
                  if (el) pathRefs.current.set(edge.id, el);
                  else pathRefs.current.delete(edge.id);
                }}
                d={d}
                className={`vw-edge${selected ? ' is-sel' : ''}`}
                data-kind={edge.kind}
                markerEnd={`url(#vw-arrow-${edge.kind})`}
              />
              <path
                ref={(el) => {
                  if (el) hitRefs.current.set(edge.id, el);
                  else hitRefs.current.delete(edge.id);
                }}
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

      {(() => {
        const scale = invZoom ?? 1;
        const placedBoxes: Array<{ left: number; top: number; right: number; bottom: number }> = [];
        const nodeBoxes = Array.from(nodeMap.values()).map((n) => ({
          left: n.x - 6,
          top: n.y - 26,
          right: n.x + n.w + 6,
          bottom: n.y + n.h + 6,
        }));
        const overlapsAny = (l: number, t: number, r: number, b: number) => {
          for (const nb of nodeBoxes) {
            if (l < nb.right && r > nb.left && t < nb.bottom && b > nb.top) return true;
          }
          for (const pb of placedBoxes) {
            if (l < pb.right && r > pb.left && t < pb.bottom && b > pb.top) return true;
          }
          return false;
        };
        const offsets: ReadonlyArray<readonly [number, number]> = [
          [0, 0],
          [-28, 0],
          [28, 0],
          [0, -32],
          [0, 32],
          [-32, -26],
          [32, -26],
          [-32, 32],
          [32, 32],
          [-64, 0],
          [64, 0],
          [-64, -36],
          [64, -36],
          [-64, 36],
          [64, 36],
          [0, -84],
          [0, 84],
          [-48, -84],
          [48, -84],
          [-48, 84],
          [48, 84],
          [0, -140],
          [0, 140],
          [0, 200],
          [0, -200],
          [0, 260],
          [0, -260],
        ];
        return edges.map((edge) => {
          const from = nodeMap.get(edge.from);
          const to = nodeMap.get(edge.to);
          if (!from || !to) return null;
          const base = computeEdgePathPoints(from, to);
          const textLen = (EDGE_KIND_LABELS[edge.kind]?.length ?? 2) + (edge.note?.length ?? 0) + 1;
          const halfW = Math.max(24, Math.min(56, textLen * 5.2 + 8)) * scale;
          const halfH = 14 * scale;
          let midX = base.midX;
          let midY = base.midY;
          for (const [dx, dy] of offsets) {
            const cx = base.midX + dx * scale;
            const cy = base.midY + dy * scale;
            if (!overlapsAny(cx - halfW, cy - halfH, cx + halfW, cy + halfH)) {
              midX = cx;
              midY = cy;
              break;
            }
          }
          placedBoxes.push({
            left: midX - halfW,
            top: midY - halfH,
            right: midX + halfW,
            bottom: midY + halfH,
          });
          const kindLabel = EDGE_KIND_LABELS[edge.kind];
          const edgeAriaLabel = `${kindLabel}${edge.note ? ` ${edge.note}` : ''} · 连线：${from.label} → ${to.label}`;
          const noteStyle = (
            invZoom !== undefined
              ? { left: midX, top: midY, '--inv-zoom': invZoom }
              : { left: midX, top: midY }
          ) as CSSProperties;
          return (
            <button
              key={`${edge.id}-control`}
              ref={(el) => {
                if (el) noteRefs.current.set(edge.id, el);
                else noteRefs.current.delete(edge.id);
              }}
              type="button"
              className={`vw-edge-note${edge.note ? '' : ' is-unannotated'}${edge.id === selectedEdgeId ? ' is-sel' : ''}`}
              aria-label={edgeAriaLabel}
              style={noteStyle}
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
        });
      })()}
    </>
  );
}
