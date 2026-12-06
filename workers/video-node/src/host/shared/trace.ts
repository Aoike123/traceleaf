// 子 agent 的可读范围：从任务节点出发，按节点类型声明的溯源规则在关系网上往上游走。
// Host（vw_read 放行 / 派活）和 Client（画布上的可读范围标记）共用这一份。
//
// 规则：
// - 走几层只看**起点**的类型（节点包 trace：derive / reference / depend 各自的层数），每种连线各走各的，不混走；
//   途中节点不重新算层数，范围不滚雪球。成品角色用 PRODUCT_TRACE，再加上连向它的已确认参考。
// - 连线方向一律 from = 上游（引用：素材 → 使用者；派生：来源 → 产物；依赖：被依赖者 → 依赖者）。
// - 走到 stop 类型的节点：它可读，不再从它往上走。
// - 「替代」只取最新版：走到被替代的旧版就换成替代链末端的新版。
// - 已排除的参考不进范围，也不从它往上走。
// - 生成物的提示词（node.prompt）跟节点走：能读这个节点就能读到它，不单独算。
import { resolveType, TRACE_KINDS, PRODUCT_TRACE } from './nodetypes.ts';

export interface TraceTarget {
  id: string;
  anchor?: unknown;
  [key: string]: unknown;
}
export interface TraceGroup {
  id: string;
  members?: string[];
  [key: string]: unknown;
}
export interface ReadScopeItem {
  node: string;
  asset: string | undefined;
  label?: string;
  prompt?: string;
  hop: number;
  kind?: string;
  edge?: string;
  from?: string;
  why: string;
}
export interface ReadScopeFile {
  asset: string | undefined;
  lines: null;
}
export interface ReadScopeSkip {
  node: string;
  why: string;
}
export interface ReadScopeResult {
  start: string | null;
  rule: TraceRule | null;
  members?: string[];
  items: ReadScopeItem[];
  files: ReadScopeFile[];
  edges: string[];
  skipped: ReadScopeSkip[];
}
export interface AnnotationScopeResult {
  writable: Set<string>;
  keepGroupIds: Set<string>;
  scope: ReadScopeResult;
}
export type AnchorScopeResolver = (
  targetNode: { id: string; asset?: string },
  anchor: unknown,
) => string[];

const KIND_LABEL = { derive: '派生', reference: '引用', depend: '依赖' };
type TraceKind = keyof typeof KIND_LABEL;
const kindLabel = (kind: string): string =>
  Object.hasOwn(KIND_LABEL, kind) ? KIND_LABEL[kind as TraceKind] : kind;
function toIterable(value: unknown): Iterable<unknown> {
  if (!value || (typeof value !== 'object' && typeof value !== 'function')) return [];
  const maybe = value as { [Symbol.iterator]?: unknown };
  return typeof maybe[Symbol.iterator] === 'function' ? (value as Iterable<unknown>) : [];
}
type TraceRule = { derive: number; reference: number; depend: number; stop?: boolean };
type TraceNode = { id: string; asset?: string; label?: string; prompt?: string; role?: string };
type TraceEdge = { id?: string; from: string; to: string; kind: string };
type TraceReference = { node: string; status?: string };
type TraceCanvas = { nodes?: TraceNode[]; edges?: TraceEdge[]; references?: TraceReference[] };
type TraceItem = {
  node: string;
  hop: number;
  kind?: string;
  edge?: string;
  from?: string;
  why: string;
};
type TraceSkip = { node: string; why: string };

/** 节点从起点出发的溯源规则 */
export function traceRuleOf(
  types: Parameters<typeof resolveType>[0],
  n: TraceNode | undefined,
): TraceRule {
  if (n?.role === 'product') return { ...PRODUCT_TRACE, stop: false };
  const t = resolveType(types, typeof n?.asset === 'string' ? n.asset : '');
  return t.trace || { derive: 0, reference: 0, depend: 0, stop: true };
}

/**
 * @param {{ nodes: object[], edges: object[], references?: object[] }} canvas  logical() 投影（nodes 含 md 父节点）
 * @param {Map|object[]} types
 * @param {string} startId 任务节点 id
 * @returns {{ start: string, rule: object, items: Array<{ node, asset, label?, prompt?, hop, kind?, edge?, from?, why }>,
 *            files: Array<{ asset, lines: null }>, edges: string[], skipped: Array<{ node, why }> }}
 */
export function readScope(
  canvas: TraceCanvas,
  types: Parameters<typeof resolveType>[0],
  startId: string,
) {
  const nodes = new Map<string, TraceNode>((canvas.nodes || []).map((n) => [n.id, n]));
  const refs = new Map<string, TraceReference>((canvas.references || []).map((r) => [r.node, r]));
  const edges = (canvas.edges || []).filter((e) => e && e.from && e.to);
  const start = nodes.get(startId);
  if (!start) return { start: startId, rule: null, items: [], files: [], edges: [], skipped: [] };
  const rule = traceRuleOf(types, start);
  const excluded = (id: string) => refs.get(id)?.status === 'excluded';
  const name = (n: Pick<TraceNode, 'label' | 'asset'>) =>
    n.label || (typeof n.asset === 'string' && n.asset ? n.asset.split('/').pop() : '');

  // 替代链末端（防环：最多走 32 步）
  const latest = (id: string): string => {
    let cur = id;
    const seen = new Set([cur]);
    for (let i = 0; i < 32; i++) {
      const next = edges.find((e) => e.kind === 'supersede' && e.from === cur);
      if (!next || seen.has(next.to) || !nodes.has(next.to)) break;
      cur = next.to;
      seen.add(cur);
    }
    return cur;
  };

  const items = new Map<string, TraceItem>(); // node id → item（第一次走到的那条路为准）
  const usedEdges = new Set<string>();
  const skipped: TraceSkip[] = [];
  items.set(start.id, { node: start.id, hop: 0, why: '任务节点' });

  const add = (id: string, via: TraceItem): TraceNode | null => {
    const n = nodes.get(id);
    if (!n) return null;
    if (excluded(id)) {
      if (!skipped.some((s) => s.node === id)) skipped.push({ node: id, why: '已排除的参考' });
      return null;
    }
    if (!items.has(id)) items.set(id, via);
    return n;
  };

  for (const kind of TRACE_KINDS as TraceKind[]) {
    const depth = rule[kind] || 0;
    if (!depth) continue;
    let frontier: string[] = [start.id];
    const seen = new Set<string>(frontier);
    for (let hop = 1; hop <= depth && frontier.length; hop++) {
      const next: string[] = [];
      for (const cur of frontier) {
        for (const e of edges) {
          if (e.kind !== kind || e.to !== cur) continue;
          const raw = e.from;
          const id = latest(raw);
          const why = `${KIND_LABEL[kind]} · 第 ${hop} 层${id !== raw ? `（旧版「${name(nodes.get(raw) || { asset: raw })}」已被替代，取最新版）` : ''}`;
          const n = add(id, { node: id, hop, kind, edge: e.id, from: cur, why });
          if (!n) continue;
          if (e.id) usedEdges.add(e.id);
          if (seen.has(id)) continue;
          seen.add(id);
          // stop 类型：可读，但不再往上
          if (id !== start.id && traceRuleOf(types, n).stop && n.role !== 'product') continue;
          next.push(id);
        }
      }
      frontier = next;
    }
  }

  // 成品：连向它的已确认参考都带上（不管哪种连线）
  if (start.role === 'product') {
    for (const e of edges) {
      if (e.to !== start.id || e.kind === 'supersede') continue;
      if (refs.get(e.from)?.status !== 'confirmed') continue;
      if (
        add(e.from, {
          node: e.from,
          hop: 1,
          kind: e.kind,
          edge: e.id,
          from: start.id,
          why:
            e.kind === 'reference'
              ? '参考引用'
              : e.kind === 'derive'
                ? '来源派生'
                : e.kind === 'depend'
                  ? '上游依赖'
                  : `${kindLabel(e.kind)}参考`,
        }) &&
        e.id
      )
        usedEdges.add(e.id);
    }
  }

  // 落到文件：一个节点就是整个文件
  const out: Array<TraceItem & { asset: string | undefined; label?: string; prompt?: string }> = [];
  const files = new Map<string, null>();
  for (const it of items.values()) {
    const n = nodes.get(it.node);
    if (!n) continue;
    const asset = typeof n.asset === 'string' && n.asset ? n.asset : undefined;
    out.push({
      ...it,
      asset,
      ...(n.label ? { label: n.label } : {}),
      ...(n.prompt ? { prompt: n.prompt } : {}),
    });
    if (asset) files.set(asset, null);
  }
  return {
    start: start.id,
    rule,
    items: out,
    files: [...files.entries()].map(([asset, lines]) => ({ asset, lines })),
    edges: [...usedEdges],
    skipped,
  };
}

/**
 * 合并多个可写节点的 readScope：
 * - 所有 writable 节点归一化为 hop: 0（去掉上游路径残留的 kind/edge/from）
 * - 同一节点被多条路径发现时保留最浅 hop
 * - 去重 items / files / edges / skipped，并从 skipped 中剔除已进入 items 的节点
 */
export function unionReadScopes(
  canvas: TraceCanvas,
  types: Parameters<typeof resolveType>[0],
  writableIds: Iterable<string>,
  writableWhy = '目标节点（可写）',
): ReadScopeResult {
  const nodeIds = new Set((Array.isArray(canvas?.nodes) ? canvas.nodes : []).map((n) => n.id));
  const members: string[] = [];
  const memberSeen = new Set<string>();
  const iter = toIterable(writableIds);
  for (const rawId of iter) {
    const id = String(rawId || '');
    if (!id || memberSeen.has(id) || !nodeIds.has(id)) continue;
    memberSeen.add(id);
    members.push(id);
  }
  const items = new Map<string, ReadScopeItem>();
  const edges = new Set<string>();
  const skipped = new Map<string, ReadScopeSkip>();
  for (const m of members) {
    const s = readScope(canvas, types, m);
    for (const it of s.items) {
      const isWritable = memberSeen.has(it.node);
      const cand: ReadScopeItem = isWritable
        ? {
            node: it.node,
            hop: 0,
            why: writableWhy,
            asset: it.asset,
            ...(it.label ? { label: it.label } : {}),
            ...(it.prompt ? { prompt: it.prompt } : {}),
          }
        : { ...it };
      const prev = items.get(it.node);
      if (!prev || cand.hop < prev.hop) {
        items.set(it.node, cand);
      }
    }
    for (const e of s.edges) edges.add(e);
    for (const x of s.skipped) {
      if (!skipped.has(x.node)) skipped.set(x.node, x);
    }
  }
  for (const id of items.keys()) skipped.delete(id);
  const files = new Map<string, null>();
  for (const it of items.values()) {
    if (typeof it.asset === 'string' && it.asset) files.set(it.asset, null);
  }
  return {
    start: members[0] ?? null,
    rule: null,
    members,
    items: [...items.values()],
    files: [...files.entries()].map(([asset, lines]) => ({ asset, lines })),
    edges: [...edges],
    skipped: [...skipped.values()],
  };
}

const isWin32 = typeof process !== 'undefined' && process.platform === 'win32';
function normalizeRelAnchorPath(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const s = raw.trim().replace(/\\/g, '/').replace(/^\.\//, '').replace(/\/+/g, '/');
  if (!s || s.startsWith('/') || /^[a-zA-Z]:/.test(s)) return null;
  const parts = s.split('/');
  if (parts.some((p) => !p || p === '..' || p.startsWith('.'))) return null;
  return s;
}
function anchorAssetKey(p: string): string {
  const norm = p.replace(/\\/g, '/').replace(/^\.\//, '');
  return isWin32 ? norm.toLowerCase() : norm;
}
function defaultAnchorPaths(anchor: unknown): string[] {
  if (!anchor || typeof anchor !== 'object' || Array.isArray(anchor)) return [];
  const a = anchor as Record<string, unknown>;
  if (a.kind !== 'composition:layer') return [];
  const raw: unknown[] = [];
  if (Array.isArray(a.instancePath)) {
    for (const step of a.instancePath) {
      if (step && typeof step === 'object' && !Array.isArray(step)) {
        raw.push((step as { composition?: unknown }).composition);
      }
    }
  }
  raw.push(a.compositionPath, a.sourcePath);
  const out: string[] = [];
  const seen = new Set<string>();
  for (const item of raw) {
    const norm = normalizeRelAnchorPath(item);
    if (!norm) continue;
    const key = anchorAssetKey(norm);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(norm);
  }
  return out;
}

/**
 * 按批注 targets（节点 + 组展开）和可选 extraWritable 计算并集可读/可写范围与需保留的组目标 ID。
 */
export function computeAnnotationScope(
  canvas: TraceCanvas,
  types: Parameters<typeof resolveType>[0],
  targets: Array<TraceTarget | string> = [],
  groups: TraceGroup[] = [],
  extraWritable: Iterable<string> = [],
  anchorResolver?: AnchorScopeResolver,
): AnnotationScopeResult {
  const canvasNodes = Array.isArray(canvas?.nodes) ? canvas.nodes : [];
  const nodeMap = new Map(canvasNodes.map((n) => [n.id, n]));
  const nodeIds = new Set(nodeMap.keys());
  const nodesByAssetKey = new Map<string, TraceNode[]>();
  for (const n of canvasNodes) {
    if (typeof n.asset !== 'string' || !n.asset) continue;
    const k = anchorAssetKey(n.asset);
    const list = nodesByAssetKey.get(k) || [];
    list.push(n);
    nodesByAssetKey.set(k, list);
  }
  const groupMap = new Map(
    (Array.isArray(groups) ? groups : [])
      .filter((g) => g && typeof g.id === 'string')
      .map((g) => [g.id, g]),
  );
  const keepGroupIds = new Set<string>();
  const writable = new Set<string>();
  const layerHints = new Map<string, string[]>();
  const anchoredTargets: Array<{ node: TraceNode; anchor: unknown }> = [];
  const addLayerHint = (nodeId: string, anchor: unknown) => {
    if (!anchor || typeof anchor !== 'object' || Array.isArray(anchor)) return;
    const a = anchor as Record<string, unknown>;
    if (a.kind !== 'composition:layer') return;
    const layerLabel =
      typeof a.layerName === 'string' && a.layerName.trim()
        ? a.layerName.trim()
        : typeof a.layerId === 'string' && a.layerId.trim()
          ? a.layerId.trim()
          : '';
    if (!layerLabel) return;
    const parts = [`图层「${layerLabel}」`];
    const rawSteps = Array.isArray(a.instancePath) ? a.instancePath : [];
    const stepChain = rawSteps
      .map((s) =>
        s && typeof s === 'object'
          ? `${String((s as { composition?: unknown }).composition || '')}#${String((s as { layer?: unknown }).layer || '')}`
          : '',
      )
      .filter((x) => x && x !== '#');
    if (stepChain.length > 1) parts.push(stepChain.join(' > '));
    if (typeof a.frame === 'number' && Number.isFinite(a.frame))
      parts.push(`${Math.round(a.frame * 100) / 100}f`);
    if (typeof a.sourcePath === 'string' && a.sourcePath.trim()) parts.push(a.sourcePath.trim());
    const hint = parts.join(' ');
    const list = layerHints.get(nodeId) || [];
    if (!list.includes(hint)) list.push(hint);
    layerHints.set(nodeId, list);
  };
  for (const raw of Array.isArray(targets) ? targets : []) {
    const id = typeof raw === 'string' ? raw : String(raw?.id || '');
    if (!id) continue;
    const anchor = typeof raw === 'string' ? undefined : raw?.anchor;
    const g = groupMap.get(id);
    if (g) {
      keepGroupIds.add(g.id);
      for (const m of Array.isArray(g.members) ? g.members : []) {
        if (typeof m === 'string' && nodeIds.has(m)) {
          writable.add(m);
          addLayerHint(m, anchor);
          if (anchor) anchoredTargets.push({ node: nodeMap.get(m)!, anchor });
        }
      }
    } else if (nodeIds.has(id)) {
      writable.add(id);
      addLayerHint(id, anchor);
      if (anchor) anchoredTargets.push({ node: nodeMap.get(id)!, anchor });
    }
  }
  const extraIter = toIterable(extraWritable);
  for (const rawId of extraIter) {
    const id = String(rawId || '');
    if (id && nodeIds.has(id)) writable.add(id);
  }
  const scope = unionReadScopes(canvas, types, writable, '目标节点（可写）');
  if (anchoredTargets.length) {
    const itemNodeIds = new Set(scope.items.map((it) => it.node));
    const fileKeys = new Set(
      scope.files.map((f) => (f.asset ? anchorAssetKey(f.asset) : '')).filter(Boolean),
    );
    for (const entry of anchoredTargets) {
      const resolved = anchorResolver
        ? anchorResolver({ id: entry.node.id, asset: entry.node.asset }, entry.anchor)
        : defaultAnchorPaths(entry.anchor);
      for (const rawRel of resolved) {
        const rel = normalizeRelAnchorPath(rawRel);
        if (!rel) continue;
        const relKey = anchorAssetKey(rel);
        const matchingNodes = nodesByAssetKey.get(relKey) || [];
        for (const mn of matchingNodes) {
          if (!itemNodeIds.has(mn.id)) {
            itemNodeIds.add(mn.id);
            scope.items.push({
              node: mn.id,
              asset: mn.asset,
              ...(mn.label ? { label: mn.label } : {}),
              ...(mn.prompt ? { prompt: mn.prompt } : {}),
              hop: 1,
              kind: 'depend',
              why: '批注实例链（只读）',
            });
          }
          if (mn.asset) {
            const nk = anchorAssetKey(mn.asset);
            if (!fileKeys.has(nk)) {
              fileKeys.add(nk);
              scope.files.push({ asset: mn.asset, lines: null });
            }
          }
        }
        if (!fileKeys.has(relKey)) {
          fileKeys.add(relKey);
          scope.files.push({ asset: rel, lines: null });
        }
      }
    }
    if (scope.skipped.length) {
      scope.skipped = scope.skipped.filter((s) => !itemNodeIds.has(s.node));
    }
  }
  if (layerHints.size) {
    for (const item of scope.items) {
      const hints = layerHints.get(item.node);
      if (hints?.length) item.why = `${item.why} · ${hints.join('；')}`;
    }
  }
  return {
    writable,
    keepGroupIds,
    scope,
  };
}
