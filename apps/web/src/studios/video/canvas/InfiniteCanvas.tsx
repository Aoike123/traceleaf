/**
 * Infinite Spatial Canvas:
 * - Pan (Space+drag / middle mouse / wheel) & Zoom (25%–200% + fit)
 * - Marquee multi-select, drag-move with snap guides, 8-way resize
 * - All 9 node kinds (`composition`, `voice`, `image`, `video`, `audio`, `md`, `subtitle`, `text`, `file`)
 * - Group frames, SVG cubic bezier lineage edges + drag-to-link ports, stale badges, comment pins
 */
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type DragEvent,
  type MouseEvent,
  type PointerEvent,
  type WheelEvent,
} from 'react';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type {
  CanvasEdge,
  CanvasNode,
  EdgeKind,
  VideoCanvasDocument,
  VideoCanvasViewport,
  VideoNodeKind,
  VideoStudioPort,
} from '../../../contracts/video-studio.ts';
import { VIDEO_NODE_KIND_META } from '../../../lib/studio-options.ts';
import { ZoomInIcon, ZoomOutIcon } from '../../../shell/Icons.tsx';
import { PortalPopover } from '../components/OverlayPortal.tsx';
import { CanvasAnnotations } from './CanvasAnnotations.tsx';
import { CanvasEdges, EDGE_KIND_LABELS, type DraftLinkLine } from './CanvasEdges.tsx';
import { GroupFrame } from './GroupFrame.tsx';

export interface InfiniteCanvasProps {
  doc: VideoCanvasDocument;
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  selectedNodeIds: string[];
  selectedEdgeId: string | null;
  undoCount: number;
  redoCount: number;
  toast: string | null;
  onSelectNodes: (ids: string[]) => void;
  onSelectEdge: (id: string | null) => void;
  onViewportChange: (vp: VideoCanvasViewport) => void;
  onMoveNodes: (positions: Record<string, { x: number; y: number }>, recordUndo?: boolean) => void;
  onResizeNode: (id: string, rect: { x: number; y: number; w: number; h: number }, recordUndo?: boolean) => void;
  onDropAsset: (asset: { asset: string; label: string; kind?: VideoNodeKind; x: number; y: number }) => void;
  onOpenNode: (node: CanvasNode) => void;
  onDeleteSelected: () => void;
  onAddEdge: (from: string, to: string, kind: EdgeKind) => void;
  onUpdateEdge: (edgeId: string, patch: Partial<Pick<CanvasEdge, 'kind' | 'note'>>) => void;
  onRemoveEdge: (edgeId: string) => void;
  onToggleGroupCollapse: (groupId: string) => void;
  onRenameGroup: (groupId: string, label: string) => void;
  onCreateGroup: () => void;
  onAddComment: (input: { targetId: string; text: string; x?: number; y?: number }) => void;
  onReplyComment: (commentId: string, text: string) => void;
  onToggleResolveComment: (commentId: string) => void;
  onResolveStale: (nodeId: string, action: 'keep_current' | 'waive') => void;
  onUndo: () => void;
  onRedo: () => void;
}

type HandleDir = 'nw' | 'ne' | 'sw' | 'se' | 'n' | 's' | 'e' | 'w';

function clampZoom(k: number) {
  return Math.max(0.25, Math.min(2, Number(k.toFixed(3))));
}

function NodeCardPreview({
  node,
  mediaUrl,
  excerpt,
}: {
  node: CanvasNode;
  mediaUrl?: string;
  excerpt?: string;
}) {
  if (node.kind === 'image' || node.kind === 'video') {
    return (
      <div className="vw-node-media-box">
        {mediaUrl ? (
          node.kind === 'video' && !mediaUrl.startsWith('data:image/svg+xml') ? (
            <video src={mediaUrl} muted playsInline preload="metadata" />
          ) : (
            <img src={mediaUrl} alt={node.label} draggable={false} />
          )
        ) : (
          <div
            style={{
              padding: 12,
              textAlign: 'center',
              color: 'var(--vw-text-3)',
              fontSize: 11.5,
            }}
          >
            <div style={{ color: 'var(--vw-text-2)', fontWeight: 500, marginBottom: 4 }}>
              {node.kind === 'video' ? '视频素材' : '参考画面'}
            </div>
            <div>{node.summary || node.asset}</div>
          </div>
        )}
      </div>
    );
  }

  if (node.kind === 'voice' || node.kind === 'audio') {
    const bars = [0.35, 0.72, 0.55, 0.9, 0.62, 0.4, 0.85, 0.68, 0.45, 0.78, 0.92, 0.52, 0.66, 0.4, 0.74, 0.48];
    return (
      <div className="vw-node-body" style={{ justifyContent: 'space-between' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 6 }}>
          <span className="vw-badge is-ok">
            {node.kind === 'voice' ? '旁白配音' : '音频素材'}
          </span>
          {node.durationSec !== undefined && (
            <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-2)' }}>
              {node.durationSec.toFixed(1)}s
            </span>
          )}
        </div>
        <div className="vw-wave" aria-hidden="true">
          {bars.map((v, i) => (
            <i
              key={i}
              className={i < 10 ? 'is-played' : ''}
              style={{ height: `${Math.round(v * 100)}%` }}
            />
          ))}
        </div>
        <div style={{ fontSize: 11.5, color: 'var(--vw-text-2)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
          {node.summary || node.asset}
        </div>
      </div>
    );
  }

  if (node.kind === 'composition') {
    return (
      <div className="vw-node-body" style={{ justifyContent: 'space-between' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 6 }}>
          <span className="vw-badge is-warn">主成片合成</span>
          <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-sel-2)' }}>
            {(node.durationSec ?? 0).toFixed(1)}s
          </span>
        </div>
        <div
          style={{
            height: 52,
            borderRadius: 'var(--vw-r-sm)',
            background: 'var(--vw-monitor)',
            border: '1px solid var(--vw-line-1)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            gap: 6,
            padding: '0 8px',
          }}
        >
          <span style={{ flex: 1, height: 14, borderRadius: 2, background: 'rgba(229, 154, 56, 0.25)', border: '1px solid rgba(229, 154, 56, 0.5)' }} />
          <span style={{ flex: 1.4, height: 14, borderRadius: 2, background: 'rgba(56, 163, 157, 0.25)', border: '1px solid rgba(56, 163, 157, 0.45)' }} />
          <span style={{ flex: 0.9, height: 14, borderRadius: 2, background: 'rgba(236, 238, 235, 0.14)', border: '1px solid rgba(255, 255, 255, 0.2)' }} />
        </div>
        <div style={{ fontSize: 11.5, color: 'var(--vw-text-2)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
          {node.summary || node.asset}
        </div>
      </div>
    );
  }

  return (
    <div className="vw-node-body">
      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 6 }}>
        <span className="vw-badge">{VIDEO_NODE_KIND_META[node.kind].label}</span>
        {node.wordCount !== undefined && (
          <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
            {node.wordCount} 字
          </span>
        )}
      </div>
      <div
        style={{
          fontSize: 12,
          lineHeight: '17px',
          color: 'var(--vw-text-2)',
          overflow: 'hidden',
          display: '-webkit-box',
          WebkitLineClamp: 4,
          WebkitBoxOrient: 'vertical',
        }}
      >
        {excerpt || node.summary || node.asset}
      </div>
    </div>
  );
}

export function InfiniteCanvas({
  doc,
  port,
  ctx,
  selectedNodeIds,
  selectedEdgeId,
  undoCount,
  redoCount,
  toast,
  onSelectNodes,
  onSelectEdge,
  onViewportChange,
  onMoveNodes,
  onResizeNode,
  onDropAsset,
  onOpenNode,
  onDeleteSelected,
  onAddEdge,
  onUpdateEdge,
  onRemoveEdge,
  onToggleGroupCollapse,
  onRenameGroup,
  onCreateGroup,
  onAddComment,
  onReplyComment,
  onToggleResolveComment,
  onResolveStale,
  onUndo,
  onRedo,
}: InfiniteCanvasProps) {
  const stageRef = useRef<HTMLDivElement | null>(null);
  const [spaceDown, setSpaceDown] = useState(false);
  const [gridMode, setGridMode] = useState<'full' | 'fade' | 'off'>('full');
  const [dropActive, setDropActive] = useState(false);
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);

  const [mediaUrls, setMediaUrls] = useState<Record<string, string>>({});
  const [textExcerpts, setTextExcerpts] = useState<Record<string, string>>({});

  const [marquee, setMarquee] = useState<{ x: number; y: number; w: number; h: number } | null>(null);
  const [guides, setGuides] = useState<{ v: number[]; h: number[] }>({ v: [], h: [] });
  const [draftLink, setDraftLink] = useState<DraftLinkLine | null>(null);

  const [activeCommentId, setActiveCommentId] = useState<string | null>(null);
  const [commentAnchor, setCommentAnchor] = useState<{ x: number; y: number } | null>(null);
  const [commentComposerNode, setCommentComposerNode] = useState<{
    nodeId: string;
    anchor: { x: number; y: number };
  } | null>(null);
  const [newCommentText, setNewCommentText] = useState('');

  const [edgeMenu, setEdgeMenu] = useState<{
    edge: CanvasEdge;
    anchor: { x: number; y: number };
  } | null>(null);

  const vp = doc.viewport;

  /* Resolve media thumbnails & text excerpts for visible nodes */
  useEffect(() => {
    let alive = true;
    for (const node of doc.nodes) {
      if ((node.kind === 'image' || node.kind === 'video') && node.asset && !mediaUrls[node.asset]) {
        void port.resolveMediaUrl(ctx, node.asset).then((res) => {
          if (alive && res.ok) {
            setMediaUrls((prev) => ({ ...prev, [node.asset]: res.url }));
          }
        });
      }
      if (
        (node.kind === 'md' || node.kind === 'text' || node.kind === 'subtitle') &&
        node.asset &&
        textExcerpts[node.asset] === undefined
      ) {
        void port
          .readFile(ctx, node.asset, { start: 1, end: 8 })
          .then((res) => {
            if (alive) {
              setTextExcerpts((prev) => ({ ...prev, [node.asset]: res.text }));
            }
          })
          .catch(() => {});
      }
    }
    return () => {
      alive = false;
    };
  }, [doc.nodes, port, ctx.workspace_id]);

  /* Keyboard shortcuts: Space pan, Undo/Redo, Delete */
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const isInput =
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.isContentEditable);
      if (e.defaultPrevented || isInput || target?.closest?.('.vw-floating-editor, .vw-right-sheet')) return;

      if (e.code === 'Space') {
        setSpaceDown(true);
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'z') {
        e.preventDefault();
        if (e.shiftKey) onRedo();
        else onUndo();
      } else if ((e.key === 'Delete' || e.key === 'Backspace') && selectedNodeIds.length > 0) {
        e.preventDefault();
        onDeleteSelected();
      }
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.code === 'Space') setSpaceDown(false);
    };
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
    };
  }, [onUndo, onRedo, onDeleteSelected, selectedNodeIds.length]);

  const clientToWorld = useCallback(
    (clientX: number, clientY: number) => {
      const rect = stageRef.current?.getBoundingClientRect();
      if (!rect) return { x: clientX, y: clientY };
      return {
        x: (clientX - rect.left - vp.x) / vp.k,
        y: (clientY - rect.top - vp.y) / vp.k,
      };
    },
    [vp],
  );

  const handleWheel = (e: WheelEvent<HTMLDivElement>) => {
    e.preventDefault();
    const rect = stageRef.current?.getBoundingClientRect();
    if (!rect) return;
    if (e.ctrlKey || e.metaKey || Math.abs(e.deltaY) > 0 && e.deltaX === 0 && !e.shiftKey) {
      const factor = e.deltaY < 0 ? 1.09 : 0.91;
      const nextK = clampZoom(vp.k * factor);
      const px = e.clientX - rect.left;
      const py = e.clientY - rect.top;
      const worldX = (px - vp.x) / vp.k;
      const worldY = (py - vp.y) / vp.k;
      onViewportChange({
        k: nextK,
        x: px - worldX * nextK,
        y: py - worldY * nextK,
      });
    } else {
      onViewportChange({
        ...vp,
        x: vp.x - e.deltaX,
        y: vp.y - e.deltaY,
      });
    }
  };

  const fitToScreen = useCallback(() => {
    const el = stageRef.current;
    if (!el || !doc.nodes.length) {
      onViewportChange({ x: 40, y: 40, k: 1 });
      return;
    }
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    for (const n of doc.nodes) {
      minX = Math.min(minX, n.x);
      minY = Math.min(minY, n.y);
      maxX = Math.max(maxX, n.x + n.w);
      maxY = Math.max(maxY, n.y + n.h);
    }
    const pad = 64;
    const w = Math.max(200, maxX - minX + pad * 2);
    const h = Math.max(200, maxY - minY + pad * 2);
    const k = clampZoom(Math.min(el.clientWidth / w, el.clientHeight / h, 1.15));
    const cx = (minX + maxX) / 2;
    const cy = (minY + maxY) / 2;
    onViewportChange({
      k,
      x: el.clientWidth / 2 - cx * k,
      y: el.clientHeight / 2 - cy * k,
    });
  }, [doc.nodes, onViewportChange]);

  /* Stage pointer down: pan or marquee */
  const handleStagePointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button === 1 || (e.button === 0 && spaceDown)) {
      e.preventDefault();
      const startX = e.clientX;
      const startY = e.clientY;
      const origX = vp.x;
      const origY = vp.y;
      const onMove = (ev: globalThis.PointerEvent) => {
        onViewportChange({
          ...vp,
          x: origX + (ev.clientX - startX),
          y: origY + (ev.clientY - startY),
        });
      };
      const onUp = () => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onUp);
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onUp);
      return;
    }

    if (e.button !== 0) return;
    setActiveCommentId(null);
    setEdgeMenu(null);
    onSelectEdge(null);
    onSelectNodes([]);

    const rect = stageRef.current?.getBoundingClientRect();
    if (!rect) return;
    const startClientX = e.clientX;
    const startClientY = e.clientY;

    const onMove = (ev: globalThis.PointerEvent) => {
      const left = Math.min(startClientX, ev.clientX) - rect.left;
      const top = Math.min(startClientY, ev.clientY) - rect.top;
      const width = Math.abs(ev.clientX - startClientX);
      const height = Math.abs(ev.clientY - startClientY);
      if (width > 6 || height > 6) {
        setMarquee({ x: left, y: top, w: width, h: height });
      }
    };
    const onUp = (ev: globalThis.PointerEvent) => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      const width = Math.abs(ev.clientX - startClientX);
      const height = Math.abs(ev.clientY - startClientY);
      if (width > 6 || height > 6) {
        const w1 = clientToWorld(Math.min(startClientX, ev.clientX), Math.min(startClientY, ev.clientY));
        const w2 = clientToWorld(Math.max(startClientX, ev.clientX), Math.max(startClientY, ev.clientY));
        const hitIds = doc.nodes
          .filter((n) => n.x + n.w >= w1.x && n.x <= w2.x && n.y + n.h >= w1.y && n.y <= w2.y)
          .map((n) => n.id);
        onSelectNodes(hitIds);
      }
      setMarquee(null);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  };

  /* Drag move node(s) with snap alignment */
  const handleNodePointerDown = (e: PointerEvent<HTMLDivElement>, node: CanvasNode) => {
    if (e.button !== 0 || spaceDown) return;
    e.stopPropagation();

    const activeIds = selectedNodeIds.includes(node.id)
      ? selectedNodeIds
      : e.shiftKey
        ? [...selectedNodeIds, node.id]
        : [node.id];

    if (!selectedNodeIds.includes(node.id) || e.shiftKey) {
      onSelectNodes(activeIds);
    }

    const startWorld = clientToWorld(e.clientX, e.clientY);
    const origins = new Map<string, { x: number; y: number }>();
    for (const n of doc.nodes) {
      if (activeIds.includes(n.id)) origins.set(n.id, { x: n.x, y: n.y });
    }
    const otherNodes = doc.nodes.filter((n) => !activeIds.includes(n.id));
    let moved = false;
    let firstMoveRecorded = false;

    const onMove = (ev: globalThis.PointerEvent) => {
      const cur = clientToWorld(ev.clientX, ev.clientY);
      let dx = cur.x - startWorld.x;
      let dy = cur.y - startWorld.y;
      if (Math.abs(dx) < 2 && Math.abs(dy) < 2 && !moved) return;
      moved = true;

      const vGuides: number[] = [];
      const hGuides: number[] = [];
      const primaryOrig = origins.get(node.id);
      if (primaryOrig) {
        const px = primaryOrig.x + dx;
        const py = primaryOrig.y + dy;
        for (const other of otherNodes) {
          if (Math.abs(px - other.x) < 6) {
            dx = other.x - primaryOrig.x;
            vGuides.push(other.x);
          }
          if (Math.abs(py - other.y) < 6) {
            dy = other.y - primaryOrig.y;
            hGuides.push(other.y);
          }
        }
      }
      setGuides({ v: vGuides, h: hGuides });

      const nextPos: Record<string, { x: number; y: number }> = {};
      for (const [id, orig] of origins.entries()) {
        nextPos[id] = { x: Math.round(orig.x + dx), y: Math.round(orig.y + dy) };
      }
      onMoveNodes(nextPos, !firstMoveRecorded);
      firstMoveRecorded = true;
    };

    const onUp = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      setGuides({ v: [], h: [] });
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  };

  /* 8-way resize handle */
  const handleResizeDown = (e: PointerEvent<HTMLDivElement>, node: CanvasNode, dir: HandleDir) => {
    e.stopPropagation();
    e.preventDefault();
    const start = clientToWorld(e.clientX, e.clientY);
    const orig = { x: node.x, y: node.y, w: node.w, h: node.h };
    let recorded = false;

    const onMove = (ev: globalThis.PointerEvent) => {
      const cur = clientToWorld(ev.clientX, ev.clientY);
      const dx = cur.x - start.x;
      const dy = cur.y - start.y;
      let { x, y, w, h } = orig;
      if (dir.includes('e')) w = Math.max(150, orig.w + dx);
      if (dir.includes('s')) h = Math.max(76, orig.h + dy);
      if (dir.includes('w')) {
        const nextW = Math.max(150, orig.w - dx);
        x = orig.x + (orig.w - nextW);
        w = nextW;
      }
      if (dir.includes('n')) {
        const nextH = Math.max(76, orig.h - dy);
        y = orig.y + (orig.h - nextH);
        h = nextH;
      }
      onResizeNode(
        node.id,
        { x: Math.round(x), y: Math.round(y), w: Math.round(w), h: Math.round(h) },
        !recorded,
      );
      recorded = true;
    };
    const onUp = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  };

  /* Drag-to-link from node output port */
  const handlePortDown = (e: PointerEvent<HTMLButtonElement>, fromNode: CanvasNode) => {
    e.stopPropagation();
    e.preventDefault();
    const onMove = (ev: globalThis.PointerEvent) => {
      const w = clientToWorld(ev.clientX, ev.clientY);
      setDraftLink({ fromNodeId: fromNode.id, toX: w.x, toY: w.y });
    };
    const onUp = (ev: globalThis.PointerEvent) => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      const w = clientToWorld(ev.clientX, ev.clientY);
      const hit = doc.nodes.find(
        (n) => n.id !== fromNode.id && w.x >= n.x && w.x <= n.x + n.w && w.y >= n.y && w.y <= n.y + n.h,
      );
      if (hit) {
        onAddEdge(fromNode.id, hit.id, 'derive');
      }
      setDraftLink(null);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  };

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    setDropActive(false);
    const raw = e.dataTransfer.getData('application/x-meridian-asset');
    if (!raw) return;
    try {
      const parsed = JSON.parse(raw) as { asset: string; label: string; kind?: VideoNodeKind };
      const world = clientToWorld(e.clientX, e.clientY);
      onDropAsset({ ...parsed, x: Math.round(world.x - 100), y: Math.round(world.y - 60) });
    } catch {
      // ignore malformed drop payload
    }
  };

  const collapsedGroupHiddenIds = useMemo(() => {
    const hidden = new Set<string>();
    for (const g of doc.groups) {
      if (g.collapsed) {
        for (const id of g.members) hidden.add(id);
      }
    }
    return hidden;
  }, [doc.groups]);

  const singleSelectedNode =
    selectedNodeIds.length === 1
      ? doc.nodes.find((n) => n.id === selectedNodeIds[0]) ?? null
      : null;

  const gridClass =
    gridMode === 'fade' ? ' is-grid-fade' : gridMode === 'off' ? ' is-grid-off' : '';

  return (
    <div
      ref={stageRef}
      className={`vw-figstage${gridClass}${spaceDown ? ' is-panning' : ''}${draftLink ? ' is-linking' : ''}${dropActive ? ' is-drop' : ''}`}
      onWheel={handleWheel}
      onPointerDown={handleStagePointerDown}
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes('application/x-meridian-asset')) {
          e.preventDefault();
          setDropActive(true);
        }
      }}
      onDragLeave={() => setDropActive(false)}
      onDrop={handleDrop}
    >
      {/* Top-right Lineage Legend */}
      <div className="vw-edge-legend" onPointerDown={(e) => e.stopPropagation()}>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
          <i style={{ width: 14, height: 2, background: 'var(--vw-sel)' }} />
          派生
        </span>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
          <i style={{ width: 14, borderTop: '2px dashed var(--vw-ok)' }} />
          参考
        </span>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
          <i style={{ width: 14, borderTop: '2px dotted var(--vw-text-3)' }} />
          依赖
        </span>
      </div>

      {/* Camera World Container */}
      <div
        className="vw-cam"
        style={{
          transform: `translate(${vp.x}px, ${vp.y}px) scale(${vp.k})`,
        }}
      >
        {/* Group Frames */}
        {doc.groups.map((grp) => {
          const members = doc.nodes.filter((n) => grp.members.includes(n.id));
          return (
            <GroupFrame
              key={grp.id}
              group={grp}
              members={members}
              onToggleCollapse={onToggleGroupCollapse}
              onRename={onRenameGroup}
            />
          );
        })}

        {/* SVG Lineage Edges */}
        <CanvasEdges
          nodes={doc.nodes.filter((n) => !collapsedGroupHiddenIds.has(n.id))}
          edges={doc.edges.filter(
            (e) => !collapsedGroupHiddenIds.has(e.from) && !collapsedGroupHiddenIds.has(e.to),
          )}
          selectedEdgeId={selectedEdgeId}
          draftLink={draftLink}
          onSelectEdge={(edge, anchor) => {
            onSelectEdge(edge.id);
            setEdgeMenu({ edge, anchor });
          }}
        />

        {/* Snap Alignment Guides */}
        {guides.v.map((x, idx) => (
          <div key={`vg-${idx}`} className="vw-guide is-v" style={{ left: x }} />
        ))}
        {guides.h.map((y, idx) => (
          <div key={`hg-${idx}`} className="vw-guide is-h" style={{ top: y }} />
        ))}

        {/* Specimen Node Cards (All 9 kinds) */}
        {doc.nodes.map((node) => {
          if (collapsedGroupHiddenIds.has(node.id)) return null;
          const selected = selectedNodeIds.includes(node.id);
          const stale = node.freshness === 'stale';
          const reading = Boolean(node.leaseHolder);

          return (
            <div
              key={node.id}
              className={`vw-node${selected ? ' is-sel' : ''}${stale ? ' is-stale' : ''}${reading ? ' is-reading' : ''}`}
              style={{ left: node.x, top: node.y, width: node.w, height: node.h }}
              onMouseEnter={() => setHoveredNodeId(node.id)}
              onMouseLeave={() => setHoveredNodeId((id) => (id === node.id ? null : id))}
              onPointerDown={(e) => handleNodePointerDown(e, node)}
              onDoubleClick={(e) => {
                e.stopPropagation();
                onOpenNode(node);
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

              <NodeCardPreview
                node={node}
                mediaUrl={mediaUrls[node.asset]}
                excerpt={textExcerpts[node.asset]}
              />

              {stale && (
                <button
                  type="button"
                  className="vw-stale-badge"
                  title={node.staleReason || '上游素材已变更，点击确认保留现版'}
                  onPointerDown={(e) => e.stopPropagation()}
                  onClick={(e) => {
                    e.stopPropagation();
                    onResolveStale(node.id, 'keep_current');
                  }}
                >
                  上游已更新 · 确认现版
                </button>
              )}

              <div className="vw-node-foot">
                <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                  {node.asset}
                </span>
                <span className="vw-mono">{VIDEO_NODE_KIND_META[node.kind].label}</span>
              </div>

              {(selected || hoveredNodeId === node.id) && (
                <button
                  type="button"
                  className="vw-port"
                  style={{ left: node.w, top: node.h / 2 }}
                  title="拖拽建立派生或参考连线"
                  aria-label={`从 ${node.label} 拉出连线`}
                  onPointerDown={(e) => handlePortDown(e, node)}
                >
                  +
                </button>
              )}

              {selected && selectedNodeIds.length === 1 && (
                <>
                  {(['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w'] as const).map((dir) => {
                    const left = dir.includes('w') ? 0 : dir.includes('e') ? node.w : node.w / 2;
                    const top = dir.includes('n') ? 0 : dir.includes('s') ? node.h : node.h / 2;
                    return (
                      <div
                        key={dir}
                        className={`vw-handle is-${dir}`}
                        style={{ left, top }}
                        onPointerDown={(e) => handleResizeDown(e, node, dir)}
                      />
                    );
                  })}
                </>
              )}
            </div>
          );
        })}

        {/* Floating Selection Action Bar */}
        {singleSelectedNode && (
          <div
            className="vw-actbar"
            style={{
              left: singleSelectedNode.x + singleSelectedNode.w / 2,
              top: singleSelectedNode.y - 26,
            }}
            onPointerDown={(e) => e.stopPropagation()}
          >
            <button
              type="button"
              className="vw-btn vw-btn-primary"
              style={{ height: 24, padding: '0 8px', fontSize: 11 }}
              onClick={() => onOpenNode(singleSelectedNode)}
            >
              {singleSelectedNode.kind === 'composition' ? '进入导演台' : '打开编辑'}
            </button>
            <button
              type="button"
              className="vw-btn vw-btn-ghost"
              style={{ height: 24, fontSize: 11 }}
              onClick={(e: MouseEvent<HTMLButtonElement>) => {
                setNewCommentText('');
                setCommentComposerNode({
                  nodeId: singleSelectedNode.id,
                  anchor: { x: e.clientX, y: e.clientY + 12 },
                });
              }}
            >
              批注
            </button>
            <button
              type="button"
              className="vw-btn vw-btn-ghost"
              style={{ height: 24, fontSize: 11 }}
              onClick={onCreateGroup}
            >
              建组
            </button>
            <button
              type="button"
              className="vw-btn vw-btn-danger"
              style={{ height: 24, padding: '0 8px', fontSize: 11 }}
              onClick={onDeleteSelected}
            >
              移除
            </button>
          </div>
        )}

        {/* Comment / Annotation Pins */}
        <CanvasAnnotations
          comments={doc.comments}
          nodes={doc.nodes}
          activeCommentId={activeCommentId}
          popoverAnchor={commentAnchor}
          onSelectComment={(id, anchor) => {
            setActiveCommentId(id);
            if (anchor) setCommentAnchor(anchor);
          }}
          onReply={onReplyComment}
          onToggleResolve={onToggleResolveComment}
        />
      </div>

      {/* Marquee Selection Box */}
      {marquee && (
        <div
          className="vw-marquee"
          style={{
            left: marquee.x,
            top: marquee.y,
            width: marquee.w,
            height: marquee.h,
          }}
        />
      )}

      {/* Toast Feedback */}
      {toast && <div className="vw-toast">{toast}</div>}

      {/* Bottom Canvas HUD */}
      <div className="vw-canvas-hud-bottom" onPointerDown={(e) => e.stopPropagation()}>
        <button
          type="button"
          className="vw-iconbtn"
          style={{ width: 26, height: 24 }}
          disabled={undoCount === 0}
          title="撤销上一步画布操作"
          aria-label="撤销"
          onClick={onUndo}
        >
          ↶
        </button>
        <button
          type="button"
          className="vw-iconbtn"
          style={{ width: 26, height: 24 }}
          disabled={redoCount === 0}
          title="重做画布操作"
          aria-label="重做"
          onClick={onRedo}
        >
          ↷
        </button>
        <span aria-hidden="true" style={{ width: 1, height: 14, background: 'var(--vw-line)' }} />
        <button
          type="button"
          className="vw-iconbtn"
          style={{ width: 26, height: 24 }}
          title="缩小画布"
          aria-label="缩小画布"
          onClick={() => onViewportChange({ ...vp, k: clampZoom(vp.k * 0.85) })}
        >
          <ZoomOutIcon size={13} />
        </button>
        <button
          type="button"
          className="vw-btn vw-btn-ghost vw-mono"
          style={{ height: 24, padding: '0 6px', fontSize: 11 }}
          title="重置缩放至 100%"
          onClick={() => onViewportChange({ ...vp, k: 1 })}
        >
          {Math.round(vp.k * 100)}%
        </button>
        <button
          type="button"
          className="vw-iconbtn"
          style={{ width: 26, height: 24 }}
          title="放大画布"
          aria-label="放大画布"
          onClick={() => onViewportChange({ ...vp, k: clampZoom(vp.k * 1.15) })}
        >
          <ZoomInIcon size={13} />
        </button>
        <button
          type="button"
          className="vw-btn vw-btn-ghost"
          style={{ height: 24, fontSize: 11 }}
          onClick={fitToScreen}
        >
          全览适应
        </button>
        <button
          type="button"
          className="vw-btn vw-btn-ghost"
          style={{ height: 24, fontSize: 11 }}
          onClick={() =>
            setGridMode((m) => (m === 'full' ? 'fade' : m === 'fade' ? 'off' : 'full'))
          }
        >
          网格：{gridMode === 'full' ? '标准' : gridMode === 'fade' ? '弱化' : '隐藏'}
        </button>
        {selectedNodeIds.length > 1 && (
          <button
            type="button"
            className="vw-btn vw-btn-primary"
            style={{ height: 24, fontSize: 11 }}
            onClick={onCreateGroup}
          >
            合并分组（{selectedNodeIds.length}）
          </button>
        )}
      </div>

      {/* Edge Context Popover */}
      <PortalPopover
        open={Boolean(edgeMenu)}
        anchor={edgeMenu?.anchor ?? null}
        width={220}
        onClose={() => setEdgeMenu(null)}
      >
        {edgeMenu && (
          <div style={{ padding: 6, display: 'flex', flexDirection: 'column', gap: 4 }}>
            <div style={{ fontSize: 11, color: 'var(--vw-text-3)', padding: '2px 6px' }}>
              调整关系连线类型
            </div>
            {(['derive', 'reference', 'depend'] as const).map((kind) => (
              <button
                key={kind}
                type="button"
                className={`vw-menu-item${edgeMenu.edge.kind === kind ? ' is-selected' : ''}`}
                onClick={() => {
                  onUpdateEdge(edgeMenu.edge.id, { kind });
                  setEdgeMenu(null);
                }}
              >
                <span>{EDGE_KIND_LABELS[kind]}关系</span>
              </button>
            ))}
            <button
              type="button"
              className="vw-menu-item is-danger"
              onClick={() => {
                onRemoveEdge(edgeMenu.edge.id);
                setEdgeMenu(null);
              }}
            >
              删除连线
            </button>
          </div>
        )}
      </PortalPopover>

      {/* New Comment Popover */}
      <PortalPopover
        open={Boolean(commentComposerNode)}
        anchor={commentComposerNode?.anchor ?? null}
        width={268}
        onClose={() => setCommentComposerNode(null)}
      >
        {commentComposerNode && (
          <div style={{ padding: 8, display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ fontSize: 12, fontWeight: 600 }}>添加卡片审片批注</div>
            <textarea
              className="vw-textarea"
              rows={2}
              autoFocus
              value={newCommentText}
              placeholder="输入修改意见，导出前会自动核对…"
              onChange={(e) => setNewCommentText(e.target.value)}
            />
            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 6 }}>
              <button
                type="button"
                className="vw-btn vw-btn-ghost"
                onClick={() => setCommentComposerNode(null)}
              >
                取消
              </button>
              <button
                type="button"
                className="vw-btn vw-btn-primary"
                disabled={!newCommentText.trim()}
                onClick={() => {
                  onAddComment({
                    targetId: commentComposerNode.nodeId,
                    text: newCommentText,
                  });
                  setCommentComposerNode(null);
                }}
              >
                保存批注
              </button>
            </div>
          </div>
        )}
      </PortalPopover>
    </div>
  );
}
