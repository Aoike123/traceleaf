import {
  useCallback,
  useEffect,
  useState,
  type DragEvent,
  type PointerEvent,
  type RefObject,
  type WheelEvent,
} from 'react';
import type {
  CanvasNode,
  EdgeKind,
  VideoCanvasDocument,
  VideoCanvasViewport,
  VideoNodeKind,
} from '../../../contracts/video-studio.ts';
import type { DraftLinkLine } from './CanvasEdges.tsx';

export type HandleDir = 'nw' | 'ne' | 'sw' | 'se' | 'n' | 's' | 'e' | 'w';

export function clampZoom(k: number) {
  return Math.max(0.25, Math.min(2, Number(k.toFixed(3))));
}

export interface UseCanvasGesturesParams {
  stageRef: RefObject<HTMLDivElement | null>;
  doc: VideoCanvasDocument;
  selectedNodeIds: string[];
  onSelectNodes: (ids: string[]) => void;
  onSelectEdge: (id: string | null) => void;
  onViewportChange: (vp: VideoCanvasViewport) => void;
  onMoveNodes: (positions: Record<string, { x: number; y: number }>, recordUndo?: boolean) => void;
  onResizeNode: (id: string, rect: { x: number; y: number; w: number; h: number }, recordUndo?: boolean) => void;
  onDropAsset: (asset: { asset: string; label: string; kind?: VideoNodeKind; x: number; y: number }) => void;
  onDeleteSelected: () => void;
  onAddEdge: (from: string, to: string, kind: EdgeKind) => void;
  onUndo: () => void;
  onRedo: () => void;
  onStageCleared?: () => void;
}

export function useCanvasGestures({
  stageRef,
  doc,
  selectedNodeIds,
  onSelectNodes,
  onSelectEdge,
  onViewportChange,
  onMoveNodes,
  onResizeNode,
  onDropAsset,
  onDeleteSelected,
  onAddEdge,
  onUndo,
  onRedo,
  onStageCleared,
}: UseCanvasGesturesParams) {
  const [spaceDown, setSpaceDown] = useState(false);
  const [dropActive, setDropActive] = useState(false);
  const [marquee, setMarquee] = useState<{ x: number; y: number; w: number; h: number } | null>(null);
  const [guides, setGuides] = useState<{ v: number[]; h: number[] }>({ v: [], h: [] });
  const [draftLink, setDraftLink] = useState<DraftLinkLine | null>(null);

  const vp = doc.viewport;

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const isInput =
        target &&
        (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable);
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
    [stageRef, vp],
  );

  const handleWheel = (e: WheelEvent<HTMLDivElement>) => {
    e.preventDefault();
    const rect = stageRef.current?.getBoundingClientRect();
    if (!rect) return;
    if (e.ctrlKey || e.metaKey || (Math.abs(e.deltaY) > 0 && e.deltaX === 0 && !e.shiftKey)) {
      const factor = e.deltaY < 0 ? 1.09 : 0.91;
      const nextK = clampZoom(vp.k * factor);
      const px = e.clientX - rect.left;
      const py = e.clientY - rect.top;
      const worldX = (px - vp.x) / vp.k;
      const worldY = (py - vp.y) / vp.k;
      onViewportChange({ k: nextK, x: px - worldX * nextK, y: py - worldY * nextK });
    } else {
      onViewportChange({ ...vp, x: vp.x - e.deltaX, y: vp.y - e.deltaY });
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
    onViewportChange({ k, x: el.clientWidth / 2 - cx * k, y: el.clientHeight / 2 - cy * k });
  }, [doc.nodes, onViewportChange, stageRef]);

  const handleStagePointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button === 1 || (e.button === 0 && spaceDown)) {
      e.preventDefault();
      const startX = e.clientX;
      const startY = e.clientY;
      const origX = vp.x;
      const origY = vp.y;
      const onMove = (ev: globalThis.PointerEvent) => {
        onViewportChange({ ...vp, x: origX + (ev.clientX - startX), y: origY + (ev.clientY - startY) });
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
    onStageCleared?.();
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
      if (width > 6 || height > 6) setMarquee({ x: left, y: top, w: width, h: height });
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

  const handleNodePointerDown = (e: PointerEvent<HTMLDivElement>, node: CanvasNode) => {
    if (e.button !== 0 || spaceDown) return;
    e.stopPropagation();

    const activeIds = selectedNodeIds.includes(node.id)
      ? selectedNodeIds
      : e.shiftKey
        ? [...selectedNodeIds, node.id]
        : [node.id];

    if (!selectedNodeIds.includes(node.id) || e.shiftKey) onSelectNodes(activeIds);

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
      onResizeNode(node.id, { x: Math.round(x), y: Math.round(y), w: Math.round(w), h: Math.round(h) }, !recorded);
      recorded = true;
    };
    const onUp = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  };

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
      if (hit) onAddEdge(fromNode.id, hit.id, 'derive');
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

  return {
    spaceDown,
    dropActive,
    setDropActive,
    marquee,
    guides,
    draftLink,
    clientToWorld,
    handleWheel,
    fitToScreen,
    handleStagePointerDown,
    handleNodePointerDown,
    handleResizeDown,
    handlePortDown,
    handleDrop,
  };
}
