import type { Composition, CompositionLayer, CompositionSource } from './document.ts';
import { findLayer } from './document.ts';
import { layersAt } from './clock.ts';

export type CompositionLoader = (path: string) => Composition;
export interface InstanceStep {
  composition: string;
  layer: string;
}
export interface CompositionLeaf {
  target: InstanceStep[];
  composition: string;
  layer: CompositionLayer;
  source: Exclude<CompositionSource, { kind: 'composition' }>;
  seconds: number;
  frame: number;
  // 外层变换按从根到叶的顺序由同一个播放器应用，不写回源码。
  wrappers: CompositionLayer[];
}
function fail(message: string): never {
  throw Object.assign(new Error(message), { code: 'composition_graph' });
}
const normalizePath = (p: string) =>
  String(p || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/)+/, '');
const pathKey = (p: string) => {
  const norm = normalizePath(p);
  return typeof process !== 'undefined' && process.platform === 'win32' ? norm.toLowerCase() : norm;
};

/** 根和子合成是相同文档；引用用当前项目根相对路径，不随嵌套目录改变解释。 */
export function compositionAt(
  root: string,
  time: number,
  load: CompositionLoader,
): CompositionLeaf[] {
  const result: CompositionLeaf[] = [];
  let visited = 0;
  function walk(
    file: string,
    seconds: number,
    stack: string[],
    stackKeys: string[],
    target: InstanceStep[],
    wrappers: CompositionLayer[],
  ) {
    const fileKey = pathKey(file);
    if (stackKeys.includes(fileKey)) fail('合成循环引用：' + [...stack, file].join(' → '));
    if (stack.length >= 32 || ++visited > 10000) fail('合成实例展开超出预算');
    const doc = load(file);
    for (const row of layersAt(doc, seconds)) {
      const source = doc.sources[row.layer.source!];
      const steps = [...target, ...row.path.map((layer) => ({ composition: file, layer }))];
      const chain = [...wrappers, ...row.ancestors, row.layer];
      if (source.kind === 'composition')
        walk(source.path, row.seconds, [...stack, file], [...stackKeys, fileKey], steps, chain);
      else
        result.push({
          target: steps,
          composition: file,
          layer: row.layer,
          source,
          seconds: row.seconds,
          frame: row.seconds * doc.fps,
          wrappers: chain,
        });
    }
  }
  walk(root, time, [], [], [], []);
  return result;
}

/** 批注/选择使用实例路径；同一源重复引用时不会自动落到其它实例。 */
export function locateCompositionTarget(
  root: string,
  target: InstanceStep[],
  load: CompositionLoader,
) {
  if (!Array.isArray(target) || target.length === 0 || target.length > 1024)
    fail('缺少有效实例路径');
  let file = root,
    doc = load(file),
    parent: CompositionLayer | undefined;
  let current: CompositionLayer | undefined;
  for (let i = 0; i < target.length; i++) {
    const step = target[i];
    if (pathKey(step.composition) !== pathKey(file)) fail('实例路径的合成不匹配');
    const found = findLayer(doc, step.layer);
    if (!found || found.ancestors.at(-1)?.id !== parent?.id)
      fail('实例路径中的图层已删除或层级已改变');
    current = found.layer;
    if (i === target.length - 1)
      return {
        composition: file,
        doc,
        layer: current,
        source: current.source ? doc.sources[current.source] : null,
      };
    if (current.children) {
      parent = current;
      continue;
    }
    const source = doc.sources[current.source!];
    if (source.kind !== 'composition') fail('实例路径不能穿过叶图层');
    file = source.path;
    doc = load(file);
    parent = undefined;
  }
  return fail('实例目标不存在');
}
