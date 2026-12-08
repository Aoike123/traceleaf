import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type DragEvent,
  type KeyboardEvent as ReactKeyboardEvent,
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
export interface LiveNodePreviewOffset {
  dx: number;
  dy: number;
  dw?: number;
  dh?: number;
}

export function applyNodePreviewOffset<T extends { x: number; y: number; w: number; h: number }>(
  node: T,
  offset?: LiveNodePreviewOffset | null,
): T {
  if (!offset) return node;
  if (offset.dx === 0 && offset.dy === 0 && (offset.dw ?? 0) === 0 && (offset.dh ?? 0) === 0) {
    return node;
  }
  return {
    ...node,
    x: node.x + offset.dx,
    y: node.y + offset.dy,
    w: Math.max(1, node.w + (offset.dw ?? 0)),
    h: Math.max(1, node.h + (offset.dh ?? 0)),
  };
}

export function computeEdgePathPoints(
  from: { x: number; y: number; w: number; h: number },
  to: { x: number; y: number; w: number; h: number },
) {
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

export interface MonitorTransformSessionParams<TPatch> {
  pointerId: number;
  startX: number;
  startY: number;
  origSelTransform: string;
  origLayerTransform: string;
  selBoxEl: HTMLElement | null;
  layerEl: HTMLElement | null;
  computePreview: (clientX: number, clientY: number) => {
    selTransform: string;
    layerTransform: string;
    patch: TPatch;
  };
  onCommit: (patch: TPatch) => void;
  onCleanup?: () => void;
  raf?: (cb: () => void) => number;
  cancelRaf?: (id: number) => void;
}

export function createMonitorTransformSession<TPatch>(
  params: MonitorTransformSessionParams<TPatch>,
) {
  const {
    pointerId,
    startX,
    startY,
    origSelTransform,
    origLayerTransform,
    selBoxEl,
    layerEl,
    computePreview,
    onCommit,
    onCleanup,
    raf = (cb) => requestAnimationFrame(cb),
    cancelRaf = (id) => cancelAnimationFrame(id),
  } = params;

  let moved = false;
  let cancelled = false;
  let finished = false;
  let rafId: number | null = null;
  let lastClientX = startX;
  let lastClientY = startY;
  let latestPatch: TPatch | null = null;

  const stopPendingRaf = () => {
    if (rafId !== null) {
      cancelRaf(rafId);
      rafId = null;
    }
  };

  const applyPreview = (clientX: number, clientY: number) => {
    if (cancelled || finished) return;
    if (!moved && Math.abs(clientX - startX) < 1 && Math.abs(clientY - startY) < 1) return;
    moved = true;
    const preview = computePreview(clientX, clientY);
    latestPatch = preview.patch;
    if (selBoxEl) selBoxEl.style.transform = preview.selTransform;
    if (layerEl) layerEl.style.transform = preview.layerTransform;
  };

  return {
    onMove(ev: { pointerId: number; clientX: number; clientY: number }) {
      if (cancelled || finished || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      lastClientY = ev.clientY;
      if (rafId === null) {
        rafId = raf(() => {
          rafId = null;
          applyPreview(lastClientX, lastClientY);
        });
      }
    },
    onCancel() {
      if (cancelled || finished) return;
      cancelled = true;
      finished = true;
      stopPendingRaf();
      latestPatch = null;
      if (selBoxEl) selBoxEl.style.transform = origSelTransform;
      if (layerEl) layerEl.style.transform = origLayerTransform;
      onCleanup?.();
    },
    onUp(ev: { pointerId: number; clientX: number; clientY: number }) {
      if (cancelled || finished || ev.pointerId !== pointerId) return;
      finished = true;
      stopPendingRaf();
      applyPreview(ev.clientX, ev.clientY);
      const patch = moved ? latestPatch : null;
      latestPatch = null;
      onCleanup?.();
      if (patch !== null) {
        onCommit(patch);
      }
    },
    isCancelled: () => cancelled,
    hasMoved: () => moved,
  };
}

export interface ScrubGestureSessionParams {
  pointerId: number;
  origSec: number;
  initialClientX: number;
  computeSec: (clientX: number) => number | null;
  onPreviewSec?: (sec: number) => void;
  onSeek: (sec: number) => void;
  onRestore?: () => void;
  onCleanup?: () => void;
  raf?: (cb: () => void) => number;
  cancelRaf?: (id: number) => void;
}

export function createScrubGestureSession(params: ScrubGestureSessionParams) {
  const {
    pointerId,
    origSec,
    initialClientX,
    computeSec,
    onPreviewSec,
    onSeek,
    onRestore,
    onCleanup,
    raf = (cb) => requestAnimationFrame(cb),
    cancelRaf = (id) => cancelAnimationFrame(id),
  } = params;

  let cancelled = false;
  let finished = false;
  let rafId: number | null = null;
  let lastClientX = initialClientX;
  let hasMoved = false;

  const stopPendingRaf = () => {
    if (rafId !== null) {
      cancelRaf(rafId);
      rafId = null;
    }
  };

  const applySec = (clientX: number) => {
    if (cancelled || finished) return;
    const sec = computeSec(clientX);
    if (sec === null) return;
    onPreviewSec?.(sec);
    onSeek(sec);
  };

  applySec(initialClientX);

  return {
    onMove(ev: { pointerId: number; clientX: number }) {
      if (cancelled || finished || ev.pointerId !== pointerId) return;
      hasMoved = true;
      lastClientX = ev.clientX;
      if (rafId === null) {
        rafId = raf(() => {
          rafId = null;
          applySec(lastClientX);
        });
      }
    },
    onCancel() {
      if (cancelled || finished) return;
      cancelled = true;
      finished = true;
      stopPendingRaf();
      onRestore?.();
      onPreviewSec?.(origSec);
      onSeek(origSec);
      onCleanup?.();
    },
    onUp(ev: { pointerId: number; clientX: number }) {
      if (cancelled || finished || ev.pointerId !== pointerId) return;
      finished = true;
      const hadPending = rafId !== null || hasMoved;
      stopPendingRaf();
      if (hadPending) {
        applySec(ev.clientX);
      }
      onCleanup?.();
    },
    isCancelled: () => cancelled,
  };
}

export interface TimelineSplitSessionParams {
  pointerId: number;
  startY: number;
  origHeightPx: number;
  minHeightPx?: number;
  maxHeightPx?: number;
  handleEl: HTMLElement | null;
  onCommitHeight: (nextPx: number) => void;
  onCleanup?: () => void;
  raf?: (cb: () => void) => number;
  cancelRaf?: (id: number) => void;
}

export function createTimelineSplitSession(params: TimelineSplitSessionParams) {
  const {
    pointerId,
    startY,
    origHeightPx,
    minHeightPx = 150,
    maxHeightPx = 640,
    handleEl,
    onCommitHeight,
    onCleanup,
    raf = (cb) => requestAnimationFrame(cb),
    cancelRaf = (id) => cancelAnimationFrame(id),
  } = params;

  let cancelled = false;
  let finished = false;
  let rafId: number | null = null;
  let lastClientY = startY;
  let latestHeight = origHeightPx;

  const clampHeight = (h: number) =>
    Math.max(minHeightPx, Math.min(maxHeightPx, Math.round(h)));

  const stopPendingRaf = () => {
    if (rafId !== null) {
      cancelRaf(rafId);
      rafId = null;
    }
  };

  const clearPreview = () => {
    if (handleEl) {
      handleEl.style.transform = '';
      handleEl.classList.remove('is-dragging');
    }
  };

  const applyPreview = (clientY: number) => {
    if (cancelled || finished) return;
    latestHeight = clampHeight(origHeightPx - (clientY - startY));
    const dy = origHeightPx - latestHeight;
    if (handleEl) {
      handleEl.style.transform = `translate3d(0, ${dy}px, 0)`;
      handleEl.classList.add('is-dragging');
    }
  };

  return {
    onMove(ev: { pointerId: number; clientY: number }) {
      if (cancelled || finished || ev.pointerId !== pointerId) return;
      lastClientY = ev.clientY;
      if (rafId === null) {
        rafId = raf(() => {
          rafId = null;
          applyPreview(lastClientY);
        });
      }
    },
    onCancel() {
      if (cancelled || finished) return;
      cancelled = true;
      finished = true;
      stopPendingRaf();
      latestHeight = origHeightPx;
      clearPreview();
      onCleanup?.();
    },
    onUp(ev: { pointerId: number; clientY: number }) {
      if (cancelled || finished || ev.pointerId !== pointerId) return;
      finished = true;
      stopPendingRaf();
      applyPreview(ev.clientY);
      const committed = latestHeight;
      clearPreview();
      onCleanup?.();
      if (committed !== origHeightPx) {
        onCommitHeight(committed);
      }
    },
    isCancelled: () => cancelled,
  };
}

import type { DraftLinkLine } from './CanvasEdges.tsx';

export type HandleDir = 'nw' | 'ne' | 'sw' | 'se' | 'n' | 's' | 'e' | 'w';
export type CanvasToolMode = 'select' | 'pan';

export interface MarqueeRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface MarqueeTransformPlan {
  containerTransform: string;
  fillTransform: string;
  topTransform: string;
  bottomTransform: string;
  leftTransform: string;
  rightTransform: string;
}

export interface MarqueeDomRefs {
  container: HTMLElement | null;
  fill: HTMLElement | null;
  top: HTMLElement | null;
  bottom: HTMLElement | null;
  left: HTMLElement | null;
  right: HTMLElement | null;
}

export function computeMarqueeTransformPlan(rect: MarqueeRect): MarqueeTransformPlan {
  const w = Math.max(1, Math.round(rect.w));
  const h = Math.max(1, Math.round(rect.h));
  const x = Math.round(rect.x);
  const y = Math.round(rect.y);
  return {
    containerTransform: `translate3d(${x}px, ${y}px, 0)`,
    fillTransform: `scale3d(${w}, ${h}, 1)`,
    topTransform: `scale3d(${w}, 1, 1)`,
    bottomTransform: `translate3d(0, ${Math.max(0, h - 1)}px, 0) scale3d(${w}, 1, 1)`,
    leftTransform: `scale3d(1, ${h}, 1)`,
    rightTransform: `translate3d(${Math.max(0, w - 1)}px, 0, 0) scale3d(1, ${h}, 1)`,
  };
}

export function applyMarqueeDomTransforms(
  refs: MarqueeDomRefs | null | undefined,
  rect: MarqueeRect | null,
): void {
  if (!refs?.container) return;
  if (!rect) {
    refs.container.hidden = true;
    refs.container.style.transform = '';
    return;
  }
  const plan = computeMarqueeTransformPlan(rect);
  refs.container.hidden = false;
  refs.container.style.transform = plan.containerTransform;
  if (refs.fill) refs.fill.style.transform = plan.fillTransform;
  if (refs.top) refs.top.style.transform = plan.topTransform;
  if (refs.bottom) refs.bottom.style.transform = plan.bottomTransform;
  if (refs.left) refs.left.style.transform = plan.leftTransform;
  if (refs.right) refs.right.style.transform = plan.rightTransform;
}

export const EMPTY_LIVE_NODE_OFFSETS: ReadonlyMap<string, LiveNodePreviewOffset> = new Map();

export const MARQUEE_THRESHOLD_PX = 3;
export const EDGE_PAN_MARGIN_PX = 44;
export const EDGE_PAN_MAX_PX_PER_FRAME = 14;
export const SNAP_SCREEN_PX = 6;
export const FIT_DURATION_MS = 220;

export interface UnifiedRafLoop {
  schedule: () => void;
  cancel: () => void;
}

export function createUnifiedRafLoop(
  onFrame: () => boolean,
  raf: (cb: () => void) => number = (cb) => requestAnimationFrame(cb),
  cancelRaf: (id: number) => void = (id) => cancelAnimationFrame(id),
): UnifiedRafLoop {
  let rafId: number | null = null;
  let disposed = false;

  const tick = () => {
    rafId = null;
    if (disposed) return;
    const shouldContinue = onFrame();
    if (!disposed && shouldContinue && rafId === null) {
      rafId = raf(tick);
    }
  };

  return {
    schedule() {
      if (disposed || rafId !== null) return;
      rafId = raf(tick);
    },
    cancel() {
      disposed = true;
      if (rafId !== null) {
        cancelRaf(rafId);
        rafId = null;
      }
    },
  };
}

export function clampZoom(k: number) {
  return Math.max(0.25, Math.min(2, Number(k.toFixed(3))));
}

function zoomAt(vp: VideoCanvasViewport, zoom: number, px: number, py: number): VideoCanvasViewport {
  const k = clampZoom(zoom);
  const ratio = k / vp.k;
  return { k, x: px - (px - vp.x) * ratio, y: py - (py - vp.y) * ratio };
}

/**
 * Solves cubic-bezier(p1x, p1y, p2x, p2y) y-value for normalized time u in [0, 1].
 * Default curve matches FEEL_SPEC frozen spatial easing: cubic-bezier(0.16, 1, 0.3, 1).
 */
export function evaluateCubicBezier(
  u: number,
  p1x = 0.16,
  p1y = 1,
  p2x = 0.3,
  p2y = 1,
): number {
  if (u <= 0) return 0;
  if (u >= 1) return 1;
  const cx = 3 * p1x;
  const bx = 3 * (p2x - p1x) - cx;
  const ax = 1 - cx - bx;
  const cy = 3 * p1y;
  const by = 3 * (p2y - p1y) - cy;
  const ay = 1 - cy - by;

  const sampleX = (t: number) => ((ax * t + bx) * t + cx) * t;
  const sampleDerivX = (t: number) => (3 * ax * t + 2 * bx) * t + cx;
  const sampleY = (t: number) => ((ay * t + by) * t + cy) * t;

  let t = u;
  for (let i = 0; i < 6; i += 1) {
    const err = sampleX(t) - u;
    if (Math.abs(err) < 1e-5) break;
    const dx = sampleDerivX(t);
    if (Math.abs(dx) < 1e-6) break;
    t -= err / dx;
  }
  t = Math.max(0, Math.min(1, t));
  return sampleY(t);
}

export function computeFitViewport(
  nodes: ReadonlyArray<Pick<CanvasNode, 'x' | 'y' | 'w' | 'h'>>,
  stageWidth: number,
  stageHeight: number,
): VideoCanvasViewport {
  if (!stageWidth || !stageHeight || !nodes.length) {
    return { x: 40, y: 40, k: 1 };
  }
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const n of nodes) {
    minX = Math.min(minX, n.x);
    minY = Math.min(minY, n.y);
    maxX = Math.max(maxX, n.x + n.w);
    maxY = Math.max(maxY, n.y + n.h);
  }
  const pad = 64;
  const w = Math.max(200, maxX - minX + pad * 2);
  const h = Math.max(200, maxY - minY + pad * 2);
  const k = clampZoom(Math.min(stageWidth / w, stageHeight / h, 1.15));
  const cx = (minX + maxX) / 2;
  const cy = (minY + maxY) / 2;
  return {
    k,
    x: stageWidth / 2 - cx * k,
    y: stageHeight / 2 - cy * k,
  };
}

export function computeEdgeAutoPan(
  clientX: number,
  clientY: number,
  rect: { left: number; top: number; right: number; bottom: number },
  margin = EDGE_PAN_MARGIN_PX,
  maxStep = EDGE_PAN_MAX_PX_PER_FRAME,
): { panX: number; panY: number } {
  let panX = 0;
  let panY = 0;

  const distLeft = clientX - rect.left;
  const distRight = rect.right - clientX;
  const distTop = clientY - rect.top;
  const distBottom = rect.bottom - clientY;

  if (distLeft < margin) {
    const ratio = Math.min(1, Math.max(0, (margin - distLeft) / margin));
    panX = Math.min(maxStep, Math.round(ratio * maxStep));
  } else if (distRight < margin) {
    const ratio = Math.min(1, Math.max(0, (margin - distRight) / margin));
    panX = -Math.min(maxStep, Math.round(ratio * maxStep));
  }

  if (distTop < margin) {
    const ratio = Math.min(1, Math.max(0, (margin - distTop) / margin));
    panY = Math.min(maxStep, Math.round(ratio * maxStep));
  } else if (distBottom < margin) {
    const ratio = Math.min(1, Math.max(0, (margin - distBottom) / margin));
    panY = -Math.min(maxStep, Math.round(ratio * maxStep));
  }

  return { panX, panY };
}

export function computeNodeSnap(
  primaryRect: { x: number; y: number; w: number; h: number },
  otherNodes: ReadonlyArray<{ x: number; y: number; w: number; h: number }>,
  zoomK: number,
  altKey: boolean,
): { dx: number; dy: number; vGuides: number[]; hGuides: number[] } {
  if (altKey || otherNodes.length === 0) {
    return { dx: 0, dy: 0, vGuides: [], hGuides: [] };
  }
  const threshold = SNAP_SCREEN_PX / Math.max(0.05, zoomK);
  const pX = [primaryRect.x, primaryRect.x + primaryRect.w / 2, primaryRect.x + primaryRect.w];
  const pY = [primaryRect.y, primaryRect.y + primaryRect.h / 2, primaryRect.y + primaryRect.h];

  let bestDx = 0;
  let bestDistX = threshold;
  let bestVX: number | null = null;

  let bestDy = 0;
  let bestDistY = threshold;
  let bestHY: number | null = null;

  for (const other of otherNodes) {
    const oX = [other.x, other.x + other.w / 2, other.x + other.w];
    for (const px of pX) {
      for (const ox of oX) {
        const dist = Math.abs(ox - px);
        if (dist < bestDistX) {
          bestDistX = dist;
          bestDx = ox - px;
          bestVX = ox;
        }
      }
    }

    const oY = [other.y, other.y + other.h / 2, other.y + other.h];
    for (const py of pY) {
      for (const oy of oY) {
        const dist = Math.abs(oy - py);
        if (dist < bestDistY) {
          bestDistY = dist;
          bestDy = oy - py;
          bestHY = oy;
        }
      }
    }
  }

  return {
    dx: bestDx,
    dy: bestDy,
    vGuides: bestVX !== null ? [bestVX] : [],
    hGuides: bestHY !== null ? [bestHY] : [],
  };
}

export function formatNodeDragTransform(dx: number, dy: number): string {
  return `translate3d(${dx}px, ${dy}px, 0)`;
}

export interface NodeRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export function computeNodeResizeRect(
  orig: NodeRect,
  dir: HandleDir,
  dx: number,
  dy: number,
): NodeRect {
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
  return {
    x: Math.round(x),
    y: Math.round(y),
    w: Math.round(w),
    h: Math.round(h),
  };
}

export function formatNodeResizeTransform(orig: NodeRect, next: NodeRect): string {
  const dx = next.x - orig.x;
  const dy = next.y - orig.y;
  const sx = next.w / Math.max(1, orig.w);
  const sy = next.h / Math.max(1, orig.h);
  return `translate3d(${dx}px, ${dy}px, 0) scale(${sx}, ${sy})`;
}

export interface CanvasResizeSessionParams {
  nodeId: string;
  orig: NodeRect;
  dir: HandleDir;
  pointerId: number;
  startWorld: { x: number; y: number };
  clientToWorld: (clientX: number, clientY: number) => { x: number; y: number };
  nodeEl: HTMLElement | null;
  onLiveNodeOffsets?: (offsets: ReadonlyMap<string, LiveNodePreviewOffset>) => void;
  onCommit: (id: string, rect: NodeRect) => void;
  onCleanup?: () => void;
  raf?: (cb: () => void) => number;
  cancelRaf?: (id: number) => void;
}

export function createCanvasResizeSession(params: CanvasResizeSessionParams) {
  const {
    nodeId,
    orig,
    dir,
    pointerId,
    startWorld,
    clientToWorld,
    nodeEl,
    onLiveNodeOffsets,
    onCommit,
    onCleanup,
    raf = (cb) => requestAnimationFrame(cb),
    cancelRaf = (id) => cancelAnimationFrame(id),
  } = params;

  let resizeMoved = false;
  let cancelled = false;
  let finished = false;
  let resizeRaf: number | null = null;
  let latestRect: NodeRect | null = null;
  let lastClientX = 0;
  let lastClientY = 0;

  const clearDomPreview = () => {
    if (nodeEl) {
      nodeEl.style.transform = '';
      nodeEl.style.transformOrigin = '';
      nodeEl.classList.remove('is-dragging');
    }
    onLiveNodeOffsets?.(EMPTY_LIVE_NODE_OFFSETS);
  };

  const applyPreview = (clientX: number, clientY: number) => {
    if (cancelled || finished) return;
    const cur = clientToWorld(clientX, clientY);
    const dx = cur.x - startWorld.x;
    const dy = cur.y - startWorld.y;
    if (!resizeMoved && Math.abs(dx) < 1 && Math.abs(dy) < 1) return;
    resizeMoved = true;
    const nextRect = computeNodeResizeRect(orig, dir, dx, dy);
    latestRect = nextRect;
    if (nodeEl) {
      nodeEl.style.transformOrigin = 'top left';
      nodeEl.style.transform = formatNodeResizeTransform(orig, nextRect);
      nodeEl.classList.add('is-dragging');
    }
    if (onLiveNodeOffsets) {
      onLiveNodeOffsets(
        new Map([
          [
            nodeId,
            {
              dx: nextRect.x - orig.x,
              dy: nextRect.y - orig.y,
              dw: nextRect.w - orig.w,
              dh: nextRect.h - orig.h,
            },
          ],
        ]),
      );
    }
  };

  const stopPendingRaf = () => {
    if (resizeRaf !== null) {
      cancelRaf(resizeRaf);
      resizeRaf = null;
    }
  };

  return {
    onMove(ev: { pointerId: number; clientX: number; clientY: number }) {
      if (cancelled || finished || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      lastClientY = ev.clientY;
      if (resizeRaf === null) {
        resizeRaf = raf(() => {
          resizeRaf = null;
          applyPreview(lastClientX, lastClientY);
        });
      }
    },
    onCancel() {
      if (cancelled || finished) return;
      cancelled = true;
      finished = true;
      stopPendingRaf();
      latestRect = null;
      clearDomPreview();
      onCleanup?.();
    },
    onUp(ev: { pointerId: number; clientX: number; clientY: number }) {
      if (cancelled || finished || ev.pointerId !== pointerId) return;
      finished = true;
      stopPendingRaf();
      applyPreview(ev.clientX, ev.clientY);
      const committed = resizeMoved ? latestRect : null;
      latestRect = null;
      clearDomPreview();
      onCleanup?.();
      if (committed) {
        onCommit(nodeId, committed);
      }
    },
    isCancelled: () => cancelled,
    hasMoved: () => resizeMoved,
  };
}

export function computeNodeDragPreview(params: {
  origins: ReadonlyMap<string, { x: number; y: number }>;
  primaryId: string;
  primarySize: { w: number; h: number };
  otherNodes: ReadonlyArray<{ x: number; y: number; w: number; h: number }>;
  rawDx: number;
  rawDy: number;
  zoomK: number;
  altKey: boolean;
}): {
  dx: number;
  dy: number;
  vGuides: number[];
  hGuides: number[];
  positions: Record<string, { x: number; y: number }>;
} {
  let dx = params.rawDx;
  let dy = params.rawDy;
  let vGuides: number[] = [];
  let hGuides: number[] = [];
  const primaryOrig = params.origins.get(params.primaryId);
  if (primaryOrig) {
    const snap = computeNodeSnap(
      {
        x: primaryOrig.x + dx,
        y: primaryOrig.y + dy,
        w: params.primarySize.w,
        h: params.primarySize.h,
      },
      params.otherNodes,
      params.zoomK,
      params.altKey,
    );
    dx += snap.dx;
    dy += snap.dy;
    vGuides = snap.vGuides;
    hGuides = snap.hGuides;
  }
  const roundedDx = Math.round(dx);
  const roundedDy = Math.round(dy);
  const positions: Record<string, { x: number; y: number }> = {};
  for (const [id, orig] of params.origins.entries()) {
    positions[id] = { x: Math.round(orig.x + roundedDx), y: Math.round(orig.y + roundedDy) };
  }
  return { dx: roundedDx, dy: roundedDy, vGuides, hGuides, positions };
}

export function cameraPresentation(vp: VideoCanvasViewport, isCameraMoving: boolean) {
  return {
    className: isCameraMoving ? 'vw-cam is-camera-moving' : 'vw-cam',
    transform: isCameraMoving
      ? `translate3d(${vp.x}px, ${vp.y}px, 0) scale(${vp.k})`
      : `translate(${Math.round(vp.x)}px, ${Math.round(vp.y)}px) scale(${vp.k})`,
  };
}

export function createCameraMotion(setMoving: (moving: boolean) => void) {
  let timeout: ReturnType<typeof setTimeout> | undefined;
  const begin = () => {
    clearTimeout(timeout);
    setMoving(true);
  };
  return {
    begin,
    settle() {
      begin();
      timeout = setTimeout(() => setMoving(false), 120);
    },
    dispose() { clearTimeout(timeout); },
  };
}

export interface UseCanvasGesturesParams {
  stageRef: RefObject<HTMLDivElement | null>;
  camRef?: RefObject<HTMLDivElement | null>;
  marqueeRefs?: RefObject<MarqueeDomRefs | null>;
  doc: VideoCanvasDocument;
  selectedNodeIds: string[];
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

  const vp = doc.viewport;
  const [isCameraMoving, setCameraMoving] = useState(false);
  const motion = useMemo(() => createCameraMotion(setCameraMoving), []);
  const latestVpRef = useRef<VideoCanvasViewport>(vp);
  const pendingVpRef = useRef<VideoCanvasViewport | null>(null);
  const vpRafRef = useRef<number | null>(null);
  const fitRafRef = useRef<number | null>(null);
  const activeGestureCleanupRef = useRef<(() => void) | null>(null);

  // Sync latestVpRef when external document loads or resets outside an active rAF batch
  if (pendingVpRef.current === null && fitRafRef.current === null && activeGesture !== 'pan') {
    latestVpRef.current = vp;
  }

  const applyCameraFrame = useCallback((next: VideoCanvasViewport) => {
    const cam = camRef?.current;
    if (cam) cam.style.transform = cameraPresentation(next, true).transform;
    latestVpRef.current = next;
  }, [camRef]);

  const previewCamera = useCallback((next: VideoCanvasViewport) => {
    applyCameraFrame(next);
    if (!camRef?.current) onViewportChange(next);
  }, [applyCameraFrame, camRef, onViewportChange]);

  const cancelFitAnimation = useCallback(() => {
    if (fitRafRef.current !== null) {
      cancelAnimationFrame(fitRafRef.current);
      fitRafRef.current = null;
      onViewportChange(latestVpRef.current);
      motion.settle();
    }
  }, [motion, onViewportChange]);

  const scheduleViewportUpdate = useCallback(
    (nextVp: VideoCanvasViewport) => {
      latestVpRef.current = nextVp;
      pendingVpRef.current = nextVp;
      if (vpRafRef.current !== null) return;
      vpRafRef.current = requestAnimationFrame(() => {
        vpRafRef.current = null;
        const queued = pendingVpRef.current;
        pendingVpRef.current = null;
        if (queued) {
          motion.settle();
          onViewportChange(queued);
        }
      });
    },
    [motion, onViewportChange],
  );

  const commitViewportImmediate = useCallback(
    (nextVp: VideoCanvasViewport) => {
      if (vpRafRef.current !== null) {
        cancelAnimationFrame(vpRafRef.current);
        vpRafRef.current = null;
      }
      pendingVpRef.current = null;
      // A cancelled preview can return to the last React-rendered transform.
      applyCameraFrame(nextVp);
      motion.settle();
      onViewportChange(nextVp);
    },
    [applyCameraFrame, motion, onViewportChange],
  );

  useEffect(() => {
    return () => {
      if (vpRafRef.current !== null) cancelAnimationFrame(vpRafRef.current);
      if (fitRafRef.current !== null) cancelAnimationFrame(fitRafRef.current);
      activeGestureCleanupRef.current?.();
      motion.dispose();
    };
  }, [motion]);

  const cancelActiveGesture = useCallback(() => {
    activeGestureCleanupRef.current?.();
    setActiveGesture(null);
    setMarqueeActive(false);
    applyMarqueeDomTransforms(marqueeRefs?.current, null);
    setDraftLink(null);
    setGuides({ v: [], h: [] });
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

  const clientToWorld = useCallback(
    (clientX: number, clientY: number) => {
      const rect = stageRef.current?.getBoundingClientRect();
      const curVp = latestVpRef.current;
      if (!rect) return { x: clientX, y: clientY };
      return {
        x: (clientX - rect.left - curVp.x) / curVp.k,
        y: (clientY - rect.top - curVp.y) / curVp.k,
      };
    },
    [stageRef],
  );

  const handleWheel = (e: WheelEvent<HTMLDivElement>) => {
    e.preventDefault();
    cancelFitAnimation();
    const rect = stageRef.current?.getBoundingClientRect();
    if (!rect) return;
    const curVp = latestVpRef.current;
    if (e.ctrlKey || e.metaKey || (Math.abs(e.deltaY) > 0 && e.deltaX === 0 && !e.shiftKey)) {
      const factor = e.deltaY < 0 ? 1.09 : 0.91;
      const px = e.clientX - rect.left;
      const py = e.clientY - rect.top;
      scheduleViewportUpdate(zoomAt(curVp, curVp.k * factor, px, py));
    } else {
      scheduleViewportUpdate({ ...curVp, x: curVp.x - e.deltaX, y: curVp.y - e.deltaY });
    }
  };

  const zoomAtCenter = (zoom: number) => {
    const stage = stageRef.current;
    if (!stage) return;
    cancelFitAnimation();
    commitViewportImmediate(zoomAt(latestVpRef.current, zoom, stage.clientWidth / 2, stage.clientHeight / 2));
  };

  const fitToScreen = useCallback(() => {
    cancelFitAnimation();
    const el = stageRef.current;
    const target = computeFitViewport(
      doc.nodes,
      el?.clientWidth ?? 0,
      el?.clientHeight ?? 0,
    );
    const reduced =
      typeof window !== 'undefined' &&
      window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
    if (reduced) {
      commitViewportImmediate(target);
      return;
    }
    const start = { ...latestVpRef.current };
    motion.begin();
    const startTime = performance.now();
    const step = (now: number) => {
      const elapsed = now - startTime;
      const u = Math.min(1, elapsed / FIT_DURATION_MS);
      const eased = evaluateCubicBezier(u);
      const next: VideoCanvasViewport = {
        x: start.x + (target.x - start.x) * eased,
        y: start.y + (target.y - start.y) * eased,
        k: start.k + (target.k - start.k) * eased,
      };
      previewCamera(next);
      if (u < 1) {
        fitRafRef.current = requestAnimationFrame(step);
      } else {
        fitRafRef.current = null;
        commitViewportImmediate(target);
      }
    };
    fitRafRef.current = requestAnimationFrame(step);
  }, [cancelFitAnimation, commitViewportImmediate, doc.nodes, motion, previewCamera, stageRef]);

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
    onSelectEdge(null);
    const initialSelected = e.shiftKey ? [...selectedNodeIds] : [];
    if (!e.shiftKey) onSelectNodes([]);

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
      const curVp = latestVpRef.current;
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
    e.stopPropagation();
    activeGestureCleanupRef.current?.();
    const pointerId = e.pointerId;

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
    camera: cameraPresentation(isCameraMoving ? latestVpRef.current : vp, isCameraMoving),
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
