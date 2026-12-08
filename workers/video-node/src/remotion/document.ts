import { validateLayerTransition, type LayerTransition } from './transitions.ts';

// 编排只定义对象身份、图层关系、外层时间/变换和源码引用；绘制与动画由原生实现负责。
export interface Composition {
  version: 1;
  id: string;
  name: string;
  width: number;
  height: number;
  fps: number;
  duration: number; // 秒；帧号只在渲染边界换算
  sources: Record<string, CompositionSource>;
  tracks?: CompositionTrack[];
  layers: CompositionLayer[]; // 从底到顶，组内沿用同一顺序
}
export interface CompositionTrack {
  id: string;
  order?: number;
  hidden?: boolean;
  muted?: boolean;
  solo?: boolean;
}
export type CompositionSource =
  | { kind: 'image' | 'video' | 'audio'; path: string; width?: number; height?: number; duration?: number }
  | { kind: 'text'; text: string; style?: Record<string, string | number> }
  | { kind: 'composition'; path: string }
  | { kind: 'code'; path: string; export: string };
export type JsonValue =
  | null
  | boolean
  | number
  | string
  | JsonValue[]
  | { [key: string]: JsonValue };
export interface LayerTransform {
  x?: number;
  y?: number;
  scaleX?: number;
  scaleY?: number;
  rotation?: number;
  opacity?: number;
}
export type LayerAudio = { volume?: number; muted?: boolean; fadeIn?: number; fadeOut?: number };
export interface CompositionLayer {
  id: string;
  name: string;
  trackId?: string;
  locked?: boolean;
  time: { start: number; duration: number; in?: number; rate?: number };
  hidden?: boolean;
  transform?: LayerTransform;
  audio?: LayerAudio;
  transitionIn?: LayerTransition;
  transitionOut?: LayerTransition;
  source?: string;
  props?: Record<string, JsonValue>;
  children?: CompositionLayer[];
}
export interface CompositionProblem {
  path: string;
  message: string;
}
const ID = /^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,95}$/;
const forbidden = new Set(['__proto__', 'prototype', 'constructor']);
export const validCompositionId = (v: unknown): v is string =>
  typeof v === 'string' && ID.test(v) && !forbidden.has(v);
/** 所有引用使用项目相对路径；拒绝盘符、UNC、回退、控制符和 Windows 别名。 */
export function compositionPath(v: unknown): v is string {
  return (
    typeof v === 'string' &&
    v.length > 0 &&
    v.length <= 1024 &&
    !/[\\:\x00-\x1f?#]/.test(v) &&
    v
      .split('/')
      .every(
        (p) =>
          !!p &&
          p !== '.' &&
          p !== '..' &&
          !/[. ]$/.test(p) &&
          !/^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i.test(p),
      )
  );
}
const object = (v: unknown): v is Record<string, unknown> =>
  !!v &&
  typeof v === 'object' &&
  !Array.isArray(v) &&
  (Object.getPrototypeOf(v) === Object.prototype || Object.getPrototypeOf(v) === null);
const finite = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);
const MAX_LAYERS = 10000,
  MAX_DEPTH = 32;

export const LAYER_PATCH_KEYS = [
  'name',
  'time',
  'hidden',
  'transform',
  'source',
  'props',
  'audio',
  'transitionIn',
  'transitionOut',
];
export const LAYER_KEYS = ['id', ...LAYER_PATCH_KEYS, 'trackId', 'locked', 'children'];

export function validateLayerAudio(value: unknown, at: string): CompositionProblem[] {
  if (!object(value)) return [{ path: at, message: '需要图层音频对象' }];
  const problems: CompositionProblem[] = [];
  for (const [key, v] of Object.entries(value)) {
    const path = at + '/' + key;
    if (key === 'muted') {
      if (typeof v !== 'boolean') problems.push({ path, message: '静音须为布尔值' });
    } else if (key === 'volume' || key === 'fadeIn' || key === 'fadeOut') {
      const max = key === 'volume' ? 4 : 600;
      if (!finite(v) || v < 0 || v > max)
        problems.push({ path, message: `须为 0–${max} 的有限数` });
    } else problems.push({ path, message: '未知音频字段' });
  }
  return problems;
}

export function validateLayerEffects(
  layer: Record<string, unknown>,
  at: string,
): CompositionProblem[] {
  const problems = layer.audio === undefined ? [] : validateLayerAudio(layer.audio, at + '/audio');
  for (const key of ['transitionIn', 'transitionOut'])
    if (layer[key] !== undefined)
      problems.push(...validateLayerTransition(layer[key], at + '/' + key));
  return problems;
}

export function validateComposition(value: unknown): CompositionProblem[] {
  const errors: CompositionProblem[] = [];
  const add = (path: string, message: string) => errors.push({ path, message });
  const fields = (v: Record<string, unknown>, allowed: string[], at: string) => {
    for (const key of Object.keys(v))
      if (!allowed.includes(key))
        add(`${at}/${key}`, '未知编排字段；实现内部数据请放在 props 或源码中');
  };
  const name = (v: unknown, at: string) => {
    if (typeof v !== 'string' || !v.trim() || v.length > 200) add(at, '需要可读名称（1–200 字符）');
  };
  if (!object(value)) return [{ path: '', message: '需要合成对象' }];
  fields(
    value,
    ['version', 'id', 'name', 'width', 'height', 'fps', 'duration', 'sources', 'layers', 'tracks'],
    '',
  );
  if (value.version !== 1) add('/version', '不支持的合成版本');
  if (!validCompositionId(value.id)) add('/id', '合成 ID 无效');
  name(value.name, '/name');
  for (const key of ['width', 'height'] as const) {
    const val = value[key];
    if (typeof val !== 'number' || !Number.isInteger(val) || val < 1 || val > 16384)
      add('/' + key, '画幅须为 1–16384 的整数');
  }
  if (!finite(value.fps) || value.fps <= 0 || value.fps > 240)
    add('/fps', '帧率须大于 0 且不超过 240');
  if (!finite(value.duration) || value.duration <= 0 || value.duration > 86400)
    add('/duration', '时长须大于 0 且不超过一天');
  const sources = object(value.sources) ? value.sources : {};
  if (value.tracks !== undefined && (!Array.isArray(value.tracks) || !value.tracks.every((track) =>
    object(track) && validCompositionId(track.id) &&
    (track.order === undefined || finite(track.order)) &&
    ['hidden', 'muted', 'solo'].every((key) => track[key] === undefined || typeof track[key] === 'boolean')
  ))) add('/tracks', '需要带有效 ID 的轨道数组');
  if (!object(value.sources)) add('/sources', '需要来源字典');
  if (Object.keys(sources).length > MAX_LAYERS) add('/sources', '来源数量超限');
  for (const [id, source] of Object.entries(sources).slice(0, MAX_LAYERS)) {
    const at = '/sources/' + id;
    if (!validCompositionId(id)) add(at, '来源 ID 无效');
    if (!object(source)) {
      add(at, '需要来源对象');
      continue;
    }
    if (source.kind === 'text') {
      fields(source, ['kind', 'text', 'style'], at);
      if (typeof source.text !== 'string') add(at + '/text', '需要文本');
      if (source.style !== undefined && (!object(source.style) ||
        !Object.values(source.style).every((v) => typeof v === 'string' || finite(v)))) {
        add(at + '/style', '需要文本样式');
      }
      continue;
    }
    const keys = ['kind', 'path'];
    if (source.kind === 'code') keys.push('export');
    if (['image', 'audio', 'video'].includes(String(source.kind))) keys.push('duration', 'width', 'height');
    fields(source, keys, at);
    if (
      typeof source.kind !== 'string' ||
      !['image', 'video', 'audio', 'composition', 'code'].includes(source.kind)
    )
      add(at + '/kind', '不支持的来源类型');
    if (!compositionPath(source.path)) add(at + '/path', '需要安全的项目相对路径');
    else if (source.kind === 'composition' && !/\.composition\.json$/i.test(source.path))
      add(at + '/path', '子合成须引用 .composition.json');
    if (
      source.kind === 'code' &&
      (typeof source.export !== 'string' || !/^[a-zA-Z_$][\w$]*$/.test(source.export))
    )
      add(at + '/export', '需要源码导出名称');
  }
  let total = 0,
    jsonNodes = 0;
  const seen = new Set<string>();
  function json(v: unknown, at: string, depth = 0) {
    if (++jsonNodes > 100000 || depth > MAX_DEPTH) {
      if (jsonNodes === 100001 || depth === MAX_DEPTH + 1) add(at, '参数结构超限');
      return;
    }
    if (v === null || typeof v === 'boolean' || typeof v === 'string' || finite(v)) return;
    if (Array.isArray(v)) {
      for (let i = 0; i < v.length && jsonNodes <= 100000; i++) json(v[i], at + '/' + i, depth + 1);
      return;
    }
    if (object(v)) {
      for (const [k, x] of Object.entries(v)) {
        if (forbidden.has(k)) add(at + '/' + k, '不支持的参数键');
        json(x, at + '/' + k, depth + 1);
      }
      return;
    }
    add(at, '参数须为有限 JSON 值');
  }
  function layers(v: unknown, at: string, depth = 0) {
    if (!Array.isArray(v)) {
      add(at, '需要图层数组');
      return;
    }
    if (depth > MAX_DEPTH) {
      add(at, '图层嵌套超限');
      return;
    }
    for (let i = 0; i < v.length; i++) {
      if (++total > MAX_LAYERS) {
        add(at, '图层数量超限');
        return;
      }
      const layer = v[i],
        p = at + '/' + i;
      if (!object(layer)) {
        add(p, '需要图层对象');
        continue;
      }
      fields(layer, LAYER_KEYS, p);
      errors.push(...validateLayerEffects(layer, p));
      if (!validCompositionId(layer.id)) add(p + '/id', '图层 ID 无效或重复');
      else {
        if (seen.has(layer.id)) add(p + '/id', '图层 ID 无效或重复');
        seen.add(layer.id);
      }
      name(layer.name, p + '/name');
      if (layer.trackId !== undefined && !validCompositionId(layer.trackId)) add(p + '/trackId', '轨道 ID 无效');
      if (!object(layer.time)) add(p + '/time', '需要外层时间区间');
      else {
        fields(layer.time, ['start', 'duration', 'in', 'rate'], p + '/time');
        if (!finite(layer.time.start)) add(p + '/time/start', '起点须为有限秒数');
        if (!finite(layer.time.duration) || layer.time.duration <= 0)
          add(p + '/time/duration', '时长须大于 0');
        if (layer.time.in !== undefined && (!finite(layer.time.in) || layer.time.in < 0))
          add(p + '/time/in', '源入点须为非负秒数');
        if (layer.time.rate !== undefined && (!finite(layer.time.rate) || layer.time.rate === 0))
          add(p + '/time/rate', '倍率须为有限非零数');
      }
      if (layer.hidden !== undefined && typeof layer.hidden !== 'boolean')
        add(p + '/hidden', '可见性须为布尔值');
      if (layer.transform !== undefined) {
        if (!object(layer.transform)) add(p + '/transform', '需要外层变换对象');
        else {
          fields(
            layer.transform,
            ['x', 'y', 'scaleX', 'scaleY', 'rotation', 'opacity'],
            p + '/transform',
          );
          for (const [k, x] of Object.entries(layer.transform))
            if (!finite(x) || (k === 'opacity' && (x < 0 || x > 1)))
              add(p + '/transform/' + k, '变换须为有限数；透明度范围为 0–1');
        }
      }
      if (layer.props !== undefined) {
        if (!object(layer.props)) add(p + '/props', '需要参数对象');
        else json(layer.props, p + '/props');
      }
      if (layer.children !== undefined) {
        if (layer.source !== undefined || layer.props !== undefined)
          add(p, '组只组织子层，不同时绑定源码或参数');
        layers(layer.children, p + '/children', depth + 1);
      } else if (!validCompositionId(layer.source) || !Object.hasOwn(sources, layer.source))
        add(p + '/source', '图层须引用已声明来源，或提供 children 作为组');
    }
  }
  layers(value.layers, '/layers');
  return errors;
}

export function parseComposition(value: unknown): Composition {
  const errors = validateComposition(value);
  if (errors.length)
    throw Object.assign(new Error(errors.map((e) => `${e.path}: ${e.message}`).join('\n')), {
      code: 'invalid_composition',
      problems: errors,
    });
  return structuredClone(value) as Composition;
}

export function findLayer(
  doc: Composition,
  id: string,
): {
  layer: CompositionLayer;
  siblings: CompositionLayer[];
  index: number;
  ancestors: CompositionLayer[];
} | null {
  function visit(
    list: CompositionLayer[],
    ancestors: CompositionLayer[],
  ): ReturnType<typeof findLayer> {
    for (let index = 0; index < list.length; index++) {
      const layer = list[index];
      if (layer.id === id) return { layer, siblings: list, index, ancestors };
      const found = layer.children && visit(layer.children, [...ancestors, layer]);
      if (found) return found;
    }
    return null;
  }
  return visit(doc.layers, []);
}

function canonicalJson(value: unknown): string {
  if (value === null || typeof value !== 'object') return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(',')}]`;
  const rec = value as Record<string, unknown>;
  const keys = Object.keys(rec)
    .filter((k) => rec[k] !== undefined)
    .sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${canonicalJson(rec[k])}`).join(',')}}`;
}

function fastHash128(text: string): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b9;
  let h3 = 0x85ebca6b;
  let h4 = 0xc2b2ae35;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193);
    h2 = Math.imul(h2 ^ ((c + i) & 0xffff), 0x85ebca6b);
    h3 = Math.imul(h3 ^ ((c << 3) ^ (i >>> 1)), 0xc2b2ae35);
    h4 = Math.imul(h4 ^ ((c * 31) ^ i), 0x27d4eb2f);
  }
  const hex = (n: number) => (n >>> 0).toString(16).padStart(8, '0');
  return `v2:${text.length}:${hex(h1)}${hex(h2)}${hex(h3)}${hex(h4)}`;
}

/**
 * 计算整片或单层 / 单组隔离渲染的确定性视觉指纹：
 * - 单层模式忽略目标层与祖先链的 hidden/name 以及无关兄弟层，避免切换隐藏或编辑其它层导致全时间线缩略图失效；
 * - 单组模式保留组内子层的 hidden 与顺序；
 * - 嵌套子合成递归纳入其视觉签名，并附加 externalTag / sourceHashes 覆盖磁盘源码变更。
 */
export function layerVisualSignature(
  rootEntry: string,
  lookupDoc: (path: string) => Composition | undefined,
  opts: {
    layerId?: string;
    sourceHashes?: Record<string, string>;
    externalTag?: string;
  } = {},
): string {
  const normRel = (p: string) =>
    String(p || '')
      .trim()
      .replace(/\\/g, '/')
      .replace(/^(\.\/)+/, '');
  const getDoc = (p: string) => lookupDoc(p) ?? lookupDoc(normRel(p));
  const getSourceHash = (p: string) =>
    opts.sourceHashes ? (opts.sourceHashes[p] ?? opts.sourceHashes[normRel(p)] ?? '') : undefined;
  const normTime = (t: CompositionLayer['time']) => [t.start, t.duration, t.in ?? 0, t.rate ?? 1];
  const normTransform = (tr?: LayerTransform) => [
    tr?.x ?? 0,
    tr?.y ?? 0,
    tr?.scaleX ?? 1,
    tr?.scaleY ?? 1,
    tr?.rotation ?? 0,
    tr?.opacity ?? 1,
  ];
  const serializeComp = (
    compPath: string,
    targetLayerId: string | undefined,
    seenComps: Set<string>,
  ): unknown => {
    const doc = getDoc(compPath);
    if (!doc) {
      if (seenComps.size === 0) return null;
      const missingHash = getSourceHash(compPath);
      return {
        missing: normRel(compPath),
        ...(missingHash !== undefined ? { h: missingHash } : {}),
      };
    }
    const normCompPath = normRel(compPath);
    if (seenComps.has(normCompPath)) return { cycle: normCompPath };
    const nextSeen = new Set(seenComps);
    nextSeen.add(normCompPath);
    const usedSources = new Set<string>();
    const serializeLayer = (layer: CompositionLayer, includeHidden: boolean): unknown => {
      if (layer.source) usedSources.add(layer.source);
      return {
        id: layer.id,
        ...(includeHidden ? { h: Boolean(layer.hidden) } : {}),
        t: normTime(layer.time),
        tr: normTransform(layer.transform),
        transitionIn: layer.transitionIn,
        transitionOut: layer.transitionOut,
        ...(layer.source ? { s: layer.source } : {}),
        ...(layer.props !== undefined ? { p: layer.props } : {}),
        ...(layer.children
          ? { c: layer.children.map((child) => serializeLayer(child, true)) }
          : {}),
      };
    };

    let body: unknown;
    if (targetLayerId) {
      const found = findLayer(doc, targetLayerId);
      if (!found) return null;
      body = {
        ancestors: found.ancestors.map((a) => ({
          id: a.id,
          t: normTime(a.time),
          tr: normTransform(a.transform),
          transitionIn: a.transitionIn,
          transitionOut: a.transitionOut,
        })),
        target: serializeLayer(found.layer, false),
      };
    } else {
      body = {
        layers: doc.layers.map((l) => serializeLayer(l, true)),
      };
    }

    const sources: Record<string, unknown> = {};
    for (const sid of [...usedSources].sort()) {
      const src = doc.sources[sid];
      if (!src) continue;
      if (src.kind === 'composition') {
        sources[sid] = {
          k: 'composition',
          p: normRel(src.path),
          sub: serializeComp(src.path, undefined, nextSeen),
        };
      } else if (src.kind === 'code') {
        const sh = getSourceHash(src.path);
        sources[sid] = {
          k: 'code',
          p: normRel(src.path),
          e: src.export,
          ...(sh !== undefined ? { h: sh } : {}),
        };
      } else if (src.kind === 'text') {
        sources[sid] = src;
      } else {
        const sh = getSourceHash(src.path);
        sources[sid] = {
          k: src.kind,
          p: normRel(src.path),
          ...(sh !== undefined ? { h: sh } : {}),
        };
      }
    }

    return {
      canvas: [doc.width, doc.height, doc.fps, doc.duration],
      body,
      sources,
    };
  };

  const payload = serializeComp(rootEntry, opts.layerId, new Set());
  if (payload === null) return '';
  const canonical = canonicalJson({
    entry: rootEntry,
    layerId: opts.layerId ?? '',
    ext: opts.externalTag ?? '',
    payload,
  });
  return fastHash128(canonical);
}
