export const RULER_LEAD_IN = 12;
export const TIMELINE_MIN_HEIGHT_PX = 150;
export const TIMELINE_MAX_HEIGHT_PX = 640;

export function clampTimelineHeight(heightPx: number): number {
  return Math.max(TIMELINE_MIN_HEIGHT_PX, Math.min(TIMELINE_MAX_HEIGHT_PX, Math.round(heightPx)));
}

export interface ClipTimeValues {
  start: number;
  duration: number;
  in?: number;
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
  deltaX,
  pxPerSec,
  minDurationSec = 0.3,
  minWidthPx = 22,
}: {
  side: 'left' | 'right';
  origStart: number;
  origDuration: number;
  origIn: number;
  deltaX: number;
  pxPerSec: number;
  minDurationSec?: number;
  minWidthPx?: number;
}): ClipTransformPreview {
  const baseWidthPx = Math.max(minWidthPx, origDuration * pxPerSec);
  const dt = deltaX / pxPerSec;
  if (side === 'right') {
    const nextDuration = Number(Math.max(minDurationSec, origDuration + dt).toFixed(2));
    const nextWidthPx = Math.max(minWidthPx, nextDuration * pxPerSec);
    return {
      dxPx: 0,
      scaleX: nextWidthPx / baseWidthPx,
      snapSec: null,
      committedTime: {
        start: origStart,
        duration: nextDuration,
        in: origIn,
      },
    };
  }
  const clampedDt = Math.max(-origStart, Math.min(origDuration - minDurationSec, dt));
  const nextStart = Number((origStart + clampedDt).toFixed(2));
  const nextDuration = Number((origDuration - clampedDt).toFixed(2));
  const nextIn = Number(Math.max(0, origIn + clampedDt).toFixed(2));
  const nextWidthPx = Math.max(minWidthPx, nextDuration * pxPerSec);
  return {
    dxPx: (nextStart - origStart) * pxPerSec,
    scaleX: nextWidthPx / baseWidthPx,
    snapSec: null,
    committedTime: {
      start: nextStart,
      duration: nextDuration,
      in: nextIn,
    },
  };
}
