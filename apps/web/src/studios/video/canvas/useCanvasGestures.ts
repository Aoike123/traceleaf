import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type DragEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent,
  type RefObject,
} from 'react';
import type {
  CanvasNode,
  EdgeKind,
  VideoCanvasDocument,
  VideoCanvasViewport,
  VideoNodeKind,
} from '../../../contracts/video-studio.ts';
import type { DraftLinkLine } from './CanvasEdges.tsx';
import { beginNodeDrag } from './canvasNodeDrag.ts';
import { useCanvasCamera } from './useCanvasCamera.ts';
import {
  applyMarqueeDomTransforms, computeEdgeAutoPan, createCanvasResizeSession, createUnifiedRafLoop,
  MARQUEE_THRESHOLD_PX, type CanvasToolMode, type HandleDir, type LiveNodePreviewOffset, type MarqueeDomRefs,
} from './canvasGestureGeometry.ts';

export * from './canvasGestureGeometry.ts';
export { cameraPresentation, createCameraMotion } from './useCanvasCamera.ts';
export * from '../director/directorGestureSessions.ts';

export interface UseCanvasGesturesParams {
  stageRef: RefObject<HTMLDivElement | null>;
  camRef?: RefObject<HTMLDivElement | null>;
  marqueeRefs?: RefObject<MarqueeDomRefs | null>;
  doc: VideoCanvasDocument;
  selectedNodeIds: string[];
  selectedEdgeId: string | null;
  onSelectNodes: (ids: string[]) => void;
  onSelectEdge: (id: string | null) => void;
  onViewportChange: (vp: VideoCanvasViewport) => void;
  onMoveNodes: (positions: Record<string, { x: number; y: number }>, recordUndo?: boolean) => void;
  onResizeNode: (id: string, rect: { x: number; y: number; w: number; h: number }, recordUndo?: boolean) => void;
  onLiveNodeOffsets?: (offsets: ReadonlyMap<string, LiveNodePreviewOffset>) => void;
  onDropAsset: (asset: { asset: string; label: string; kind?: VideoNodeKind; x: number; y: number }) => void;
  onDeleteSelected: () => void;
  onCreateGroup?: () => void;
  onAddEdge: (from: string, to: string, kind: EdgeKind) => void;
  onUndo: () => void;
  onRedo: () => void;
  onPortClick?: (fromNode: CanvasNode) => void;
  onStageCleared?: () => void;
}

export function useCanvasGestures({
  stageRef,
  camRef,
  marqueeRefs,
  doc,
  selectedNodeIds,
  selectedEdgeId,
  onSelectNodes,
  onSelectEdge,
  onViewportChange,
  onMoveNodes,
  onResizeNode,
  onLiveNodeOffsets,
  onDropAsset,
  onDeleteSelected,
  onCreateGroup,
  onAddEdge,
  onUndo,
  onRedo,
  onPortClick,
  onStageCleared,
}: UseCanvasGesturesParams) {
  const [spaceDown, setSpaceDown] = useState(false);
  const [activeTool, setActiveTool] = useState<CanvasToolMode>('select');
  const [activeGesture, setActiveGesture] = useState<'pan' | 'marquee' | 'move' | 'resize' | 'link' | null>(null);
  const [dropActive, setDropActive] = useState(false);
  const [marqueeActive, setMarqueeActive] = useState(false);
  const [guides, setGuides] = useState<{ v: number[]; h: number[] }>({ v: [], h: [] });
  const [draftLink, setDraftLink] = useState<DraftLinkLine | null>(null);
  const activeGestureCleanupRef = useRef<(() => void) | null>(null);

  const {
    camera, isCameraMoving, latestVpRef, displayedRef, clientToWorld, cancelFitAnimation,
    motion, previewCamera, commitViewportImmediate, handleWheel, zoomAtCenter, fitToScreen,
  } = useCanvasCamera(doc.viewport, doc.nodes, stageRef, camRef, onViewportChange, activeGesture === 'pan');

  useEffect(() => () => activeGestureCleanupRef.current?.(), []);

  const cancelActiveGesture = useCallback(() => {
    const cancel = activeGestureCleanupRef.current;
    if (!cancel) return false;
    cancel();
    setActiveGesture(null);
    setMarqueeActive(false);
    applyMarqueeDomTransforms(marqueeRefs?.current, null);
    setDraftLink(null);
    setGuides({ v: [], h: [] });
    return true;
  }, [marqueeRefs]);

  const resetTool = useCallback(() => {
    setSpaceDown(false);
    setActiveTool('select');
  }, []);

  const handleStageKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
      const stageEl = stageRef.current;
      if (!stageEl || !stageEl.contains(document.activeElement)) return;
      if (
        document.querySelector(
          '.cmd-palette, .plugin-overlay-layer, .vw-modal-scrim, .vw-floating-editor, .vw-right-sheet',
        )
      ) {
        return;
      }
      const target = e.target as HTMLElement | null;
      const isInput =
        target &&
        (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable);
      if (isInput || target?.closest?.('.vw-context-menu, .vw-pop')) return;

      const focusedNodeEl = target?.closest?.('.vw-node') as HTMLElement | null;
      const focusedNodeId = focusedNodeEl?.getAttribute('data-node-id') ?? null;
      const targetIsChildWidget = Boolean(focusedNodeEl && target !== focusedNodeEl);
      const selectionMatchesFocus =
        target === stageEl ||
        (focusedNodeId !== null && !targetIsChildWidget && selectedNodeIds.includes(focusedNodeId));

      if (e.code === 'Space' && !target?.closest?.('button, [role="button"], a[href], .vw-node')) {
        setSpaceDown(true);
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'z') {
        e.preventDefault();
        if (e.shiftKey) onRedo();
        else onUndo();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a') {
        e.preventDefault();
        onSelectNodes(doc.nodes.map((n) => n.id));
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'g' && selectedNodeIds.length > 0) {
        e.preventDefault();
        onCreateGroup?.();
      } else if (
        (e.key === 'Delete' || e.key === 'Backspace') &&
        selectedNodeIds.length > 0 &&
        selectionMatchesFocus
      ) {
        e.preventDefault();
        onDeleteSelected();
      } else if (
        selectedNodeIds.length > 0 &&
        selectionMatchesFocus &&
        (e.key === 'ArrowLeft' || e.key === 'ArrowRight' || e.key === 'ArrowUp' || e.key === 'ArrowDown')
      ) {
        e.preventDefault();
        const step = e.shiftKey ? 10 : 1;
        const dx = e.key === 'ArrowLeft' ? -step : e.key === 'ArrowRight' ? step : 0;
        const dy = e.key === 'ArrowUp' ? -step : e.key === 'ArrowDown' ? step : 0;
        const nextPos: Record<string, { x: number; y: number }> = {};
        for (const n of doc.nodes) {
          if (selectedNodeIds.includes(n.id)) {
            nextPos[n.id] = { x: Math.round(n.x + dx), y: Math.round(n.y + dy) };
          }
        }
        if (Object.keys(nextPos).length > 0) onMoveNodes(nextPos, true);
      }
    },
    [doc.nodes, onCreateGroup, onDeleteSelected, onMoveNodes, onRedo, onSelectNodes, onUndo, selectedNodeIds, stageRef],
  );

  const handleStageKeyUp = useCallback((e: ReactKeyboardEvent<HTMLDivElement>) => {
    if (e.code === 'Space') setSpaceDown(false);
  }, []);

  const handleStageBlur = useCallback(() => {
    setSpaceDown(false);
  }, []);

  const handleStagePointerDown = (e: PointerEvent<HTMLDivElement>) => {
    cancelFitAnimation();
    if (!(e.target instanceof Element && e.target.closest('button, input, textarea, select, [tabindex]'))) {
      stageRef.current?.focus({ preventScroll: true });
    }
    const pointerId = e.pointerId;
    if (e.button === 1 || (e.button === 0 && (spaceDown || activeTool === 'pan'))) {
      e.preventDefault();
      activeGestureCleanupRef.current?.();
      setActiveGesture('pan');
      motion.begin();
      const startX = e.clientX;
      const startY = e.clientY;
      const origX = latestVpRef.current.x;
      const origY = latestVpRef.current.y;
      const origK = latestVpRef.current.k;
      let panRafId: number | null = null;
      let pendingPanVp: VideoCanvasViewport | null = null;
      let panCancelled = false;

      const onMove = (ev: globalThis.PointerEvent) => {
        if (panCancelled || ev.pointerId !== pointerId) return;
        pendingPanVp = {
          k: origK,
          x: origX + (ev.clientX - startX),
          y: origY + (ev.clientY - startY),
        };
        if (panRafId === null) {
          panRafId = requestAnimationFrame(() => {
            panRafId = null;
            if (!panCancelled && pendingPanVp) {
              const queued = pendingPanVp;
              pendingPanVp = null;
              previewCamera(queued);
            }
          });
        }
      };
      const cleanup = (restoreOrig: boolean) => {
        if (panRafId !== null) {
          cancelAnimationFrame(panRafId);
          panRafId = null;
        }
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onUp);
        window.removeEventListener('pointercancel', onCancel);
        window.removeEventListener('blur', onCancel);
        if (restoreOrig) {
          const origVp = { k: origK, x: origX, y: origY };
          commitViewportImmediate(origVp);
        } else {
          commitViewportImmediate(pendingPanVp ?? latestVpRef.current);
        }
        setActiveGesture(null);
        if (activeGestureCleanupRef.current === onCancel) activeGestureCleanupRef.current = null;
      };
      const onUp = (ev: globalThis.PointerEvent) => {
        if (panCancelled || ev.pointerId !== pointerId) return;
        cleanup(false);
      };
      const onCancel = () => {
        if (panCancelled) return;
        panCancelled = true;
        cleanup(true);
      };
      activeGestureCleanupRef.current = onCancel;
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onUp);
      window.addEventListener('pointercancel', onCancel);
      window.addEventListener('blur', onCancel);
      return;
    }

    if (e.button !== 0) return;
    activeGestureCleanupRef.current?.();
    onStageCleared?.();
    const initialSelected = e.shiftKey ? [...selectedNodeIds] : [];

    const rect = stageRef.current?.getBoundingClientRect();
    if (!rect) return;
    const startClientX = e.clientX;
    const startClientY = e.clientY;
    const startWorld = clientToWorld(startClientX, startClientY);
    let lastClientX = e.clientX;
    let lastClientY = e.clientY;
    let hasPendingMove = false;
    let isMarqueeRunning = false;
    let marqueeCancelled = false;

    const updateMarquee = (clientX: number, clientY: number) => {
      const stageRect = stageRef.current?.getBoundingClientRect() ?? rect;
      const curVp = displayedRef.current;
      const startStageX = startWorld.x * curVp.k + curVp.x;
      const startStageY = startWorld.y * curVp.k + curVp.y;
      const curStageX = clientX - stageRect.left;
      const curStageY = clientY - stageRect.top;
      const width = Math.abs(curStageX - startStageX);
      const height = Math.abs(curStageY - startStageY);
      if (isMarqueeRunning || width >= MARQUEE_THRESHOLD_PX || height >= MARQUEE_THRESHOLD_PX) {
        if (!isMarqueeRunning) {
          setActiveGesture('marquee');
          setMarqueeActive(true);
        }
        isMarqueeRunning = true;
        applyMarqueeDomTransforms(marqueeRefs?.current, {
          x: Math.min(startStageX, curStageX),
          y: Math.min(startStageY, curStageY),
          w: width,
          h: height,
        });
      }
    };

    const rafLoop = createUnifiedRafLoop(() => {
      const stageRect = stageRef.current?.getBoundingClientRect();
      let autoPanning = false;
      if (stageRect && isMarqueeRunning) {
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
        updateMarquee(lastClientX, lastClientY);
      }
      if (!autoPanning && stageRect && isMarqueeRunning) {
        const { panX, panY } = computeEdgeAutoPan(lastClientX, lastClientY, stageRect);
        autoPanning = panX !== 0 || panY !== 0;
      }
      return autoPanning;
    });

    const onMove = (ev: globalThis.PointerEvent) => {
      if (marqueeCancelled || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      lastClientY = ev.clientY;
      hasPendingMove = true;
      rafLoop.schedule();
    };

    const teardown = () => {
      rafLoop.cancel();
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      applyMarqueeDomTransforms(marqueeRefs?.current, null);
      setMarqueeActive(false);
      setActiveGesture(null);
      if (activeGestureCleanupRef.current === onCancel) activeGestureCleanupRef.current = null;
    };

    const onCancel = () => {
      if (marqueeCancelled) return;
      marqueeCancelled = true;
      teardown();
    };

    const onUp = (ev: globalThis.PointerEvent) => {
      if (marqueeCancelled || ev.pointerId !== pointerId) return;
      if (hasPendingMove) {
        hasPendingMove = false;
        updateMarquee(ev.clientX, ev.clientY);
      }
      const didMarquee = isMarqueeRunning;
      teardown();
      onSelectEdge(null);
      if (!didMarquee && !ev.shiftKey) onSelectNodes([]);
      if (didMarquee) {
        const endWorld = clientToWorld(ev.clientX, ev.clientY);
        const w1 = { x: Math.min(startWorld.x, endWorld.x), y: Math.min(startWorld.y, endWorld.y) };
        const w2 = { x: Math.max(startWorld.x, endWorld.x), y: Math.max(startWorld.y, endWorld.y) };
        const hitIds = doc.nodes
          .filter((n) => n.x + n.w >= w1.x && n.x <= w2.x && n.y + n.h >= w1.y && n.y <= w2.y)
          .map((n) => n.id);
        onSelectNodes(
          ev.shiftKey || initialSelected.length > 0
            ? Array.from(new Set([...initialSelected, ...hitIds]))
            : hitIds,
        );
      }
    };

    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  const handleNodePointerDown = (e: PointerEvent<HTMLDivElement>, node: CanvasNode) => {
    cancelFitAnimation();
    if (e.button !== 0 || spaceDown || activeTool === 'pan') return;
    beginNodeDrag(e, node, {
      stageRef, doc, selectedNodeIds, selectedEdgeId, onSelectEdge, onSelectNodes, onMoveNodes, onLiveNodeOffsets, latestVpRef,
      activeGestureCleanupRef, clientToWorld, commitViewportImmediate, setActiveGesture, setGuides,
    });
  };

  const handleResizeDown = (e: PointerEvent<HTMLDivElement>, node: CanvasNode, dir: HandleDir) => {
    cancelFitAnimation();
    e.stopPropagation();
    e.preventDefault();
    activeGestureCleanupRef.current?.();
    setActiveGesture('resize');
    const pointerId = e.pointerId;
    const start = clientToWorld(e.clientX, e.clientY);
    const orig = { x: node.x, y: node.y, w: node.w, h: node.h };
    const safeId = typeof CSS !== 'undefined' && typeof CSS.escape === 'function' ? CSS.escape(node.id) : node.id;
    const nodeEl = stageRef.current?.querySelector<HTMLElement>(`[data-node-id="${safeId}"]`) ?? null;

    const cleanupListeners = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      setActiveGesture(null);
      if (activeGestureCleanupRef.current === onCancel) activeGestureCleanupRef.current = null;
    };

    const session = createCanvasResizeSession({
      nodeId: node.id,
      orig,
      dir,
      pointerId,
      startWorld: start,
      clientToWorld,
      nodeEl,
      onLiveNodeOffsets,
      onCommit: (id, nextRect) => onResizeNode(id, nextRect, true),
      onCleanup: cleanupListeners,
    });

    const onMove = (ev: globalThis.PointerEvent) => session.onMove(ev);
    const onCancel = () => session.onCancel();
    const onUp = (ev: globalThis.PointerEvent) => session.onUp(ev);

    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  const handlePortDown = (e: PointerEvent<HTMLButtonElement>, fromNode: CanvasNode) => {
    cancelFitAnimation();
    e.stopPropagation();
    activeGestureCleanupRef.current?.();
    setActiveGesture('link');
    const pointerId = e.pointerId;
    const startClientX = e.clientX;
    const startClientY = e.clientY;
    let lastClientX = e.clientX;
    let lastClientY = e.clientY;
    let hasPendingMove = false;
    let dragMoved = false;

    const updateDraft = (clientX: number, clientY: number) => {
      if (Math.hypot(clientX - startClientX, clientY - startClientY) >= 5) {
        dragMoved = true;
      }
      if (!dragMoved) return;
      const w = clientToWorld(clientX, clientY);
      setDraftLink({ fromNodeId: fromNode.id, toX: w.x, toY: w.y });
    };

    const rafLoop = createUnifiedRafLoop(() => {
      const stageRect = stageRef.current?.getBoundingClientRect();
      let autoPanning = false;
      if (stageRect) {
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
        updateDraft(lastClientX, lastClientY);
      }
      return autoPanning;
    });

    const onMove = (ev: globalThis.PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      lastClientY = ev.clientY;
      hasPendingMove = true;
      rafLoop.schedule();
    };

    const teardown = () => {
      rafLoop.cancel();
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      setActiveGesture(null);
      if (activeGestureCleanupRef.current === onCancel) activeGestureCleanupRef.current = null;
    };

    const onCancel = () => {
      teardown();
      setDraftLink(null);
    };

    const onUp = (ev: globalThis.PointerEvent) => {
      if (ev.pointerId !== pointerId) return;
      teardown();
      if (!dragMoved && Math.hypot(ev.clientX - startClientX, ev.clientY - startClientY) < 5) {
        setDraftLink(null);
        onPortClick?.(fromNode);
        return;
      }
      const w = clientToWorld(ev.clientX, ev.clientY);
      const hit = doc.nodes.find(
        (n) => n.id !== fromNode.id && w.x >= n.x && w.x <= n.x + n.w && w.y >= n.y && w.y <= n.y + n.h,
      );
      if (hit) onAddEdge(fromNode.id, hit.id, 'derive');
      setDraftLink(null);
    };

    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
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
    camera,
    isCameraMoving,
    spaceDown,
    activeTool,
    activeGesture,
    setActiveTool,
    cancelActiveGesture,
    resetTool,
    dropActive,
    setDropActive,
    marqueeActive,
    guides,
    draftLink,
    clientToWorld,
    handleStageKeyDown,
    handleStageKeyUp,
    handleStageBlur,
    handleWheel,
    zoomAtCenter,
    fitToScreen,
    handleStagePointerDown,
    handleNodePointerDown,
    handleResizeDown,
    handlePortDown,
    handleDrop,
  };
}
