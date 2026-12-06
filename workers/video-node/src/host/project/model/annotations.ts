// 批注：人写给 agent 看的话，一条可以指向多处。agent 不能新建批注，只能回复 / 标记解决。
//
//   comment = { id, targets: [{ id, anchor? }], text, at, resolved?, replies?: [{ text, at, actor }] }
//   - targets[].id 是节点 id 或组 id；没有 anchor = 指整个节点 / 整个组
//   - anchor = { kind, ... }：指向节点内部的某一处。核心只按 kind 校验形状，不解释含义；
//     内置 text（一段文字）/ region（画面上的一块，0–1 比例），节点包可以注册自己的 kind（用「包名:」前缀）
//
// 画布补丁里批注相关的字段都在这里处理（canvas.mjs 调用），落盘 / 回收站 / 组锁 / 子 agent 视图都用这里的工具函数。
import crypto from 'node:crypto';
import { WORKER_STATUSES } from '../../shared/nodetypes.ts';
import { computeAnnotationScope, unionReadScopes } from '../../shared/trace.ts';
import type {
  ReadScopeResult,
  AnnotationScopeResult,
  TraceTarget,
  TraceGroup,
} from '../../shared/trace.ts';
import type {
  CanvasAnchor,
  CanvasComment,
  CanvasNode,
  CanvasPatch,
  CanvasTarget,
  ProjectGroup,
  WorkerStatus,
} from '../storage/types.ts';

export { computeAnnotationScope, unionReadScopes };
export type { ReadScopeResult, AnnotationScopeResult, TraceTarget, TraceGroup };

// 不从 store.mjs 引：store 也要用这里的工具函数，避免循环引用
const err = (status: number, msg: string) => Object.assign(new Error(msg), { status });
const uid = (p: string) => `${p}_${crypto.randomBytes(4).toString('hex')}`;

export const MAX_TARGETS = 20;
const TEXT_MAX = 4000;
const clip = (s: unknown, n: number) => {
  const t = String(s ?? '')
    .replace(/\s+/g, ' ')
    .trim();
  return t.length > n ? `${t.slice(0, n)}…` : t;
};
const num01 = (v: unknown) =>
  Math.min(1, Math.max(0, Math.round((Number(v) || 0) * 10000) / 10000));
const pct = (v: number) => `${Math.round(v * 100)}%`;

export interface AnchorKindDef {
  clean(raw: Record<string, unknown>): Record<string, unknown>;
  describe?(anchor: CanvasAnchor): string;
}

// ── 锚点类型注册表 ──
const kinds = new Map<string, AnchorKindDef>();

/**
 * 注册一种锚点：clean(raw) 返回规范化后的锚点（不带 kind），不合法就抛错；describe(anchor) 给 agent 看的短描述。
 * 返回撤销函数。
 */
export function registerAnchorKind(kind: string, def: AnchorKindDef) {
  if (!/^[a-z][a-z0-9-]*(:[a-z0-9-]+)?$/.test(String(kind || '')))
    throw new TypeError(`锚点类型名不合法：${kind}`);
  if (typeof def?.clean !== 'function') throw new TypeError('锚点类型要有 clean(raw)');
  if (kinds.has(kind)) throw new Error(`锚点类型「${kind}」已经注册过了`);
  kinds.set(kind, def);
  return () => {
    if (kinds.get(kind) === def) kinds.delete(kind);
  };
}
export const anchorKinds = () => [...kinds.keys()];

registerAnchorKind('text', {
  // 一段文字：quote 是原文，prefix / suffix 是前后各一小段，用来在文件改过之后重新找到它
  clean(a) {
    const quote = String(a.quote ?? '').slice(0, 1000);
    if (!quote.trim()) throw err(400, 'text 锚点要有 quote（被批注的原文）');
    return {
      quote,
      ...(a.prefix ? { prefix: String(a.prefix).slice(-80) } : {}),
      ...(a.suffix ? { suffix: String(a.suffix).slice(0, 80) } : {}),
    };
  },
  describe: (a) => `「${clip(a.quote, 40)}」`,
});

registerAnchorKind('region', {
  // 画面上的一块：x / y / w / h 都是 0–1 的比例（相对图片 / 视频画面）
  clean(a) {
    const x = num01(a.x),
      y = num01(a.y);
    const w = Math.min(num01(a.w), 1 - x),
      h = Math.min(num01(a.h), 1 - y);
    if (!(w > 0) || !(h > 0)) throw err(400, 'region 锚点的 w / h 要大于 0（0–1 的比例）');
    return { x, y, w, h };
  },
  describe: (a) =>
    `区域（左 ${pct(Number(a.x) || 0)}、上 ${pct(Number(a.y) || 0)}，${pct(Number(a.w) || 0)}×${pct(Number(a.h) || 0)}）`,
});

/** 校验并规范化一个锚点；不认识的 kind 拒绝。 */
export function cleanAnchor(raw: unknown): CanvasAnchor | undefined {
  if (raw == null) return undefined;
  if (typeof raw !== 'object' || Array.isArray(raw))
    throw err(400, 'anchor 要是对象 { kind, ... }');
  const obj = raw as Record<string, unknown>;
  const kind = typeof obj.kind === 'string' ? obj.kind : '';
  const def = kinds.get(kind);
  if (!def)
    throw err(400, `不认识的锚点类型：${String(obj.kind)}（可用：${anchorKinds().join(' / ')}）`);
  const out = { kind, ...def.clean(obj) } as CanvasAnchor;
  if (JSON.stringify(out).length > 2000) throw err(400, '锚点太大');
  return out;
}

/** 锚点的短描述：「……」 / 区域（左 10%、上 20%，30%×40%） */
export function describeAnchor(anchor: CanvasAnchor | null | undefined) {
  if (!anchor) return '';
  const def = kinds.get(anchor.kind);
  try {
    return def?.describe ? def.describe(anchor) : `（${anchor.kind}）`;
  } catch {
    return `（${anchor.kind}）`;
  }
}

/** 一处的短描述：《稿.md》「……」 */
export function describeTarget(t: CanvasTarget, nameOf: (id: string) => string) {
  return `${nameOf(t.id)}${t.anchor ? describeAnchor(t.anchor) : ''}`;
}

/** 格式化单处批注目标给 Agent 提示词的多行上下文（支持 composition:layer 合成实例与源码坐标）。 */
export function formatAnnotationTargetContext(
  target: CanvasTarget,
  node?: { id: string; asset?: string; label?: string } | null,
): string {
  const label = node
    ? `《${node.asset || node.label || node.id}》(${node.id})`
    : `《${target?.id || '未知目标'}》`;
  const anchor = target?.anchor;
  if (!anchor || typeof anchor !== 'object') return `目标：${label}`;
  if (anchor.kind === 'composition:frame') {
    const a = anchor as Record<string, unknown>;
    const lines: string[] = ['[合成整帧批注上下文]'];
    lines.push(`- 画布节点：${label}${node?.asset ? ` · 合成路径 ${node.asset}` : ''}`);
    if (typeof a.compositionPath === 'string' && a.compositionPath) {
      lines.push(`- compositionPath：${a.compositionPath}`);
    }
    const timeParts: string[] = [];
    if (typeof a.frame === 'number' && Number.isFinite(a.frame)) timeParts.push(`frame=${a.frame}`);
    if (typeof a.time === 'number' && Number.isFinite(a.time)) timeParts.push(`time=${a.time}s`);
    if (timeParts.length) lines.push(`- 时间点：${timeParts.join(', ')}`);
    const r = a.region as Record<string, unknown> | undefined;
    if (r && typeof r === 'object') {
      lines.push(
        `- 画面区域：x=${Number(r.x) || 0}, y=${Number(r.y) || 0}, w=${Number(r.w) || 0}, h=${Number(r.h) || 0}`,
      );
    } else {
      lines.push('- 作用范围：整帧画面');
    }
    return lines.join('\n');
  }
  if (anchor.kind === 'composition:layer') {
    const a = anchor as Record<string, unknown>;
    const lines: string[] = ['[合成图层批注上下文]'];
    lines.push(`- 画布节点：${label}${node?.asset ? ` · 合成路径 ${node.asset}` : ''}`);
    if (Array.isArray(a.instancePath) && a.instancePath.length) {
      const pathStr = a.instancePath
        .map((s: unknown) => {
          if (!s || typeof s !== 'object') return '';
          const step = s as Record<string, unknown>;
          return `${String(step.composition || '')}#${String(step.layer || '')}`;
        })
        .filter(Boolean)
        .join(' -> ');
      if (pathStr) lines.push(`- instancePath：${pathStr}`);
    } else if (typeof a.compositionPath === 'string' && a.compositionPath) {
      lines.push(`- compositionPath：${a.compositionPath}`);
    }
    const layerId = typeof a.layerId === 'string' ? a.layerId : '';
    const layerName =
      typeof a.layerName === 'string' && a.layerName.trim() ? a.layerName.trim() : '';
    if (layerId || layerName) {
      lines.push(`- 目标图层：${layerName ? `${layerName} (${layerId || '未知'})` : layerId}`);
    }
    const timeParts: string[] = [];
    if (typeof a.frame === 'number' && Number.isFinite(a.frame)) timeParts.push(`frame=${a.frame}`);
    if (typeof a.time === 'number' && Number.isFinite(a.time)) timeParts.push(`time=${a.time}s`);
    if (timeParts.length) lines.push(`- 批注时刻：${timeParts.join(' · ')}`);
    if (a.region && typeof a.region === 'object' && !Array.isArray(a.region)) {
      const r = a.region as Record<string, unknown>;
      const x = Number(r.x),
        y = Number(r.y),
        w = Number(r.w),
        h = Number(r.h);
      if ([x, y, w, h].every(Number.isFinite) && w > 0 && h > 0) {
        lines.push(
          `- 画面区域（归一化 0–1）：x=${x}, y=${y}, w=${w}, h=${h}（左 ${pct(x)}、上 ${pct(y)}，${pct(w)}×${pct(h)}）`,
        );
      }
    }
    if (typeof a.sourcePath === 'string' && a.sourcePath.trim()) {
      lines.push(`- 源码入口：${a.sourcePath.trim()}`);
    }
    const hashParts: string[] = [];
    if (typeof a.docHash === 'string' && a.docHash) hashParts.push(`docHash=${a.docHash}`);
    if (typeof a.codeHash === 'string' && a.codeHash) hashParts.push(`codeHash=${a.codeHash}`);
    if (hashParts.length) lines.push(`- 所见版本：${hashParts.join(' · ')}`);
    lines.push(
      '- 操作提示：先用 vw_composition_read（可传 instance_path / view=source）读取目标编排与源码；改共用图层默认用 vw_composition_source（scope="instance"）派生独立副本，改编排/参数用 vw_composition_patch。',
    );
    return lines.join('\n');
  }
  const desc = describeAnchor(anchor);
  return desc ? `目标：${label} · ${desc}` : `目标：${label}`;
}

/**
 * 规范化 targets：接受 [{ id, anchor? }] 或 [id]；exists(id) 判断目标还在不在。
 * 同一处（id + 锚点完全一样）只留一个；至少要有一处。
 */
export function cleanTargets(raw: unknown, exists: (id: string) => boolean): CanvasTarget[] {
  const list = Array.isArray(raw) ? raw : raw ? [raw] : [];
  if (!list.length) throw err(400, '批注至少要指向一处：targets: [{ id, anchor? }]');
  if (list.length > MAX_TARGETS) throw err(400, `一条批注最多指向 ${MAX_TARGETS} 处`);
  const out: CanvasTarget[] = [];
  const seen = new Set<string>();
  for (const r of list) {
    const t =
      typeof r === 'string'
        ? { id: r }
        : r && typeof r === 'object'
          ? (r as Record<string, unknown>)
          : {};
    const id = String(t.id || '');
    if (!exists(id)) throw err(400, `批注要挂在节点或组上：目标不存在（${id || '缺 id'}）`);
    const anchor = cleanAnchor(t.anchor);
    const one: CanvasTarget = anchor ? { id, anchor } : { id };
    const key = JSON.stringify(one);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(one);
  }
  return out;
}

/** 单目标的旧写法 { target, x, y } 升级成 { targets: [{ id }] }；已经是新写法的原样返回。 */
export function liftComment(x: CanvasComment): CanvasComment {
  if (!x || Array.isArray(x.targets) || !x.target) return x;
  const { target, x: _x, y: _y, ...rest } = x;
  return { ...rest, targets: [{ id: target }] };
}

/** 这条批注指向的节点 id（去重） */
export const targetIds = (cm: { targets?: Array<{ id: string }> } | null | undefined) => [
  ...new Set((cm?.targets || []).map((t) => t.id)),
];

/** 去掉指向 gone 里节点的那几处；一处都不剩的批注整条删掉。 */
export function pruneComments<
  T extends { targets?: Array<{ id: string; [key: string]: unknown }> },
>(comments: T[] | undefined, gone: { has(id: string): boolean }): T[] {
  const out: T[] = [];
  for (const cm of comments || []) {
    const targets = (cm.targets || []).filter((t) => !gone.has(t.id));
    if (!targets.length) continue;
    out.push(targets.length === (cm.targets || []).length ? cm : { ...cm, targets });
  }
  return out;
}

/** 只留 keep 里的那几处（子 agent 视图：范围外的目标不露）；一处都不剩就不返回。 */
export function scopeComments<
  T extends { targets?: Array<{ id: string; [key: string]: unknown }>; [key: string]: unknown },
>(comments: T[] | undefined, keep: { has(id: string): boolean }): T[] {
  return (comments || []).flatMap((cm) => {
    const targets = (cm.targets || []).filter((t) => keep.has(t.id));
    return targets.length ? [{ ...cm, targets }] : [];
  });
}

/** 回收站恢复：同 id 的批注已经在就把缺的那几处并回去，不在就整条放回。 */
export function mergeComments(current: CanvasComment[], restored: CanvasComment[] | undefined) {
  for (const cm of restored || []) {
    const have = current.find((x) => x.id === cm.id);
    if (!have) {
      current.push(cm);
      continue;
    }
    const keys = new Set(have.targets.map((t) => JSON.stringify(t)));
    for (const t of cm.targets || []) if (!keys.has(JSON.stringify(t))) have.targets.push(t);
  }
  return current;
}

/** 给 agent 看的一行：c_1 → 《稿.md》「……」、《封面.png》区域（……） ［已解决］：文字 ＋2 条回复 */
export function commentLine(cm: CanvasComment, nameOf: (id: string) => string) {
  const where =
    (cm.targets || []).map((t) => describeTarget(t, nameOf)).join('、') || '（目标已删）';
  return `${cm.id} → ${where}${cm.resolved ? ' ［已解决］' : ''}：${cm.text}${cm.replies?.length ? ` ＋${cm.replies.length} 条回复` : ''}`;
}

interface TreeRenderNode {
  text: string;
  children?: TreeRenderNode[];
}
interface CommentTreeNodeInput {
  id: string;
  asset?: string;
  label?: string;
  broken?: boolean;
  role?: string;
}
interface CommentTreeGroupInput {
  id: string;
  label?: string;
  state?: string;
  lock?: unknown;
  members?: string[];
  updatedAt?: number | string;
}

/**
 * 给主 agent 看的批注树：组 → 节点 → 组批注 / 节点批注 / 节点内批注。
 * - 层级属于「这一处」，不属于整条批注：同一条批注跨层时在多个分支出现，各按自己那层从 1 数、颜色不同。
 * - 组分支是一个天然的工作包：带 id、状态、锁、成员数；主 agent 可按组派子 agent。
 * - 同一条批注的第一处给全文，后面的写「同上（第 k/n 处）」，避免误当成多条任务。
 * - openOnly = 只列未解决；resolved 不进树。
 * - maxLines > 0 时截断并提示用 vw_query 看全部。
 */
export function commentTree(
  comments: CanvasComment[] | undefined,
  {
    nodes = [],
    groups = [],
    openOnly = false,
    maxLines = 0,
    stateLabel = (s: string) => s,
    textMax = 600,
  }: {
    nodes?: Array<CommentTreeNodeInput | CanvasNode>;
    groups?: Array<CommentTreeGroupInput | ProjectGroup>;
    openOnly?: boolean;
    maxLines?: number;
    stateLabel?: (s: string) => string;
    textMax?: number;
  } = {},
) {
  const all = Array.isArray(comments) ? comments : [];
  const nodeById = new Map((nodes || []).map((n) => [n.id, n]));
  const groupById = new Map((groups || []).map((g) => [g.id, g]));
  const nameOf = (id: string) => {
    const n = nodeById.get(id);
    if (n) return `《${n.asset || n.label || id}》`;
    const g = groupById.get(id);
    return g ? `组「${g.label}」` : `《${id}（已删）》`;
  };
  const levelOf = (t: CanvasTarget): 'group' | 'inside' | 'node' =>
    groupById.has(t.id) ? 'group' : t.anchor ? 'inside' : 'node';
  // 节点 → 所在组：最近更新的组排在前，树里放在主组下，其余组在节点行注记。
  const groupsOfNode = new Map<string, CommentTreeGroupInput[]>();
  const orderedGroups = [...(groups || [])].sort((a, b) =>
    String(b.updatedAt || '').localeCompare(String(a.updatedAt || '')),
  );
  for (const g of orderedGroups)
    for (const id of g.members || []) {
      let list = groupsOfNode.get(id);
      if (!list) {
        list = [];
        groupsOfNode.set(id, list);
      }
      if (!list.includes(g)) list.push(g);
    }
  const places: Array<{
    cm: CanvasComment;
    t: CanvasTarget;
    i: number;
    level: 'group' | 'inside' | 'node';
  }> = [];
  for (const cm of all) {
    if (openOnly && cm.resolved) continue;
    (cm.targets || []).forEach((t, i) => {
      const level = levelOf(t);
      if (level === 'group' ? !groupById.has(t.id) : !nodeById.has(t.id)) return;
      places.push({ cm, t, i, level });
    });
  }
  if (!places.length) return '';
  const byComment = new Map<string, typeof places>();
  for (const p of places) {
    let list = byComment.get(p.cm.id);
    if (!list) {
      list = [];
      byComment.set(p.cm.id, list);
    }
    list.push(p);
  }
  // 每个层级各自从 1 数；同一条批注在同一层级的多处共用一个号，跨层时各层各有一个号。
  const noOf = {
    group: new Map<string, number>(),
    node: new Map<string, number>(),
    inside: new Map<string, number>(),
  };
  const nextNo = { group: 1, node: 1, inside: 1 };
  for (const p of places) {
    if (noOf[p.level].has(p.cm.id)) continue;
    noOf[p.level].set(p.cm.id, nextNo[p.level]);
    nextNo[p.level] += 1;
  }
  const seen = new Set<string>();
  const leaf = (p: (typeof places)[number]): TreeRenderNode => {
    const cm = p.cm;
    const no = noOf[p.level].get(cm.id) || 0;
    const first = !seen.has(cm.id);
    const anchor = p.t.anchor ? describeAnchor(p.t.anchor) : '';
    if (!first)
      return {
        text: `#${no} ${cm.id} 同上（第 ${p.i + 1}/${(cm.targets || []).length} 处）${anchor ? ` · ${anchor}` : ''}`,
      };
    seen.add(cm.id);
    const others = (byComment.get(cm.id) || []).filter((x) => x !== p);
    const text = clip(
      String(cm.text || '')
        .replace(/\s+/g, ' ')
        .trim(),
      textMax,
    );
    const tail = [
      anchor ? ` · ${anchor}` : '',
      cm.replies?.length ? ` ＋${cm.replies.length} 条回复` : '',
      cm.resolved ? ' ［已解决］' : '',
      (() => {
        const last = cm.replies?.[cm.replies.length - 1];
        return !cm.resolved && last?.kind === 'reopen'
          ? ` ［人退回：${clip(String(last.text).replace(/^退回[：:]?\s*/, '') || '未写理由', 60)}］`
          : '';
      })(),
      others.length
        ? `（同一条还指向：${others.map((x) => describeTarget(x.t, nameOf)).join('、')}）`
        : '',
    ].join('');
    return { text: `#${no} ${cm.id}「${text}」${tail}` };
  };
  const nodeOrder = new Map((nodes || []).map((n, i) => [n.id, i]));
  type NodeBucket = {
    node: CommentTreeNodeInput;
    nodePlaces: typeof places;
    insidePlaces: typeof places;
  };
  const nodeBranch = (nb: NodeBucket): TreeRenderNode => {
    const n = nb.node;
    const gs = groupsOfNode.get(n.id) || [];
    const also = gs
      .slice(1)
      .map((g) => `「${g.label}」`)
      .join('、');
    const count = nb.nodePlaces.length + nb.insidePlaces.length;
    const head = [
      n.label ? `${n.label} · ` : '',
      `《${n.asset || n.id}》${n.id}`,
      `（${count} 处${also ? ` · 也在组${also}里` : ''}${n.broken ? ' · ⚠断链' : ''}${n.role === 'product' ? ' · 成品' : ''}）`,
    ].join('');
    const children: TreeRenderNode[] = [];
    if (nb.nodePlaces.length)
      children.push({ text: '节点批注', children: nb.nodePlaces.map(leaf) });
    if (nb.insidePlaces.length)
      children.push({ text: '节点内批注', children: nb.insidePlaces.map(leaf) });
    return { text: head, children };
  };
  const buckets = new Map(
    (groups || []).map((g) => [
      g.id,
      { group: g, groupPlaces: [] as typeof places, nodes: new Map<string, NodeBucket>() },
    ]),
  );
  const ungrouped = { nodes: new Map<string, NodeBucket>() };
  for (const p of places) {
    if (p.level === 'group') {
      const b = buckets.get(p.t.id);
      if (b) b.groupPlaces.push(p);
      continue;
    }
    const n = nodeById.get(p.t.id);
    if (!n) continue;
    const gs = groupsOfNode.get(n.id) || [];
    const b = gs[0] ? buckets.get(gs[0].id) : ungrouped;
    if (!b) continue;
    const nb = b.nodes.get(n.id) || { node: n, nodePlaces: [], insidePlaces: [] };
    b.nodes.set(n.id, nb);
    (p.level === 'inside' ? nb.insidePlaces : nb.nodePlaces).push(p);
  }
  const byNodeOrder = (a: NodeBucket, b: NodeBucket) =>
    (nodeOrder.get(a.node.id) ?? 0) - (nodeOrder.get(b.node.id) ?? 0);
  const rootChildren: TreeRenderNode[] = [];
  for (const g of groups || []) {
    const b = buckets.get(g.id);
    if (!b) continue;
    const nodeChildren = [...b.nodes.values()].sort(byNodeOrder);
    if (!b.groupPlaces.length && !nodeChildren.length) continue;
    const placesCount =
      b.groupPlaces.length +
      nodeChildren.reduce((s, nb) => s + nb.nodePlaces.length + nb.insidePlaces.length, 0);
    const st = stateLabel(g.state || '') || g.state || '空闲';
    const head = `组「${g.label}」${g.id}（${st}${g.lock ? ' · 已锁' : ''} · ${(g.members || []).length} 个成员 · ${placesCount} 处）`;
    const children: TreeRenderNode[] = [];
    if (b.groupPlaces.length) children.push({ text: '组批注', children: b.groupPlaces.map(leaf) });
    children.push(...nodeChildren.map(nodeBranch));
    rootChildren.push({ text: head, children });
  }
  const ug = [...ungrouped.nodes.values()].sort(byNodeOrder);
  if (ug.length) rootChildren.push({ text: '未分组', children: ug.map(nodeBranch) });
  if (!rootChildren.length) return '';
  const totalComments = new Set(places.map((p) => p.cm.id)).size;
  const openTotal = all.filter((cm) => !cm.resolved).length;
  const title = openOnly
    ? `批注树（未解决 ${totalComments} 条 / ${places.length} 处）`
    : `批注树（共 ${totalComments} 条 / ${places.length} 处；未解决 ${openTotal} 条）`;
  const lines = renderTreeLines({ text: title, children: rootChildren });
  if (maxLines > 0 && lines.length > maxLines) {
    return [
      ...lines.slice(0, maxLines),
      `…（还有 ${lines.length - maxLines} 行，用 vw_query 看全部）`,
    ].join('\n');
  }
  return lines.join('\n');
}

function renderTreeLines(
  node: TreeRenderNode,
  prefix = '',
  isLast = true,
  isRoot = true,
): string[] {
  const lines = [prefix + (isRoot ? '' : isLast ? '└─ ' : '├─ ') + node.text];
  const childPrefix = prefix + (isRoot ? '' : isLast ? '   ' : '│  ');
  const children = node.children || [];
  children.forEach((child, i) =>
    lines.push(...renderTreeLines(child, childPrefix, i === children.length - 1, false)),
  );
  return lines;
}

/**
 * 画布补丁里的批注部分（在 canvas 的 store.update 回调里调用，直接改 c）：
 *   addComments: [{ targets: [{ id, anchor? }], text }]   只有人能建；agent 调会被拒
 *   reply: [{ id, text }]                                  人和 agent 都能回复，回复记下是谁说的
 * 解决走 update: [{ id, resolved: true }]（canvas.mjs，记 resolvedBy / resolvedAt）；人退回 = reply { kind: 'reopen' } + update resolved:false。
 */
export function applyCommentPatch(
  c: { comments: CanvasComment[] },
  p: CanvasPatch,
  { actor, exists, created }: { actor: string; exists: (id: string) => boolean; created: string[] },
) {
  if ((p.addComments || []).length && actor !== 'human') {
    throw err(
      403,
      '批注只能由人建：agent 不能新建批注，用 reply 回复人的批注，做完后 update { id, resolved: true }。',
    );
  }
  for (const spec of p.addComments || []) {
    const text = String(spec?.text || '')
      .trim()
      .slice(0, TEXT_MAX);
    if (!text) continue;
    const targets = cleanTargets(spec.targets, exists);
    const cm: CanvasComment = { id: uid('c'), targets, text, at: new Date().toISOString() };
    c.comments.push(cm);
    created.push(cm.id);
  }
  for (const r of p.reply || []) {
    const cm = c.comments.find((x) => x.id === r?.id);
    const text = String(r?.text || '')
      .trim()
      .slice(0, TEXT_MAX);
    if (!cm || !text) continue;
    const who = actor === 'human' ? 'human' : 'agent';
    // kind: 'reopen' = 人把已解决的批注退回（理由写在 text），只有人能发
    (cm.replies ||= []).push({
      text,
      at: new Date().toISOString(),
      actor: who,
      ...(r.kind === 'reopen' && who === 'human' ? { kind: 'reopen' } : {}),
    });
  }
}

const COMMENT_SESSION_KEYS = [
  'sessionId',
  'parentSessionId',
  'workerStatus',
  'lastSummary',
  'escalated',
  'lastError',
] as const;

function pickSessionFields(raw: Partial<CanvasComment> | null | undefined): Partial<CanvasComment> {
  const out: Partial<CanvasComment> = {};
  if (!raw || typeof raw !== 'object') return out;
  if (typeof raw.sessionId === 'string' && raw.sessionId.trim())
    out.sessionId = raw.sessionId.trim().slice(0, 256);
  if (typeof raw.parentSessionId === 'string' && raw.parentSessionId.trim())
    out.parentSessionId = raw.parentSessionId.trim().slice(0, 256);
  if (
    typeof raw.workerStatus === 'string' &&
    (WORKER_STATUSES as readonly string[]).includes(raw.workerStatus)
  ) {
    out.workerStatus = raw.workerStatus as WorkerStatus;
  }
  if (typeof raw.lastSummary === 'string') out.lastSummary = raw.lastSummary.slice(0, TEXT_MAX);
  if (typeof raw.escalated === 'boolean') out.escalated = raw.escalated;
  if (typeof raw.lastError === 'string') out.lastError = raw.lastError.slice(0, TEXT_MAX);
  return out;
}

/** 撤销 / 重做写回整条批注时的规范化（put.comments） */
export function putComment(
  raw: CanvasComment,
  exists: (id: string) => boolean,
): CanvasComment | null {
  if (
    !raw ||
    typeof raw !== 'object' ||
    Array.isArray(raw) ||
    typeof raw.id !== 'string' ||
    !raw.id.trim() ||
    !Array.isArray(raw.targets)
  )
    return null;
  const targets = raw.targets.filter(
    (t) =>
      t &&
      typeof t === 'object' &&
      !Array.isArray(t) &&
      typeof t.id === 'string' &&
      !!t.id.trim() &&
      exists(t.id),
  );
  if (!targets.length) return null;
  const out: CanvasComment = {
    id: raw.id.trim(),
    targets,
    text: String(raw.text || ''),
    at: raw.at,
  };
  if (raw.resolved) {
    out.resolved = true;
    if (raw.resolvedBy === 'human' || raw.resolvedBy === 'agent') out.resolvedBy = raw.resolvedBy;
    if (raw.resolvedAt) out.resolvedAt = raw.resolvedAt;
  }
  if (Array.isArray(raw.replies) && raw.replies.length) out.replies = raw.replies;
  Object.assign(out, pickSessionFields(raw));
  return out;
}

/** 清洗客户端 put.comments：防止伪造会话绑定 / worker 状态，仅保留服务端权威字段或由宿主持久层水合 */
export function sanitizePutComment(
  it: CanvasComment,
  existing: CanvasComment | undefined,
  opts: {
    actor?: string;
    hydrateSession?: (commentId: string) => Partial<CanvasComment> | null;
    trustedSessionFields?: boolean;
  } = {},
): CanvasComment {
  if (opts.trustedSessionFields) return it;
  const actor = opts.actor ?? 'human';
  const out: CanvasComment = { ...it };
  for (const k of COMMENT_SESSION_KEYS) delete out[k];
  const validIso = (v: unknown) =>
    typeof v === 'string' && v.trim() && !Number.isNaN(Date.parse(v))
      ? v
      : new Date().toISOString();

  if (existing) {
    for (const k of COMMENT_SESSION_KEYS) {
      if (existing[k] !== undefined) (out as Record<string, unknown>)[k] = existing[k];
    }
    if (existing.resolved && out.resolved) {
      delete out.resolvedBy;
      delete out.resolvedAt;
      if (existing.resolvedBy !== undefined) out.resolvedBy = existing.resolvedBy;
      if (existing.resolvedAt !== undefined) out.resolvedAt = existing.resolvedAt;
    } else if (!existing.resolved && out.resolved && actor === 'human') {
      out.resolvedBy = 'human';
      out.resolvedAt = validIso(it.resolvedAt);
    }
  } else {
    const hydrated = opts.hydrateSession?.(it.id) || null;
    if (hydrated) Object.assign(out, pickSessionFields(hydrated));
    if (out.resolved && actor === 'human') {
      out.resolvedBy = 'human';
      out.resolvedAt = validIso(it.resolvedAt);
    }
  }
  return out;
}
