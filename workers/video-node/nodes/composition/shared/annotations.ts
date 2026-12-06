import { compositionPath, findLayer, validCompositionId } from './document.ts';
import type { Composition, CompositionLayer, CompositionSource } from './document.ts';
import { layerTime } from './clock.ts';
import { locateCompositionTarget, type CompositionLoader, type InstanceStep } from './graph.ts';

export interface CompositionLayerRegion {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface CompositionLayerAnchor {
  kind: 'composition:layer';
  instancePath: InstanceStep[];
  compositionPath?: string;
  layerId: string;
  layerName?: string;
  sourcePath?: string;
  frame?: number;
  time?: number;
  region?: CompositionLayerRegion;
  docHash?: string;
  codeHash?: string;
}

export interface CompositionFrameAnchor {
  kind: 'composition:frame';
  compositionPath: string;
  compositionName?: string;
  frame?: number;
  time?: number;
  region?: CompositionLayerRegion;
  docHash?: string;
}

const ANCHOR_BYTES_LIMIT = 1800;
const HASH_RE = /^[a-zA-Z0-9_-]{4,64}$/;
const normalizePosix = (p: string) =>
  String(p || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/)+/, '');
const pathKey = (p: string) => {
  const norm = normalizePosix(p);
  return typeof process !== 'undefined' && process.platform === 'win32' ? norm.toLowerCase() : norm;
};
const num01 = (v: unknown) =>
  Math.min(1, Math.max(0, Math.round((Number(v) || 0) * 10000) / 10000));
const pct = (v: number) => `${Math.round(v * 100)}%`;
const err400 = (msg: string) => Object.assign(new Error(msg), { status: 400 });

const isPlainObj = (v: unknown): v is Record<string, unknown> =>
  !!v && typeof v === 'object' && !Array.isArray(v);

function cleanSafePath(v: unknown, label: string): string {
  if (typeof v !== 'string') throw err400(`${label} 必须是字符串`);
  const norm = normalizePosix(v);
  if (
    !compositionPath(norm) ||
    norm.split('/').some((part) => part.startsWith('.') || part === 'node_modules')
  ) {
    throw err400(`${label} 不是安全的项目相对路径`);
  }
  return norm;
}

export function cleanCompositionLayerAnchor(raw: unknown): Omit<CompositionLayerAnchor, 'kind'> {
  if (!isPlainObj(raw)) throw err400('composition:layer 锚点必须是对象');

  let instancePath: InstanceStep[] = [];
  if (raw.instancePath !== undefined) {
    if (
      !Array.isArray(raw.instancePath) ||
      raw.instancePath.length === 0 ||
      raw.instancePath.length > 16
    ) {
      throw err400('composition:layer 的 instancePath 须为 1–16 步数组');
    }
    instancePath = raw.instancePath.map((step, i) => {
      if (!isPlainObj(step)) throw err400(`instancePath[${i}] 必须是对象`);
      const composition = cleanSafePath(step.composition, `instancePath[${i}].composition`);
      if (!/\.composition\.json$/i.test(composition)) {
        throw err400(`instancePath[${i}].composition 须为 .composition.json`);
      }
      const layer = typeof step.layer === 'string' ? step.layer.trim() : '';
      if (!validCompositionId(layer)) throw err400(`instancePath[${i}].layer 无效`);
      return { composition, layer };
    });
  }

  let compositionPathVal: string | undefined;
  if (raw.compositionPath !== undefined && raw.compositionPath !== '') {
    compositionPathVal = cleanSafePath(raw.compositionPath, 'compositionPath');
    if (!/\.composition\.json$/i.test(compositionPathVal)) {
      throw err400('compositionPath 须为 .composition.json');
    }
  }

  const rawLayerId = typeof raw.layerId === 'string' ? raw.layerId.trim() : '';
  const layerId = rawLayerId || instancePath.at(-1)?.layer || '';
  if (!validCompositionId(layerId)) {
    throw err400('composition:layer 需要有效的 layerId');
  }

  if (!instancePath.length) {
    if (!compositionPathVal) throw err400('composition:layer 需要 instancePath 或 compositionPath');
    instancePath = [{ composition: compositionPathVal, layer: layerId }];
  } else if (instancePath.at(-1)!.layer !== layerId) {
    throw err400('composition:layer 的 layerId 须与 instancePath 末步一致');
  }
  if (!compositionPathVal) compositionPathVal = instancePath.at(-1)!.composition;

  const out: Omit<CompositionLayerAnchor, 'kind'> = {
    instancePath,
    compositionPath: compositionPathVal,
    layerId,
  };

  if (typeof raw.layerName === 'string' && raw.layerName.trim()) {
    out.layerName = raw.layerName.trim().slice(0, 120);
  }
  if (raw.sourcePath !== undefined && raw.sourcePath !== '') {
    out.sourcePath = cleanSafePath(raw.sourcePath, 'sourcePath');
  }
  if (raw.frame !== undefined && raw.frame !== null && raw.frame !== '') {
    const f = Number(raw.frame);
    if (!Number.isFinite(f) || f < 0) throw err400('composition:layer 的 frame 须为非负有限数');
    out.frame = Math.round(f * 1000) / 1000;
  }
  if (raw.time !== undefined && raw.time !== null && raw.time !== '') {
    const t = Number(raw.time);
    if (!Number.isFinite(t) || t < 0) throw err400('composition:layer 的 time 须为非负有限数');
    out.time = Math.round(t * 10000) / 10000;
  }
  if (raw.region !== undefined && raw.region !== null) {
    if (!isPlainObj(raw.region)) throw err400('composition:layer 的 region 必须是对象');
    const x = num01(raw.region.x);
    const y = num01(raw.region.y);
    const w = Math.min(num01(raw.region.w), Math.round((1 - x) * 10000) / 10000);
    const h = Math.min(num01(raw.region.h), Math.round((1 - y) * 10000) / 10000);
    if (!(w > 0) || !(h > 0)) throw err400('composition:layer 的 region w / h 须大于 0');
    out.region = { x, y, w, h };
  }
  if (typeof raw.docHash === 'string' && HASH_RE.test(raw.docHash.trim())) {
    out.docHash = raw.docHash.trim();
  }
  if (typeof raw.codeHash === 'string' && HASH_RE.test(raw.codeHash.trim())) {
    out.codeHash = raw.codeHash.trim();
  }

  let serializedLen = JSON.stringify({ kind: 'composition:layer', ...out }).length;
  if (serializedLen > ANCHOR_BYTES_LIMIT && out.layerName) {
    out.layerName = out.layerName.slice(0, 48);
    serializedLen = JSON.stringify({ kind: 'composition:layer', ...out }).length;
  }
  if (serializedLen > ANCHOR_BYTES_LIMIT) {
    throw err400('composition:layer 锚点超出长度上限');
  }
  return out;
}

export function parseCompositionLayerAnchor(raw: unknown): CompositionLayerAnchor | null {
  if (!isPlainObj(raw) || raw.kind !== 'composition:layer') return null;
  try {
    return { kind: 'composition:layer', ...cleanCompositionLayerAnchor(raw) };
  } catch {
    return null;
  }
}

export function cleanCompositionFrameAnchor(raw: unknown): Omit<CompositionFrameAnchor, 'kind'> {
  if (!isPlainObj(raw)) throw err400('composition:frame 锚点必须是对象');
  const compositionPathVal = cleanSafePath(raw.compositionPath, 'compositionPath');
  if (!/\.composition\.json$/i.test(compositionPathVal)) {
    throw err400('compositionPath 须为 .composition.json');
  }
  const out: Omit<CompositionFrameAnchor, 'kind'> = {
    compositionPath: compositionPathVal,
  };
  if (typeof raw.compositionName === 'string' && raw.compositionName.trim()) {
    out.compositionName = raw.compositionName.trim().slice(0, 120);
  }
  if (raw.frame !== undefined && raw.frame !== null && raw.frame !== '') {
    const f = Number(raw.frame);
    if (!Number.isFinite(f) || f < 0) throw err400('composition:frame 的 frame 须为非负有限数');
    out.frame = Math.round(f * 1000) / 1000;
  }
  if (raw.time !== undefined && raw.time !== null && raw.time !== '') {
    const t = Number(raw.time);
    if (!Number.isFinite(t) || t < 0) throw err400('composition:frame 的 time 须为非负有限数');
    out.time = Math.round(t * 10000) / 10000;
  }
  if (raw.region !== undefined && raw.region !== null) {
    if (!isPlainObj(raw.region)) throw err400('composition:frame 的 region 必须是对象');
    const x = num01(raw.region.x);
    const y = num01(raw.region.y);
    const w = Math.min(num01(raw.region.w), Math.round((1 - x) * 10000) / 10000);
    const h = Math.min(num01(raw.region.h), Math.round((1 - y) * 10000) / 10000);
    if (!(w > 0) || !(h > 0)) throw err400('composition:frame 的 region w / h 须大于 0');
    out.region = { x, y, w, h };
  }
  if (typeof raw.docHash === 'string' && HASH_RE.test(raw.docHash.trim())) {
    out.docHash = raw.docHash.trim();
  }
  if (JSON.stringify({ kind: 'composition:frame', ...out }).length > ANCHOR_BYTES_LIMIT) {
    throw err400('composition:frame 锚点超出长度上限');
  }
  return out;
}

export function parseCompositionFrameAnchor(raw: unknown): CompositionFrameAnchor | null {
  if (!isPlainObj(raw) || raw.kind !== 'composition:frame') return null;
  try {
    return { kind: 'composition:frame', ...cleanCompositionFrameAnchor(raw) };
  } catch {
    return null;
  }
}

export function describeCompositionFrameAnchor(a: Record<string, unknown>): string {
  const name =
    typeof a.compositionName === 'string' && a.compositionName.trim()
      ? a.compositionName.trim()
      : '整片画面';
  const parts: string[] = [name];
  if (typeof a.frame === 'number' && Number.isFinite(a.frame)) {
    parts.push(`${Math.round(a.frame * 100) / 100}f`);
  } else if (typeof a.time === 'number' && Number.isFinite(a.time)) {
    parts.push(`${Math.round(a.time * 100) / 100}s`);
  }
  if (isPlainObj(a.region)) {
    const r = a.region as Record<string, unknown>;
    const x = Number(r.x),
      y = Number(r.y),
      w = Number(r.w),
      h = Number(r.h);
    if ([x, y, w, h].every(Number.isFinite) && w > 0 && h > 0) {
      parts.push(`区域 (${pct(x)},${pct(y)},${pct(w)}×${pct(h)})`);
    }
  } else {
    parts.push('整帧');
  }
  return parts.join(' · ');
}

export function formatInstancePath(steps: InstanceStep[] | undefined): string {
  if (!Array.isArray(steps) || !steps.length) return '';
  return steps
    .map((s) => {
      const base = s.composition.split('/').pop() || s.composition;
      return `${base.replace(/\.composition\.json$/i, '')}#${s.layer}`;
    })
    .join(' › ');
}

export function describeCompositionLayerAnchor(a: Record<string, unknown>): string {
  const layer =
    typeof a.layerName === 'string' && a.layerName.trim()
      ? a.layerName.trim()
      : typeof a.layerId === 'string'
        ? a.layerId
        : '未知图层';
  const parts: string[] = [`图层「${layer}」`];
  const steps = Array.isArray(a.instancePath) ? (a.instancePath as InstanceStep[]) : [];
  if (steps.length > 1) {
    parts.push(`路径 ${formatInstancePath(steps)}`);
  }
  if (typeof a.frame === 'number' && Number.isFinite(a.frame)) {
    parts.push(`${Math.round(a.frame * 100) / 100}f`);
  } else if (typeof a.time === 'number' && Number.isFinite(a.time)) {
    parts.push(`${Math.round(a.time * 100) / 100}s`);
  }
  if (isPlainObj(a.region)) {
    const r = a.region as Record<string, unknown>;
    const x = Number(r.x),
      y = Number(r.y),
      w = Number(r.w),
      h = Number(r.h);
    if ([x, y, w, h].every(Number.isFinite) && w > 0 && h > 0) {
      parts.push(`区域 (${pct(x)},${pct(y)},${pct(w)}×${pct(h)})`);
    }
  }
  if (typeof a.sourcePath === 'string' && a.sourcePath.trim()) {
    const base = a.sourcePath.split('/').pop() || a.sourcePath;
    parts.push(base);
  }
  return parts.join(' · ');
}

export interface ResolvedCompositionAnchorTarget {
  docPath: string;
  doc: Composition;
  layer: CompositionLayer;
  source: CompositionSource | null;
  localTime: number;
  localFrame: number;
  cumulativeRate: number;
  active: boolean;
}

export function resolveInstancePathInProject(
  root: string,
  anchor: Pick<CompositionLayerAnchor, 'instancePath' | 'time' | 'frame'>,
  load: CompositionLoader,
): ResolvedCompositionAnchorTarget {
  const located = locateCompositionTarget(root, anchor.instancePath, load);
  const rootDoc = load(root);
  const rootTime =
    typeof anchor.time === 'number' && Number.isFinite(anchor.time)
      ? anchor.time
      : typeof anchor.frame === 'number' && Number.isFinite(anchor.frame) && rootDoc.fps > 0
        ? anchor.frame / rootDoc.fps
        : 0;

  let curTime = rootTime;
  let cumulativeRate = 1;
  let active = rootTime >= 0 && rootTime < rootDoc.duration;
  let compSeconds = rootTime;

  for (let i = 0; i < anchor.instancePath.length; i++) {
    const step = anchor.instancePath[i];
    const stepDoc = load(step.composition);
    if (i === 0 || pathKey(step.composition) !== pathKey(anchor.instancePath[i - 1].composition)) {
      compSeconds = curTime;
      active = active && curTime >= 0 && curTime < stepDoc.duration;
    }
    const found = findLayer(stepDoc, step.layer)!;
    const lt = layerTime(found.layer, curTime);
    active = active && lt.active;
    curTime = lt.seconds;
    cumulativeRate *= found.layer.time.rate ?? 1;
  }

  let targetSeconds = compSeconds;
  let targetFps = located.doc.fps;
  if (located.source?.kind === 'composition') {
    const childDoc = load(located.source.path);
    targetSeconds = curTime;
    targetFps = childDoc.fps;
  }

  const localTime = Math.round(targetSeconds * 1e6) / 1e6;
  const localFrame = Math.round(targetSeconds * targetFps * 1e6) / 1e6;

  return {
    docPath: located.composition,
    doc: located.doc,
    layer: located.layer,
    source: located.source,
    localTime,
    localFrame,
    cumulativeRate,
    active,
  };
}
