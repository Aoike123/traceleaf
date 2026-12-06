import {
  findLayer,
  LAYER_PATCH_KEYS,
  parseComposition,
  validCompositionId,
  validateLayerAudio,
} from './document.ts';
import type { Composition, CompositionLayer, CompositionSource, LayerAudio } from './document.ts';
import { validateLayerTransition, type LayerTransition } from './transitions.ts';

export type CompositionCommand =
  | { op: 'insert'; layer: CompositionLayer; parent?: string; index?: number }
  | { op: 'remove'; id: string }
  | { op: 'move'; id: string; parent?: string; index?: number }
  | { op: 'update'; id: string; patch: Partial<Omit<CompositionLayer, 'id' | 'children'>> }
  | { op: 'source'; id: string; value: CompositionSource | null }
  | {
      op: 'settings';
      patch: Partial<Pick<Composition, 'name' | 'width' | 'height' | 'fps' | 'duration'>>;
    };
const fail = (message: string): never => {
  throw Object.assign(new Error(message), { code: 'invalid_command' });
};

/** 所有命令先作用于副本并验证；中途失败不改变原文档。UI 与工具使用同一入口。 */
export function applyCompositionCommands(
  input: Composition,
  commands: CompositionCommand[],
): Composition {
  const doc = parseComposition(input);
  if (!Array.isArray(commands) || commands.length === 0 || commands.length > 1000)
    fail('需要 1–1000 条命令');
  function target(id: string) {
    const found = findLayer(doc, id);
    return found || fail('图层不存在：' + id);
  }
  function siblings(parent?: string) {
    return parent === undefined
      ? doc.layers
      : target(parent).layer.children || fail('目标父层不是组');
  }
  function insert(list: CompositionLayer[], layer: CompositionLayer, index?: number) {
    const at = index ?? list.length;
    if (!Number.isInteger(at) || at < 0 || at > list.length) fail('插入位置超出范围');
    list.splice(at, 0, layer);
  }
  for (const command of commands) {
    if (!command || typeof command !== 'object') fail('需要命令对象');
    switch (command.op) {
      case 'insert':
        insert(siblings(command.parent), structuredClone(command.layer), command.index);
        break;
      case 'remove': {
        const t = target(command.id);
        t.siblings.splice(t.index, 1);
        break;
      }
      case 'move': {
        const t = target(command.id);
        if (
          command.parent === t.layer.id ||
          (command.parent && target(command.parent).ancestors.some((a) => a.id === t.layer.id))
        )
          fail('不能将组移入自身或后代');
        const destination = siblings(command.parent);
        t.siblings.splice(t.index, 1);
        insert(destination, t.layer, command.index);
        break;
      }
      case 'update': {
        if (!command.patch || Object.keys(command.patch).some((k) => !LAYER_PATCH_KEYS.includes(k)))
          fail('不可通过 update 改 ID 或层级');
        const layer = target(command.id).layer;
        Object.assign(layer, structuredClone(command.patch));
        for (const key of ['transitionIn', 'transitionOut'] as const)
          if (Object.hasOwn(command.patch, key) && command.patch[key] === undefined)
            delete layer[key];
        break;
      }
      case 'source':
        if (!validCompositionId(command.id)) fail('来源 ID 无效');
        if (command.value === null) delete doc.sources[command.id];
        else doc.sources[command.id] = structuredClone(command.value);
        break;
      case 'settings':
        if (
          !command.patch ||
          Object.keys(command.patch).some(
            (k) => !['name', 'width', 'height', 'fps', 'duration'].includes(k),
          )
        )
          fail('不可通过 settings 改身份或图层');
        Object.assign(doc, structuredClone(command.patch));
        break;
      default:
        fail('未知合成命令');
    }
  }
  return parseComposition(doc);
}

export interface SplitLayerPlan {
  commands: CompositionCommand[];
  leftLayerId: string;
  rightLayerId: string;
  parentId?: string;
  atParent: number;
  leftDuration: number;
  rightDuration: number;
  rightIn: number;
}

const round6 = (n: number) => Math.round(n * 1e6) / 1e6;

type Selection = { ids: string[] };
type BatchTarget = NonNullable<ReturnType<typeof findLayer>>;

function batchTargets(doc: Composition, opts: Selection, keys: string[]): BatchTarget[] {
  if (!opts || Object.keys(opts).some((k) => k !== 'ids' && !keys.includes(k)))
    fail('未知的批量操作参数');
  if (
    !Array.isArray(opts.ids) ||
    !opts.ids.length ||
    opts.ids.length > 1000 ||
    !opts.ids.every(validCompositionId)
  )
    fail('需要 1–1000 个有效图层 ID');
  return [...new Set(opts.ids)].map((id) => findLayer(doc, id) || fail('图层不存在：' + id));
}

function checked(doc: Composition, commands: CompositionCommand[]): CompositionCommand[] {
  applyCompositionCommands(doc, commands);
  return commands;
}

function updateTime(layer: CompositionLayer, time: CompositionLayer['time']): CompositionCommand {
  return { op: 'update', id: layer.id, patch: { time } };
}

// 所有时间操作接受根时间线秒数。保留未裁剪的边界，避免移动时改变素材区间。
function onTimeline({ layer, ancestors }: BatchTarget) {
  let offset = 0;
  let rate = 1;
  for (const parent of ancestors) {
    offset += parent.time.start / rate;
    rate *= parent.time.rate ?? 1;
    offset -= (parent.time.in ?? 0) / rate;
  }
  const first = offset + layer.time.start / rate;
  const last = offset + (layer.time.start + layer.time.duration) / rate;
  const start = Math.min(first, last);
  const duration = layer.time.duration / Math.abs(rate);
  if (!Number.isFinite(start) || !Number.isFinite(duration) || !(duration > 0))
    fail('图层时钟超出可编辑范围');
  return { layer, ancestors, rate, start, duration };
}

function moveOnTimeline(doc: Composition, rows: ReturnType<typeof onTimeline>[], starts: number[]) {
  const deltas = new Map(rows.map((row, i) => [row.layer.id, starts[i] - row.start]));
  return checked(
    doc,
    rows.map(({ layer, rate, ancestors }) => {
      // 子层已经随最近的选中祖先移动，只补剩余位移。
      const ancestor = ancestors.findLast((a) => deltas.has(a.id));
      const delta = deltas.get(layer.id)! - (ancestor ? deltas.get(ancestor.id)! : 0);
      return updateTime(layer, { ...layer.time, start: layer.time.start + delta * rate });
    }),
  );
}

export function buildBatchShiftCommands(
  doc: Composition,
  opts: Selection & {
    deltaSec: number;
    clampToZero?: boolean;
  },
) {
  const rows = batchTargets(doc, opts, ['deltaSec', 'clampToZero']).map(onTimeline);
  if (
    !Number.isFinite(opts.deltaSec) ||
    (opts.clampToZero !== undefined && typeof opts.clampToZero !== 'boolean')
  )
    fail('平移参数无效');
  const earliest = Math.min(...rows.map((r) => r.start));
  const delta = opts.clampToZero ? Math.max(-earliest, opts.deltaSec) : opts.deltaSec;
  return moveOnTimeline(
    doc,
    rows,
    rows.map((row) => row.start + delta),
  );
}

export function buildBatchDeleteCommands(doc: Composition, opts: Selection) {
  const targets = batchTargets(doc, opts, []);
  const ids = new Set(opts.ids);
  return checked(
    doc,
    targets
      .filter((t) => !t.ancestors.some((a) => ids.has(a.id)))
      .map(({ layer }) => ({ op: 'remove', id: layer.id })),
  );
}

export function buildBatchTrimCommands(
  doc: Composition,
  opts: Selection & {
    edge: 'start' | 'end';
    deltaSec: number;
    minDurationSec?: number;
  },
) {
  const rows = batchTargets(doc, opts, ['edge', 'deltaSec', 'minDurationSec']).map(onTimeline);
  const minimum = opts.minDurationSec === undefined ? 1 / doc.fps : opts.minDurationSec;
  if (
    !['start', 'end'].includes(opts.edge) ||
    !Number.isFinite(opts.deltaSec) ||
    !Number.isFinite(minimum) ||
    minimum <= 0
  )
    fail('裁剪参数无效');
  return checked(
    doc,
    rows.map(({ layer, rate, duration }) => {
      const next = duration + (opts.edge === 'end' ? opts.deltaSec : -opts.deltaSec);
      if (next < minimum) fail('裁剪后时长小于最短片段时长：' + layer.id);
      const time = { ...layer.time, duration: next * Math.abs(rate) };
      if ((opts.edge === 'start') === rate > 0) {
        const delta = opts.deltaSec * rate;
        time.start += delta;
        time.in = (time.in ?? 0) + delta * (time.rate ?? 1);
      }
      return updateTime(layer, time);
    }),
  );
}

export function buildBatchAlignCommands(
  doc: Composition,
  opts: Selection & {
    mode: 'start' | 'end' | 'center' | 'distribute' | 'sequence';
    anchorSec?: number;
    gapSec?: number;
  },
) {
  const rows = batchTargets(doc, opts, ['mode', 'anchorSec', 'gapSec']).map(onTimeline);
  if (
    (opts.anchorSec !== undefined && !Number.isFinite(opts.anchorSec)) ||
    (opts.gapSec !== undefined && !Number.isFinite(opts.gapSec))
  )
    fail('对齐时间须为有限秒数');
  const left = Math.min(...rows.map((r) => r.start));
  const right = Math.max(...rows.map((r) => r.start + r.duration));
  switch (opts.mode) {
    case 'start':
      return moveOnTimeline(
        doc,
        rows,
        rows.map(() => opts.anchorSec ?? left),
      );
    case 'end':
      return moveOnTimeline(
        doc,
        rows,
        rows.map((r) => (opts.anchorSec ?? right) - r.duration),
      );
    case 'center':
      return moveOnTimeline(
        doc,
        rows,
        rows.map((r) => (opts.anchorSec ?? (left + right) / 2) - r.duration / 2),
      );
    case 'distribute':
    case 'sequence': {
      rows.sort((a, b) => a.start - b.start);
      const total = rows.reduce((sum, r) => sum + r.duration, 0);
      const gap =
        opts.gapSec ??
        (opts.mode === 'distribute' && rows.length > 1
          ? (right - left - total) / (rows.length - 1)
          : 0);
      let cursor = opts.anchorSec ?? left;
      const starts = rows.map((r) => {
        const start = cursor;
        cursor += r.duration + gap;
        return start;
      });
      return moveOnTimeline(doc, rows, starts);
    }
    default:
      return fail('未知对齐模式');
  }
}

export function buildBatchAudioCommands(doc: Composition, opts: Selection & LayerAudio) {
  const targets = batchTargets(doc, opts, ['volume', 'muted', 'fadeIn', 'fadeOut']);
  const { ids, ...audio } = opts;
  if (!Object.keys(audio).length) fail('需要音频设置');
  const [problem] = validateLayerAudio(audio, 'audio');
  if (problem) fail(problem.path + ' ' + problem.message);
  return checked(
    doc,
    targets.map(({ layer }) => ({
      op: 'update',
      id: layer.id,
      patch: { audio: { ...layer.audio, ...audio } },
    })),
  );
}

export function buildBatchTransitionCommands(
  doc: Composition,
  opts: Selection & {
    transitionIn?: LayerTransition | null;
    transitionOut?: LayerTransition | null;
  },
) {
  const targets = batchTargets(doc, opts, ['transitionIn', 'transitionOut']);
  const patch: Pick<CompositionLayer, 'transitionIn' | 'transitionOut'> = {};
  for (const key of ['transitionIn', 'transitionOut'] as const) {
    const value = opts[key];
    if (value === undefined) continue;
    if (value === null) {
      // 批量请求用 null 清除；内存命令显式移除可选字段，持久化文档中不保留 null。
      patch[key] = undefined;
    } else {
      const [problem] = validateLayerTransition(value, key);
      if (problem) fail(problem.path + ' ' + problem.message);
      patch[key] = { ...value };
    }
  }
  if (!Object.keys(patch).length) fail('需要转场设置');
  return checked(
    doc,
    targets.map(({ layer }) => ({ op: 'update', id: layer.id, patch })),
  );
}

/** 在父时钟时间 atParent 处切分图层，生成原子性的 [update, insert] 命令序列。 */
export function buildSplitLayerCommands(
  input: Composition,
  opts: {
    id: string;
    atParent: number;
    newId: (sourceLayer: CompositionLayer) => string;
    minSegmentSec?: number;
    parentScale?: number;
  },
): SplitLayerPlan {
  const doc = parseComposition(input);
  const found = findLayer(doc, opts.id) || fail('图层不存在：' + opts.id);
  const layer = found.layer;
  if (!Number.isFinite(opts.atParent)) fail('切分时间无效');
  const scale = Number.isFinite(opts.parentScale) && opts.parentScale! > 0 ? opts.parentScale! : 1;
  const minSec =
    Number.isFinite(opts.minSegmentSec) && opts.minSegmentSec! > 0 ? opts.minSegmentSec! : 0.2;
  const t0 = layer.time.start;
  const dur = layer.time.duration;
  const t1 = t0 + dur;
  const rate = layer.time.rate ?? 1;
  const in0 = layer.time.in ?? 0;
  const at = round6(opts.atParent);
  if (!(at > t0 && at < t1)) fail('请将播放头移到该图层时间范围内再切分');

  const leftDur = round6(at - t0);
  const rightDur = round6(t1 - at);
  // at 和两段时长各舍入一次，最多引入一个父坐标微秒的误差。
  const minimum = minSec * scale - 1e-6;
  if (leftDur <= 0 || rightDur <= 0 || Math.min(leftDur, rightDur) < minimum) {
    fail(`切分后每段至少保留 ${minSec} 秒`);
  }

  const rawRightIn = round6(in0 + leftDur * rate);
  const rightIn = Math.abs(rawRightIn) < 1e-6 ? 0 : rawRightIn;
  if (rightIn < 0) fail('反向倍速切分后源入点不能为负');

  const usedIds = new Set<string>();
  const collectIds = (list: CompositionLayer[]) => {
    for (const item of list) {
      usedIds.add(item.id);
      if (item.children?.length) collectIds(item.children);
    }
  };
  collectIds(doc.layers);

  const nextUniqueId = (src: CompositionLayer): string => {
    const candidate = opts.newId(src);
    if (!validCompositionId(candidate) || usedIds.has(candidate)) fail('新图层 ID 无效或重复');
    usedIds.add(candidate);
    return candidate;
  };

  const cloneWithNewIds = (node: CompositionLayer): CompositionLayer => {
    const copy = structuredClone(node);
    copy.id = nextUniqueId(node);
    if (copy.children) copy.children = copy.children.map(cloneWithNewIds);
    return copy;
  };

  const leftTime = { ...structuredClone(layer.time), start: t0, duration: leftDur };
  const rightLayer = cloneWithNewIds(layer);
  rightLayer.time = { ...structuredClone(layer.time), start: at, duration: rightDur, in: rightIn };

  const parentId = found.ancestors.at(-1)?.id;
  const commands: CompositionCommand[] = [
    { op: 'update', id: layer.id, patch: { time: leftTime } },
    {
      op: 'insert',
      ...(parentId !== undefined ? { parent: parentId } : {}),
      index: found.index + 1,
      layer: rightLayer,
    },
  ];
  applyCompositionCommands(doc, commands);

  return {
    commands,
    leftLayerId: layer.id,
    rightLayerId: rightLayer.id,
    ...(parentId !== undefined ? { parentId } : {}),
    atParent: at,
    leftDuration: leftDur,
    rightDuration: rightDur,
    rightIn,
  };
}
