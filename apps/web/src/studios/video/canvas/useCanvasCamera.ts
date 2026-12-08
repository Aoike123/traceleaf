import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type RefObject, type WheelEvent } from 'react';
import type { CanvasNode, VideoCanvasViewport } from '../../../contracts/video-studio.ts';
import { computeFitViewport, evaluateCubicBezier, FIT_DURATION_MS, zoomAt } from './canvasGestureGeometry.ts';

const readPixelRatio = () => globalThis.devicePixelRatio || 1;

function subscribePixelRatio(notify: () => void) {
  const query = () => window.matchMedia(`(resolution: ${readPixelRatio()}dppx)`);
  let media = query();
  const changed = () => {
    media.removeEventListener('change', changed);
    media = query();
    media.addEventListener('change', changed);
    notify();
  };
  media.addEventListener('change', changed);
  window.addEventListener('resize', notify);
  return () => {
    window.removeEventListener('resize', notify);
    media.removeEventListener('change', changed);
  };
}

export function presentedViewport(vp: VideoCanvasViewport, moving: boolean, dpr = readPixelRatio()) {
  if (moving) return vp;
  return { ...vp, x: Math.round(vp.x * dpr) / dpr, y: Math.round(vp.y * dpr) / dpr };
}

export function screenToWorld(x: number, y: number, presented: VideoCanvasViewport) {
  return { x: (x - presented.x) / presented.k, y: (y - presented.y) / presented.k };
}

function formatCamera({ x, y, k }: VideoCanvasViewport, isCameraMoving: boolean) {
  return {
    className: isCameraMoving ? 'vw-cam is-camera-moving' : 'vw-cam',
    transform: isCameraMoving
      ? `translate3d(${x}px, ${y}px, 0) scale(${k})`
      : `translate(${x}px, ${y}px) scale(${k})`,
  };
}

export function cameraPresentation(vp: VideoCanvasViewport, moving: boolean, dpr?: number) {
  return formatCamera(presentedViewport(vp, moving, dpr), moving);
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
    stop() { clearTimeout(timeout); setMoving(false); },
    dispose() { clearTimeout(timeout); },
  };
}

export function useCanvasCamera(
  vp: VideoCanvasViewport,
  nodes: CanvasNode[],
  stageRef: RefObject<HTMLDivElement | null>,
  camRef: RefObject<HTMLDivElement | null> | undefined,
  onViewportChange: (vp: VideoCanvasViewport) => void,
  panning: boolean,
) {
  const [isCameraMoving, setCameraMoving] = useState(false);
  const motion = useMemo(() => createCameraMotion(setCameraMoving), []);
  const latestVpRef = useRef<VideoCanvasViewport>(vp);
  const pendingVpRef = useRef<VideoCanvasViewport | null>(null);
  const vpRafRef = useRef<number | null>(null);
  const fitRafRef = useRef<number | null>(null);

  // Sync latestVpRef when external document loads or resets outside an active rAF batch
  if (pendingVpRef.current === null && fitRafRef.current === null && !panning) {
    latestVpRef.current = vp;
  }

  const dpr = useSyncExternalStore(subscribePixelRatio, readPixelRatio, readPixelRatio);
  const rendered = isCameraMoving ? latestVpRef.current : vp;
  const displayed = presentedViewport(rendered, isCameraMoving, dpr);
  const displayedRef = useRef(displayed);
  useLayoutEffect(() => { displayedRef.current = displayed; });
  const applyCameraFrame = useCallback((next: VideoCanvasViewport, moving = true) => {
    const cam = camRef?.current;
    const display = presentedViewport(next, moving);
    if (cam) cam.style.transform = formatCamera(display, moving).transform;
    latestVpRef.current = next;
    displayedRef.current = display;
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
    (nextVp: VideoCanvasViewport, settled = false) => {
      if (vpRafRef.current !== null) {
        cancelAnimationFrame(vpRafRef.current);
        vpRafRef.current = null;
      }
      pendingVpRef.current = null;
      // A cancelled preview can return to the last React-rendered transform.
      applyCameraFrame(nextVp, !settled);
      if (settled) motion.stop();
      else motion.settle();
      onViewportChange(nextVp);
    },
    [applyCameraFrame, motion, onViewportChange],
  );

  useEffect(() => {
    return () => {
      if (vpRafRef.current !== null) cancelAnimationFrame(vpRafRef.current);
      if (fitRafRef.current !== null) cancelAnimationFrame(fitRafRef.current);
      motion.dispose();
    };
  }, [motion]);

  const clientToWorld = useCallback(
    (clientX: number, clientY: number) => {
      const rect = stageRef.current?.getBoundingClientRect();
      if (!rect) return { x: clientX, y: clientY };
      return screenToWorld(clientX - rect.left, clientY - rect.top, displayedRef.current);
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

  const fitToScreen = useCallback((instant = false) => {
    cancelFitAnimation();
    const el = stageRef.current;
    const target = computeFitViewport(
      nodes,
      el?.clientWidth ?? 0,
      el?.clientHeight ?? 0,
    );
    const reduced =
      typeof window !== 'undefined' &&
      window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;
    if (instant || reduced) {
      commitViewportImmediate(target, true);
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
  }, [cancelFitAnimation, commitViewportImmediate, nodes, motion, previewCamera, stageRef]);

  return {
    camera: formatCamera(displayed, isCameraMoving), isCameraMoving,
    latestVpRef, displayedRef, clientToWorld, previewCamera, commitViewportImmediate,
    cancelFitAnimation, motion, handleWheel, zoomAtCenter, fitToScreen,
  };
}
