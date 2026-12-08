import type { CanvasNode, VideoCanvasViewport } from '../../../contracts/video-studio.ts';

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

export function zoomAt(vp: VideoCanvasViewport, zoom: number, px: number, py: number): VideoCanvasViewport {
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
