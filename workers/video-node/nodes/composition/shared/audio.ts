import type { Composition, CompositionLayer } from './document.ts';

export interface AudioSpan {
  id: string;
  path: string;
  kind: 'audio' | 'video';
  start: number;
  end: number;
  in: number;
  rate: number;
  volume: number;
  muted: boolean;
  /** 合成输出时钟秒数，已计入祖先倍率与裁剪。 */
  fadeIn: number;
  fadeOut: number;
}

export interface LayerCapabilities {
  hasCode: boolean;
  hasCamera: boolean;
  hasComplexEffects: boolean;
  audioSpans: AudioSpan[];
}

export type CompositionDocLoader = (path: string) => Composition | undefined | null;

const normalizePath = (p: string) =>
  String(p || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/)+/, '');
const pathKey = (p: string) => {
  const norm = normalizePath(p);
  return typeof process !== 'undefined' && process.platform === 'win32' ? norm.toLowerCase() : norm;
};

export function evaluateLayerCapabilities(
  rootPath: string,
  loadDoc: CompositionDocLoader,
  maxDepth = 16,
): LayerCapabilities {
  const audioSpans: AudioSpan[] = [];
  let hasCode = false;
  let hasCamera = false;
  let hasComplexEffects = false;

  const rootNorm = normalizePath(rootPath);
  const rootDoc = loadDoc(rootNorm) ?? loadDoc(rootPath);
  if (!rootDoc) {
    return { hasCode, hasCamera, hasComplexEffects, audioSpans };
  }

  function visitLayers(
    doc: Composition,
    layers: CompositionLayer[],
    clipStart: number,
    clipEnd: number,
    origin: number,
    slope: number,
    parentGain: number,
    parentMuted: boolean,
    pathStack: string[],
    layerPath: string[],
    visitedKeys: Set<string>,
    depth: number,
  ) {
    if (!(clipEnd - clipStart > 1e-4) || Math.abs(slope) <= 1e-6) return;
    for (const layer of layers) {
      if (!layer || layer.hidden) continue;
      if (
        !layer.time ||
        !Number.isFinite(layer.time.start) ||
        !Number.isFinite(layer.time.duration) ||
        layer.time.duration <= 0
      )
        continue;

      const tA = (layer.time.start - origin) / slope;
      const tB = (layer.time.start + layer.time.duration - origin) / slope;
      const rootStart = Math.max(clipStart, Math.min(tA, tB));
      const rootEnd = Math.min(clipEnd, Math.max(tA, tB));
      if (!(rootEnd - rootStart > 1e-4)) continue;

      const layerRate =
        typeof layer.time.rate === 'number' &&
        Number.isFinite(layer.time.rate) &&
        layer.time.rate !== 0
          ? layer.time.rate
          : 1;
      const layerIn =
        typeof layer.time.in === 'number' && Number.isFinite(layer.time.in) && layer.time.in >= 0
          ? layer.time.in
          : 0;
      const childOrigin = layerIn + (origin - layer.time.start) * layerRate;
      const childSlope = slope * layerRate;

      const layerMuted = parentMuted || layer.audio?.muted === true;
      const childGain = parentGain * (layer.audio?.volume ?? 1);

      const blendMode =
        typeof layer.props?.blendMode === 'string'
          ? layer.props.blendMode.trim().toLowerCase()
          : '';
      const filter =
        typeof layer.props?.filter === 'string' ? layer.props.filter.trim().toLowerCase() : '';
      if ((blendMode && blendMode !== 'normal') || (filter && filter !== 'none')) {
        hasComplexEffects = true;
      }

      const nextLayerPath = [...layerPath, layer.id];
      if (layer.children) {
        visitLayers(
          doc,
          layer.children,
          rootStart,
          rootEnd,
          childOrigin,
          childSlope,
          childGain,
          layerMuted,
          pathStack,
          nextLayerPath,
          visitedKeys,
          depth,
        );
        continue;
      }

      const src = layer.source ? doc.sources[layer.source] : undefined;
      if (!src) continue;

      const srcKind = (src as { kind: string }).kind;
      if (srcKind === 'code') {
        hasCode = true;
        continue;
      }
      if (srcKind === 'camera') {
        hasCamera = true;
        continue;
      }

      if (src.kind === 'composition') {
        const subNorm = normalizePath(src.path);
        const subKey = pathKey(subNorm);
        if (depth >= maxDepth || visitedKeys.has(subKey)) continue;
        const subDoc = loadDoc(subNorm) ?? loadDoc(src.path);
        if (!subDoc || !Number.isFinite(subDoc.duration) || subDoc.duration <= 0) continue;
        const subA = (0 - childOrigin) / childSlope;
        const subB = (subDoc.duration - childOrigin) / childSlope;
        const subRootStart = Math.max(rootStart, Math.min(subA, subB));
        const subRootEnd = Math.min(rootEnd, Math.max(subA, subB));
        if (!(subRootEnd - subRootStart > 1e-4)) continue;
        const nextVisited = new Set(visitedKeys);
        nextVisited.add(subKey);
        visitLayers(
          subDoc,
          subDoc.layers,
          subRootStart,
          subRootEnd,
          childOrigin,
          childSlope,
          childGain,
          layerMuted,
          [...pathStack, subNorm],
          nextLayerPath,
          nextVisited,
          depth + 1,
        );
        continue;
      }

      if (
        (src.kind === 'audio' || src.kind === 'video') &&
        src.path &&
        !layerMuted &&
        childGain > 0 &&
        Math.abs(childSlope) > 1e-4
      ) {
        const mediaAtStart = childOrigin + childSlope * rootStart;
        // 父时钟倒放时，图层的尾端先出声。淡变在裁剪后的区间中保持原时长占比。
        const fade = (seconds = 0) =>
          (Math.max(0, Math.min(layer.time.duration, seconds)) / layer.time.duration) *
          (rootEnd - rootStart);
        audioSpans.push({
          id: `${pathStack.join('>')}/${nextLayerPath.join('/')}@${normalizePath(src.path)}`,
          path: normalizePath(src.path),
          kind: src.kind,
          start: rootStart,
          end: rootEnd,
          in: mediaAtStart,
          rate: childSlope,
          volume: childGain,
          muted: false,
          fadeIn: fade(slope > 0 ? layer.audio?.fadeIn : layer.audio?.fadeOut),
          fadeOut: fade(slope > 0 ? layer.audio?.fadeOut : layer.audio?.fadeIn),
        });
      }
    }
  }

  visitLayers(
    rootDoc,
    rootDoc.layers,
    0,
    rootDoc.duration,
    0,
    1,
    1,
    false,
    [rootNorm],
    [],
    new Set([pathKey(rootNorm)]),
    0,
  );

  return { hasCode, hasCamera, hasComplexEffects, audioSpans };
}

export function collectAudioSpans(
  rootPath: string,
  loadDoc: CompositionDocLoader,
  maxDepth = 16,
): AudioSpan[] {
  return evaluateLayerCapabilities(rootPath, loadDoc, maxDepth).audioSpans;
}
