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
