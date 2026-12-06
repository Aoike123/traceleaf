import type { CompositionLayer, CompositionProblem } from './document.ts';

export const TRANSITION_TYPES = [
  'fade',
  'dissolve',
  'flash',
  'wipe-left',
  'wipe-right',
  'wipe-up',
  'wipe-down',
  'slide-left',
  'slide-right',
  'zoom',
] as const;
export const TRANSITION_EASINGS = ['linear', 'ease-in', 'ease-out', 'ease-in-out'] as const;
export type TransitionType = (typeof TRANSITION_TYPES)[number];
export type TransitionEasing = (typeof TRANSITION_EASINGS)[number];
export type LayerTransition = { type: TransitionType; duration: number; easing?: TransitionEasing };

export function validateLayerTransition(value: unknown, at: string): CompositionProblem[] {
  if (
    !value ||
    typeof value !== 'object' ||
    Array.isArray(value) ||
    (Object.getPrototypeOf(value) !== Object.prototype && Object.getPrototypeOf(value) !== null)
  )
    return [{ path: at, message: '需要转场对象' }];
  const tr = value as Record<string, unknown>;
  const errors: CompositionProblem[] = [];
  for (const key of Object.keys(tr))
    if (!['type', 'duration', 'easing'].includes(key))
      errors.push({ path: at + '/' + key, message: '未知转场字段' });
  if (!TRANSITION_TYPES.some((type) => type === tr.type))
    errors.push({ path: at + '/type', message: '未知转场类型' });
  if (
    typeof tr.duration !== 'number' ||
    !Number.isFinite(tr.duration) ||
    tr.duration <= 0 ||
    tr.duration > 60
  )
    errors.push({ path: at + '/duration', message: '转场时长须在 (0, 60] 秒内' });
  if (tr.easing !== undefined && !TRANSITION_EASINGS.some((easing) => easing === tr.easing))
    errors.push({ path: at + '/easing', message: '未知缓动曲线' });
  return errors;
}

function ease(t: number, easing: TransitionEasing = 'linear') {
  switch (easing) {
    case 'linear':
      return t;
    case 'ease-in':
      return t * t;
    case 'ease-out':
      return t * (2 - t);
    case 'ease-in-out':
      return t < 0.5 ? 2 * t * t : 1 - 2 * (1 - t) ** 2;
  }
}

/** localTimeSec 是从图层起点经过的父时钟秒数，与源入点和播放倍率无关。 */
export function evaluateLayerTransition(
  layer: Pick<CompositionLayer, 'time' | 'transitionIn' | 'transitionOut'>,
  localTimeSec: number,
) {
  if (!Number.isFinite(localTimeSec)) throw new RangeError('转场时间须为有限秒数');
  const state = {
    opacityMultiplier: 1,
    clipPath: null as string | null,
    translateXRatio: 0,
    translateYRatio: 0,
    scaleMultiplier: 1,
    flashOpacity: 0,
  };
  const { transitionIn, transitionOut } = layer;
  const duration = layer.time.duration;
  const total = (transitionIn?.duration ?? 0) + (transitionOut?.duration ?? 0);
  const ratio = total > duration ? duration / total : 1;
  const inSec = (transitionIn?.duration ?? 0) * ratio;
  const outSec = (transitionOut?.duration ?? 0) * ratio;
  const t = Math.max(0, Math.min(duration, localTimeSec));
  const remaining = duration - t;
  const entering = t < inSec;
  const tr = entering ? transitionIn : remaining < outSec ? transitionOut : undefined;
  if (!tr) return state;
  const progress = ease(entering ? t / inSec : 1 - remaining / outSec, tr.easing);
  const visible = entering ? progress : 1 - progress;
  const hidden = 1 - visible;
  const inset = hidden * 100 + '%';
  switch (tr.type) {
    case 'fade':
      state.opacityMultiplier = visible;
      break;
    case 'dissolve':
      state.opacityMultiplier = visible * visible * (3 - 2 * visible);
      break;
    case 'flash':
      state.flashOpacity = hidden;
      break;
    case 'wipe-left':
      state.clipPath = entering ? `inset(0 0 0 ${inset})` : `inset(0 ${inset} 0 0)`;
      break;
    case 'wipe-right':
      state.clipPath = entering ? `inset(0 ${inset} 0 0)` : `inset(0 0 0 ${inset})`;
      break;
    case 'wipe-up':
      state.clipPath = entering ? `inset(${inset} 0 0 0)` : `inset(0 0 ${inset} 0)`;
      break;
    case 'wipe-down':
      state.clipPath = entering ? `inset(0 0 ${inset} 0)` : `inset(${inset} 0 0 0)`;
      break;
    case 'slide-left':
      state.translateXRatio = entering ? hidden : -hidden;
      break;
    case 'slide-right':
      state.translateXRatio = entering ? -hidden : hidden;
      break;
    case 'zoom':
      state.scaleMultiplier = 1 + (entering ? -0.2 : 0.2) * hidden;
      state.opacityMultiplier = visible;
      break;
  }
  return state;
}
