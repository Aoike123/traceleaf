import type { CompositionDocument } from '../../../contracts/video-studio.ts';

export const RULER_LEAD_IN = 16;
export const TIMELINE_MIN_HEIGHT_PX = 150;
export const TIMELINE_MIN_HEIGHT_COMPACT_PX = 112;
export const TIMELINE_MAX_HEIGHT_PX = 640;
export const MONITOR_MIN_STAGE_HEIGHT_PX = 104;
export const MIN_CLIP_DURATION_SEC = 0.3;
export const MIN_LAYER_SCALE = 0.15;
export const MAX_LAYER_SCALE = 3;

export function computeDynamicMaxTimelineHeight(
  containerHeightPx: number,
  reservedUpperAndToolbarPx = 220,
  minHeightPx = TIMELINE_MIN_HEIGHT_PX,
): number {
  if (!Number.isFinite(containerHeightPx) || containerHeightPx <= 0) {
    return TIMELINE_MAX_HEIGHT_PX;
  }
  const available = Math.floor(containerHeightPx - Math.max(0, reservedUpperAndToolbarPx));
  return Math.max(minHeightPx, Math.min(TIMELINE_MAX_HEIGHT_PX, available));
}

export function clampTimelineHeight(
  heightPx: number,
  maxHeightPx = TIMELINE_MAX_HEIGHT_PX,
  minHeightPx = TIMELINE_MIN_HEIGHT_PX,
): number {
  const effectiveMax = Math.max(
    minHeightPx,
    Math.min(TIMELINE_MAX_HEIGHT_PX, Math.round(maxHeightPx)),
  );
  return Math.max(minHeightPx, Math.min(effectiveMax, Math.round(heightPx)));
}

export interface ClipTimeValues {
  start: number;
  duration: number;
  in?: number;
}

/** Layer time stores the effective media rate for this timeline segment. */
export function mediaTimeAt(time: { in?: number; rate?: number }, elapsed: number): number {
  return Math.max(0, (time.in ?? 0) + elapsed * (time.rate ?? 1));
}

export function splitLayerTime<T extends ClipTimeValues & { rate?: number }>(time: T, atSec: number) {
  const cut = atSec - time.start;
  if (cut <= 0.25 || cut >= time.duration - 0.25) return null;
  return {
    left: { ...time, duration: cut },
    right: { ...time, start: atSec, duration: time.duration - cut, in: mediaTimeAt(time, cut) },
  };
}

export function normalizeLayerTimePatch(
  current: ClipTimeValues,
  patch: Partial<ClipTimeValues>,
  minDurationSec = MIN_CLIP_DURATION_SEC,
): ClipTimeValues {
  const origStart = Number.isFinite(current.start) ? Math.max(0, current.start) : 0;
  const origDur = Number.isFinite(current.duration)
    ? Math.max(minDurationSec, current.duration)
    : minDurationSec;
  const origIn = Number.isFinite(current.in) ? Math.max(0, current.in ?? 0) : 0;

  const nextStart =
    patch.start !== undefined && Number.isFinite(patch.start)
      ? Number(Math.max(0, patch.start).toFixed(2))
      : Number(origStart.toFixed(2));
  const nextDuration =
    patch.duration !== undefined && Number.isFinite(patch.duration)
      ? Number(Math.max(minDurationSec, patch.duration).toFixed(2))
      : Number(origDur.toFixed(2));
  const nextIn =
    patch.in !== undefined && Number.isFinite(patch.in)
      ? Number(Math.max(0, patch.in).toFixed(2))
      : Number(origIn.toFixed(2));

  return {
    start: nextStart,
    duration: nextDuration,
    in: nextIn,
  };
}

export function clipTimeChanged(current: ClipTimeValues, patch: Partial<ClipTimeValues>): boolean {
  const initial = normalizeLayerTimePatch(current, {});
  const next = normalizeLayerTimePatch(current, patch);
  return initial.start !== next.start || initial.duration !== next.duration || initial.in !== next.in;
}

export function updateClipTime(doc: CompositionDocument, layerId: string, patch: ClipTimeValues): CompositionDocument {
  const layer = doc.layers.find(item => item.id === layerId);
  if (!layer || !clipTimeChanged(layer.time, patch)) return doc;
  const time = { ...layer.time, ...patch };
  return { ...doc, layers: doc.layers.map(item => item === layer ? { ...layer, time } : item) };
}

export function clampLayerScale(scale: number): number {
  if (!Number.isFinite(scale)) return 1;
  return Number(Math.max(MIN_LAYER_SCALE, Math.min(MAX_LAYER_SCALE, scale)).toFixed(2));
}

export interface LayerTransformValues {
  x?: number;
  y?: number;
  scaleX?: number;
  scaleY?: number;
  rotation?: number;
  opacity?: number;
}

export function normalizeLayerTransformPatch(
  current: LayerTransformValues | undefined,
  docSize: { width: number; height: number },
  patch: Partial<LayerTransformValues> & { w?: number; h?: number },
): LayerTransformValues {
  const docW = Math.max(1, docSize.width);
  const docH = Math.max(1, docSize.height);
  const next: LayerTransformValues = { ...(current ?? {}) };
  if (patch.x !== undefined && Number.isFinite(patch.x)) {
    next.x = Math.round(patch.x);
  }
  if (patch.y !== undefined && Number.isFinite(patch.y)) {
    next.y = Math.round(patch.y);
  }
  if (patch.w !== undefined && Number.isFinite(patch.w)) {
    next.scaleX = clampLayerScale(patch.w / docW);
  }
  if (patch.h !== undefined && Number.isFinite(patch.h)) {
    next.scaleY = clampLayerScale(patch.h / docH);
  }
  if (patch.scaleX !== undefined && Number.isFinite(patch.scaleX)) {
    next.scaleX = clampLayerScale(patch.scaleX);
  }
  if (patch.scaleY !== undefined && Number.isFinite(patch.scaleY)) {
    next.scaleY = clampLayerScale(patch.scaleY);
  }
  if (patch.rotation !== undefined && Number.isFinite(patch.rotation)) {
    next.rotation = Number(patch.rotation.toFixed(1));
  }
  if (patch.opacity !== undefined && Number.isFinite(patch.opacity)) {
    next.opacity = Number(Math.max(0, Math.min(1, patch.opacity)).toFixed(2));
  }
  return next;
}

export interface ClipTransformPreview {
  dxPx: number;
  scaleX: number;
  snapSec: number | null;
  committedTime: ClipTimeValues;
}

export function computePlayheadTransform(
  timeSec: number,
  pxPerSec: number,
  leadInPx = RULER_LEAD_IN,
): string {
  return `translateX(${timeSec * pxPerSec + leadInPx}px)`;
}

export interface JogProgressTransforms {
  ratio: number;
  pct: number;
  fillTransform: string;
  headRailTransform: string;
}

export function computeJogProgress(timeSec: number, durationSec: number): JogProgressTransforms {
  const safeDuration = Number.isFinite(durationSec) && durationSec > 0 ? durationSec : 0;
  const ratio =
    safeDuration > 0 && Number.isFinite(timeSec)
      ? Math.max(0, Math.min(1, timeSec / safeDuration))
      : 0;
  const pct = ratio * 100;
  return {
    ratio,
    pct,
    fillTransform: `scaleX(${ratio})`,
    headRailTransform: `translate3d(${pct}%, 0, 0)`,
  };
}

export function formatClipPreviewTransform(dxPx: number, scaleX: number): string {
  if (Math.abs(scaleX - 1) < 1e-4) {
    return `translateX(${dxPx}px)`;
  }
  return `translateX(${dxPx}px) scaleX(${scaleX})`;
}

export function computeClipDragPreview({
  origStart,
  duration,
  inTime,
  deltaX,
  pxPerSec,
  snapTargets,
  thresholdPx = 8,
}: {
  origStart: number;
  duration: number;
  inTime?: number;
  deltaX: number;
  pxPerSec: number;
  snapTargets: readonly number[];
  thresholdPx?: number;
}): ClipTransformPreview {
  let nextStart = Math.max(0, origStart + deltaX / pxPerSec);
  let snapped: number | null = null;
  const thresholdSec = thresholdPx / pxPerSec;
  for (const target of snapTargets) {
    if (Math.abs(nextStart - target) < thresholdSec) {
      nextStart = target;
      snapped = target;
      break;
    }
    if (Math.abs(nextStart + duration - target) < thresholdSec) {
      nextStart = Math.max(0, target - duration);
      snapped = target;
      break;
    }
  }
  const committedStart = Number(nextStart.toFixed(2));
  const dxPx = (committedStart - origStart) * pxPerSec;
  return {
    dxPx,
    scaleX: 1,
    snapSec: snapped,
    committedTime: {
      start: committedStart,
      duration,
      in: inTime,
    },
  };
}

export function computeClipTrimPreview({
  side,
  origStart,
  origDuration,
  origIn,
  rate = 1,
  deltaX,
  pxPerSec,
  minDurationSec = MIN_CLIP_DURATION_SEC,
  minWidthPx = 22,
}: {
  side: 'left' | 'right';
  origStart: number;
  origDuration: number;
  origIn: number;
  rate?: number;
  deltaX: number;
  pxPerSec: number;
  minDurationSec?: number;
  minWidthPx?: number;
}): ClipTransformPreview {
  const baseWidthPx = Math.max(minWidthPx, origDuration * pxPerSec);
  const dt = deltaX / pxPerSec;
  if (side === 'right') {
    const committedTime = {
      start: origStart,
      duration: Math.max(minDurationSec, origDuration + dt),
      in: origIn,
    };
    const nextWidthPx = Math.max(minWidthPx, committedTime.duration * pxPerSec);
    return {
      dxPx: 0,
      scaleX: nextWidthPx / baseWidthPx,
      snapSec: null,
      committedTime,
    };
  }
  // Both ends of the retained interval must remain on the same source frames.
  const earliest = rate > 0 ? Math.max(-origStart, -origIn / rate) : -origStart;
  const latest = rate < 0 ? Math.min(origDuration - minDurationSec, -origIn / rate) : origDuration - minDurationSec;
  const clampedDt = Math.max(earliest, Math.min(latest, dt));
  const committedTime = {
    start: origStart + clampedDt,
    duration: origDuration - clampedDt,
    in: mediaTimeAt({ in: origIn, rate }, clampedDt),
  };
  const nextWidthPx = Math.max(minWidthPx, committedTime.duration * pxPerSec);
  return {
    dxPx: (committedTime.start - origStart) * pxPerSec,
    scaleX: nextWidthPx / baseWidthPx,
    snapSec: null,
    committedTime,
  };
}
