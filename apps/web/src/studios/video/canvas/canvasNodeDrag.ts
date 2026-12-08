import type { PointerEvent, MutableRefObject } from 'react';
import type { CanvasNode, VideoCanvasViewport } from '../../../contracts/video-studio.ts';
import {
  computeEdgeAutoPan, computeNodeDragPreview, createUnifiedRafLoop, EMPTY_LIVE_NODE_OFFSETS,
  formatNodeDragTransform, type LiveNodePreviewOffset,
} from './canvasGestureGeometry.ts';
import type { UseCanvasGesturesParams } from './useCanvasGestures.ts';

type NodeDragOptions = Pick<UseCanvasGesturesParams,
  'stageRef' | 'doc' | 'selectedNodeIds' | 'onSelectNodes' | 'onMoveNodes' | 'onLiveNodeOffsets' | 'selectedEdgeId' | 'onSelectEdge'
> & {
  latestVpRef: MutableRefObject<VideoCanvasViewport>;
  activeGestureCleanupRef: MutableRefObject<(() => void) | null>;
  clientToWorld: (x: number, y: number) => { x: number; y: number };
  commitViewportImmediate: (vp: VideoCanvasViewport) => void;
  setActiveGesture: (gesture: 'move' | null) => void;
  setGuides: (guides: { v: number[]; h: number[] }) => void;
};

export function beginNodeDrag(e: PointerEvent<HTMLDivElement>, node: CanvasNode, {
  stageRef, doc, selectedNodeIds, selectedEdgeId, onSelectEdge, onSelectNodes, onMoveNodes, onLiveNodeOffsets, latestVpRef,
  activeGestureCleanupRef, clientToWorld, commitViewportImmediate, setActiveGesture, setGuides,
}: NodeDragOptions) {
  e.stopPropagation();
  activeGestureCleanupRef.current?.();
  const pointerId = e.pointerId;

  const activeIds = selectedNodeIds.includes(node.id)
    ? selectedNodeIds
    : e.shiftKey
      ? [...selectedNodeIds, node.id]
      : [node.id];

  const selectionChanged = !selectedNodeIds.includes(node.id);
  if (selectionChanged) onSelectNodes(activeIds);

  const startWorld = clientToWorld(e.clientX, e.clientY);
  const origins = new Map<string, { x: number; y: number }>();
  for (const n of doc.nodes) {
    if (activeIds.includes(n.id)) origins.set(n.id, { x: n.x, y: n.y });
  }
  const otherNodes = doc.nodes.filter((n) => !activeIds.includes(n.id));
  const dragTargets = new Map<string, HTMLElement>();
  if (stageRef.current) {
    for (const id of activeIds) {
      const safeId = typeof CSS !== 'undefined' && typeof CSS.escape === 'function' ? CSS.escape(id) : id;
      const el = stageRef.current.querySelector<HTMLElement>(`[data-node-id="${safeId}"]`);
      if (el) dragTargets.set(id, el);
    }
  }
  let moved = false;
  let cancelled = false;
  let lastClientX = e.clientX;
  let lastClientY = e.clientY;
  let lastAltKey = e.altKey;
  let hasPendingMove = false;
  let latestPositions: Record<string, { x: number; y: number }> | null = null;
  let lastGuidesKey = '|';

  const applyMove = (clientX: number, clientY: number, altKey: boolean) => {
    const cur = clientToWorld(clientX, clientY);
    const rawDx = cur.x - startWorld.x;
    const rawDy = cur.y - startWorld.y;
    if (Math.abs(rawDx) < 2 && Math.abs(rawDy) < 2 && !moved) return;
    if (!moved) setActiveGesture('move');
    moved = true;

    const preview = computeNodeDragPreview({
      origins,
      primaryId: node.id,
      primarySize: { w: node.w, h: node.h },
      otherNodes,
      rawDx,
      rawDy,
      zoomK: latestVpRef.current.k,
      altKey,
    });
    latestPositions = preview.positions;

    const guidesKey = `${preview.vGuides.join(',')}|${preview.hGuides.join(',')}`;
    if (guidesKey !== lastGuidesKey) {
      lastGuidesKey = guidesKey;
      setGuides({ v: preview.vGuides, h: preview.hGuides });
    }

    const transformValue = formatNodeDragTransform(preview.dx, preview.dy);
    for (const el of dragTargets.values()) {
      el.classList.add('is-dragging');
      el.style.transform = transformValue;
    }
    if (onLiveNodeOffsets) {
      const liveOffsets = new Map<string, LiveNodePreviewOffset>();
      for (const id of origins.keys()) {
        liveOffsets.set(id, { dx: preview.dx, dy: preview.dy });
      }
      onLiveNodeOffsets(liveOffsets);
    }
  };

  const rafLoop = createUnifiedRafLoop(() => {
    const stageRect = stageRef.current?.getBoundingClientRect();
    let autoPanning = false;
    if (stageRect && moved) {
      const { panX, panY } = computeEdgeAutoPan(lastClientX, lastClientY, stageRect);
      if (panX !== 0 || panY !== 0) {
        const curVp = latestVpRef.current;
        commitViewportImmediate({ ...curVp, x: curVp.x + panX, y: curVp.y + panY });
        hasPendingMove = true;
        autoPanning = true;
      }
    }
    if (hasPendingMove) {
      hasPendingMove = false;
      applyMove(lastClientX, lastClientY, lastAltKey);
    }
    if (!autoPanning && stageRect && moved) {
      const { panX, panY } = computeEdgeAutoPan(lastClientX, lastClientY, stageRect);
      autoPanning = panX !== 0 || panY !== 0;
    }
    return autoPanning;
  });

  const onMove = (ev: globalThis.PointerEvent) => {
    if (cancelled || ev.pointerId !== pointerId) return;
    lastClientX = ev.clientX;
    lastClientY = ev.clientY;
    lastAltKey = ev.altKey;
    hasPendingMove = true;
    rafLoop.schedule();
  };

  const teardown = () => {
    rafLoop.cancel();
    window.removeEventListener('pointermove', onMove);
    window.removeEventListener('pointerup', onUp);
    window.removeEventListener('pointercancel', onCancel);
    window.removeEventListener('blur', onCancel);
    for (const el of dragTargets.values()) {
      el.style.transform = '';
      el.classList.remove('is-dragging');
    }
    onLiveNodeOffsets?.(EMPTY_LIVE_NODE_OFFSETS);
    if (lastGuidesKey !== '|') {
      lastGuidesKey = '|';
      setGuides({ v: [], h: [] });
    }
    setActiveGesture(null);
    if (activeGestureCleanupRef.current === onCancel) activeGestureCleanupRef.current = null;
  };

  const onCancel = () => {
    cancelled = true;
    if (selectionChanged) {
      onSelectNodes(selectedNodeIds);
      if (selectedEdgeId) onSelectEdge(selectedEdgeId);
    }
    latestPositions = null;
    teardown();
  };
  const onUp = (ev: globalThis.PointerEvent) => {
    if (cancelled || ev.pointerId !== pointerId) return;
    if (hasPendingMove) {
      hasPendingMove = false;
      applyMove(ev.clientX, ev.clientY, ev.altKey);
    }
    const committed = moved ? latestPositions : null;
    latestPositions = null;
    teardown();
    if (committed) {
      onMoveNodes(committed, true);
    }
  };
  activeGestureCleanupRef.current = onCancel;
  window.addEventListener('pointermove', onMove);
  window.addEventListener('pointerup', onUp);
  window.addEventListener('pointercancel', onCancel);
  window.addEventListener('blur', onCancel);

}
