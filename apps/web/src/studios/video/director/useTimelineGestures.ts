import { useEffect, useRef, useState, type PointerEvent } from 'react';
import { useEscapeLayer, useOptionalShellNavigation } from '../../../app/contexts/ShellNavigationContext.tsx';
import type { CompositionLayer, CompositionTrack } from '../../../contracts/video-studio.ts';
import type { MultiTrackTimelineProps } from './MultiTrackTimeline.tsx';
import { createScrubGestureSession, createTimelineSplitSession } from './directorGestureSessions.ts';
import { clipTimeChanged, computeClipDragPreview, computeClipTrimPreview, computePlayheadTransform,
  formatClipPreviewTransform, RULER_LEAD_IN, type ClipTransformPreview } from './timelinePreview.ts';

type GestureProps = Pick<MultiTrackTimelineProps, 'doc' | 't' | 'onSelectLayer' | 'onUpdateLayerTime' | 'onSeek' | 'onResizeHeight'>
  & { pxPerSec: number; effectiveHeightPx: number; minHeightPx: number; maxHeightPx: number };

export function useTimelineGestures({ doc, t, onSelectLayer, onUpdateLayerTime, onSeek, onResizeHeight,
  pxPerSec, effectiveHeightPx, minHeightPx, maxHeightPx }: GestureProps) {
  const [snapSec, setSnapSec] = useState<number | null>(null);
  const hasShellNav = Boolean(useOptionalShellNavigation());
  const dragRafRef = useRef<number | null>(null);
  const pendingDragRef = useRef<(() => void) | null>(null);
  const clipRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const splitHandleRef = useRef<HTMLDivElement | null>(null);
  const playheadRef = useRef<HTMLDivElement | null>(null);
  const activeGestureCleanupRef = useRef<(() => void) | null>(null);
  const timelineContainerRef = useRef<HTMLDivElement | null>(null);
  const suppressTrackClickRef = useRef(false);
  const trackClickSuppressionCleanupRef = useRef<(() => void) | null>(null);
  const [gestureActive, setGestureActive] = useState(false);

  /**
   * `Escape` can cancel a clip move/trim while the pointer is still down. The browser
   * only emits the trailing `click` after `pointerup`, so resetting suppression from a
   * `setTimeout(0)` scheduled during cancel would re-enable `.vw-dir-track` background
   * click deselection before the user actually releases the button. Hold the flag until
   * `pointerup`, then clear it on the next task (after that trailing click) so releasing
   * the pointer after `Escape` never clears the selected clip.
   */
  const suppressTrackClickUntilPointerUp = () => {
    trackClickSuppressionCleanupRef.current?.();
    suppressTrackClickRef.current = true;
    let fallbackTimer: number | null = null;

    function cleanup() {
      window.removeEventListener('pointerup', onRelease);
      window.removeEventListener('pointercancel', onRelease);
      if (fallbackTimer !== null) {
        window.clearTimeout(fallbackTimer);
        fallbackTimer = null;
      }
      if (trackClickSuppressionCleanupRef.current === cleanup) {
        trackClickSuppressionCleanupRef.current = null;
      }
    }

    function onRelease() {
      window.removeEventListener('pointerup', onRelease);
      window.removeEventListener('pointercancel', onRelease);
      // `click` (if any) is dispatched before this next timer task runs.
      fallbackTimer = window.setTimeout(() => {
        fallbackTimer = null;
        suppressTrackClickRef.current = false;
        cleanup();
      }, 0);
    }

    window.addEventListener('pointerup', onRelease, { once: true });
    window.addEventListener('pointercancel', onRelease, { once: true });
    trackClickSuppressionCleanupRef.current = cleanup;
  };

  useEscapeLayer(
    3,
    gestureActive,
    () => {
      activeGestureCleanupRef.current?.();
      return true;
    },
    'timeline-gesture',
    timelineContainerRef,
  );

  useEffect(() => {
    if (!gestureActive || hasShellNav) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        activeGestureCleanupRef.current?.();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [gestureActive, hasShellNav]);

  useEffect(() => {
    return () => {
      activeGestureCleanupRef.current?.();
      trackClickSuppressionCleanupRef.current?.();
      if (dragRafRef.current !== null) cancelAnimationFrame(dragRafRef.current);
    };
  }, []);

  const tracksScrollRef = useRef<HTMLDivElement | null>(null);
  /* Split divider resize (150px - 640px): GPU transform preview, commit height once on pointerup */
  const handleSplitDown = (e: PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    activeGestureCleanupRef.current?.();
    const pointerId = e.pointerId;
    setGestureActive(true);

    const cleanupListeners = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      setGestureActive(false);
      if (activeGestureCleanupRef.current === onCancel) {
        activeGestureCleanupRef.current = null;
      }
    };

    const session = createTimelineSplitSession({
      pointerId,
      startY: e.clientY,
      origHeightPx: effectiveHeightPx,
      minHeightPx,
      maxHeightPx,
      handleEl: splitHandleRef.current ?? e.currentTarget,
      onCommitHeight: onResizeHeight,
      onCleanup: cleanupListeners,
    });

    const onMove = (ev: globalThis.PointerEvent) => session.onMove(ev);
    const onUp = (ev: globalThis.PointerEvent) => session.onUp(ev);
    const onCancel = () => session.onCancel();
    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  /* Ruler click/drag scrub (Tier 3 gesture lifecycle, rAF-batched, Esc restores starting playhead) */
  const handleRulerDown = (e: PointerEvent<HTMLDivElement>) => {
    activeGestureCleanupRef.current?.();
    const pointerId = e.pointerId;
    const origT = t;
    setGestureActive(true);
    const computeSec = (clientX: number) => {
      const el = tracksScrollRef.current;
      if (!el) return null;
      const rect = el.getBoundingClientRect();
      const x = clientX - rect.left + el.scrollLeft - RULER_LEAD_IN;
      return Math.max(0, Math.min(doc.duration, x / pxPerSec));
    };

    const cleanupListeners = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      setGestureActive(false);
      if (activeGestureCleanupRef.current === onCancel) {
        activeGestureCleanupRef.current = null;
      }
    };

    const session = createScrubGestureSession({
      pointerId,
      origSec: origT,
      initialClientX: e.clientX,
      computeSec,
      onPreviewSec: (sec) => {
        if (playheadRef.current) {
          playheadRef.current.style.transform = computePlayheadTransform(sec, pxPerSec, RULER_LEAD_IN);
        }
      },
      onSeek,
      onCleanup: cleanupListeners,
    });

    const onMove = (ev: globalThis.PointerEvent) => session.onMove(ev);
    const onUp = (ev: globalThis.PointerEvent) => session.onUp(ev);
    const onCancel = () => session.onCancel();
    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  /* Clip drag move: GPU transform preview per frame, commit persistent state once on pointerup */
  const handleClipPointerDown = (
    e: PointerEvent<HTMLDivElement>,
    layer: CompositionLayer,
    track?: CompositionTrack,
  ) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    onSelectLayer(layer);
    if (track?.locked || layer.locked) return;

    activeGestureCleanupRef.current?.();
    suppressTrackClickRef.current = false;
    const pointerId = e.pointerId;
    const startX = e.clientX;
    const origStart = layer.time.start;
    const clipEl = e.currentTarget;
    const snapTargets = [0, t];
    for (const other of doc.layers) {
      if (other.id !== layer.id) {
        snapTargets.push(other.time.start, other.time.start + other.time.duration);
      }
    }

    let latestPreview: ClipTransformPreview | null = null;
    let lastSnap: number | null = null;
    let hasMoved = false;
    let cancelled = false;
    let lastClientX = e.clientX;
    setGestureActive(true);

    const applyMovePreview = (clientX: number) => {
      if (cancelled) return;
      if (!hasMoved && Math.abs(clientX - startX) < 1) return;
      hasMoved = true;
      const preview = computeClipDragPreview({
        origStart,
        duration: layer.time.duration,
        inTime: layer.time.in,
        deltaX: clientX - startX,
        pxPerSec,
        snapTargets,
      });
      latestPreview = preview;
      clipEl.style.transformOrigin = 'left center';
      clipEl.style.transform = formatClipPreviewTransform(preview.dxPx, preview.scaleX);
      clipEl.classList.add('is-dragging');
      if (preview.snapSec !== lastSnap) {
        lastSnap = preview.snapSec;
        setSnapSec(preview.snapSec);
      }
    };

    const onMove = (ev: globalThis.PointerEvent) => {
      if (cancelled || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      pendingDragRef.current = () => applyMovePreview(lastClientX);
      if (dragRafRef.current === null) {
        dragRafRef.current = requestAnimationFrame(() => {
          dragRafRef.current = null;
          if (!cancelled) {
            pendingDragRef.current?.();
          }
          pendingDragRef.current = null;
        });
      }
    };

    const teardown = (commit: boolean) => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      if (dragRafRef.current !== null) {
        cancelAnimationFrame(dragRafRef.current);
        dragRafRef.current = null;
      }
      pendingDragRef.current = null;
      const shouldCommit = commit && !cancelled;
      if (shouldCommit) {
        applyMovePreview(lastClientX);
      }
      clipEl.style.transform = '';
      clipEl.style.transformOrigin = '';
      clipEl.classList.remove('is-dragging');
      setSnapSec(null);
      setGestureActive(false);
      if (hasMoved || cancelled) {
        if (cancelled) {
          // The pointer is still down: wait for its `pointerup` before re-enabling
          // background track clicks, otherwise the trailing click deselects the clip.
          suppressTrackClickUntilPointerUp();
        } else {
          suppressTrackClickRef.current = true;
          window.setTimeout(() => {
            suppressTrackClickRef.current = false;
          }, 0);
        }
      }
      if (shouldCommit && hasMoved && latestPreview && clipTimeChanged(layer.time, latestPreview.committedTime)) {
        onUpdateLayerTime(layer.id, latestPreview.committedTime);
      }
      latestPreview = null;
      if (activeGestureCleanupRef.current === onCancel) {
        activeGestureCleanupRef.current = null;
      }
    };

    const onUp = (ev: globalThis.PointerEvent) => {
      if (cancelled || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      teardown(true);
    };
    const onCancel = () => {
      if (cancelled) return;
      cancelled = true;
      suppressTrackClickRef.current = true;
      teardown(false);
    };

    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  /* Trim left or right edge: GPU transform preview per frame, commit persistent state once on pointerup */
  const handleTrimDown = (
    e: PointerEvent<HTMLDivElement>,
    layer: CompositionLayer,
    side: 'left' | 'right',
    track?: CompositionTrack,
  ) => {
    e.stopPropagation();
    e.preventDefault();
    if (track?.locked || layer.locked) return;

    activeGestureCleanupRef.current?.();
    suppressTrackClickRef.current = false;
    const pointerId = e.pointerId;
    const startX = e.clientX;
    const origStart = layer.time.start;
    const origDur = layer.time.duration;
    const origIn = layer.time.in ?? 0;
    const clipEl = clipRefs.current.get(layer.id) ?? (e.currentTarget.parentElement as HTMLDivElement | null);
    const clipInnerEl = clipEl?.querySelector<HTMLElement>('.vw-dir-clip-inner') ?? null;

    let latestPreview: ClipTransformPreview | null = null;
    let hasMoved = false;
    let cancelled = false;
    let lastClientX = e.clientX;
    setGestureActive(true);

    const applyTrimPreview = (clientX: number) => {
      if (cancelled) return;
      if (!hasMoved && Math.abs(clientX - startX) < 1) return;
      hasMoved = true;
      const preview = computeClipTrimPreview({
        side,
        origStart,
        origDuration: origDur,
        origIn,
        rate: layer.time.rate,
        deltaX: clientX - startX,
        pxPerSec,
      });
      latestPreview = preview;
      if (clipEl) {
        clipEl.style.transformOrigin = 'left center';
        clipEl.style.transform = `translateX(${preview.dxPx}px)`;
        clipEl.classList.add('is-dragging');
      }
      if (clipInnerEl) {
        clipInnerEl.style.transformOrigin = 'left center';
        clipInnerEl.style.transform = `scaleX(${preview.scaleX})`;
      }
    };

    const onMove = (ev: globalThis.PointerEvent) => {
      if (cancelled || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      pendingDragRef.current = () => applyTrimPreview(lastClientX);
      if (dragRafRef.current === null) {
        dragRafRef.current = requestAnimationFrame(() => {
          dragRafRef.current = null;
          if (!cancelled) {
            pendingDragRef.current?.();
          }
          pendingDragRef.current = null;
        });
      }
    };

    const teardown = (commit: boolean) => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('blur', onCancel);
      if (dragRafRef.current !== null) {
        cancelAnimationFrame(dragRafRef.current);
        dragRafRef.current = null;
      }
      pendingDragRef.current = null;
      const shouldCommit = commit && !cancelled;
      if (shouldCommit) {
        applyTrimPreview(lastClientX);
      }
      if (clipEl) {
        clipEl.style.transform = '';
        clipEl.style.transformOrigin = '';
        clipEl.classList.remove('is-dragging');
      }
      if (clipInnerEl) {
        clipInnerEl.style.transform = '';
        clipInnerEl.style.transformOrigin = '';
      }
      setGestureActive(false);
      if (hasMoved || cancelled) {
        if (cancelled) {
          // The pointer is still down: wait for its `pointerup` before re-enabling
          // background track clicks, otherwise the trailing click deselects the clip.
          suppressTrackClickUntilPointerUp();
        } else {
          suppressTrackClickRef.current = true;
          window.setTimeout(() => {
            suppressTrackClickRef.current = false;
          }, 0);
        }
      }
      if (shouldCommit && hasMoved && latestPreview && clipTimeChanged(layer.time, latestPreview.committedTime)) {
        onUpdateLayerTime(layer.id, latestPreview.committedTime);
      }
      latestPreview = null;
      if (activeGestureCleanupRef.current === onCancel) {
        activeGestureCleanupRef.current = null;
      }
    };

    const onUp = (ev: globalThis.PointerEvent) => {
      if (cancelled || ev.pointerId !== pointerId) return;
      lastClientX = ev.clientX;
      teardown(true);
    };
    const onCancel = () => {
      if (cancelled) return;
      cancelled = true;
      suppressTrackClickRef.current = true;
      teardown(false);
    };

    activeGestureCleanupRef.current = onCancel;
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('blur', onCancel);
  };

  return { snapSec, timelineContainerRef, splitHandleRef, playheadRef, tracksScrollRef,
    suppressTrackClickRef, clipRefs, handleSplitDown, handleRulerDown, handleClipPointerDown, handleTrimDown };
}
