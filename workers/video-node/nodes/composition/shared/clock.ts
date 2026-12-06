import type { Composition, CompositionLayer } from './document.ts';

/** 绝对定位，不累计播放状态；组和子合成共用秒时钟，子合成按自己的 fps 求帧。 */
export function layerTime(layer: CompositionLayer, parentTime: number) {
  const { start, duration, in: sourceIn = 0, rate = 1 } = layer.time;
  return {
    active: !layer.hidden && parentTime >= start && parentTime < start + duration,
    seconds: sourceIn + (parentTime - start) * rate,
  };
}
export function compositionFrames(doc: Composition) {
  const count = Math.ceil(doc.duration * doc.fps);
  // 例如 0.14 * 50 略大于 7，恰在 duration 的帧不属于此合成。
  return Math.max(1, (count - 1) / doc.fps >= doc.duration ? count - 1 : count);
}
export function clampCompositionTime(t: number, duration: number): number {
  if (!Number.isFinite(t) || !Number.isFinite(duration) || duration <= 0) return 0;
  return Math.max(0, Math.min(duration, t));
}
/** 走带可以停在结束边界，画面仍求值于最后一帧。 */
export function previewTime(doc: Composition, t: number): number {
  return t >= doc.duration
    ? (compositionFrames(doc) - 1) / doc.fps
    : clampCompositionTime(t, doc.duration);
}
export function frameAtTime(t: number, fps: number, totalFrames: number): number {
  if (
    !Number.isFinite(t) ||
    !Number.isFinite(fps) ||
    fps <= 0 ||
    !Number.isFinite(totalFrames) ||
    totalFrames <= 1
  )
    return 0;
  return Math.min(totalFrames - 1, Math.max(0, Math.floor(t * fps + 1e-6)));
}
export function timeAtFrame(frame: number, fps: number): number {
  if (!Number.isFinite(frame) || !Number.isFinite(fps) || fps <= 0) return 0;
  return Math.max(0, frame / fps);
}
export function layersAt(doc: Composition, time: number) {
  const out: Array<{
    layer: CompositionLayer;
    path: string[];
    seconds: number;
    ancestors: CompositionLayer[];
  }> = [];
  if (!Number.isFinite(time) || time < 0 || time >= doc.duration) return out;
  function visit(list: CompositionLayer[], parentTime: number, ancestors: CompositionLayer[]) {
    for (const layer of list) {
      const local = layerTime(layer, parentTime);
      if (!local.active) continue;
      if (layer.children) visit(layer.children, local.seconds, [...ancestors, layer]);
      else
        out.push({
          layer,
          path: [...ancestors.map((a) => a.id), layer.id],
          seconds: local.seconds,
          ancestors,
        });
    }
  }
  visit(doc.layers, time, []);
  return out;
}
