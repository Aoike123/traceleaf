// 画布一键整理（浏览器和 host 共用的纯函数）：分层布局，箭头一律从左往右。
//
// - 有连线的节点按连通块各自排：沿连线算层（最长路径），层 = 列，从左到右；
//   列内按邻居的平均位置（重心法）来回扫几遍排序，减少交叉；同一组的成员挨在一起。
// - 每个组排成一整块（组内再分层 / 网格），组框不会被拉开去盖别人；组外的连通块和散节点另成一块。
// - 各块像书架一样一行行摆（整体接近 16:9）。
// - 整体左上角对齐整理前这些节点的左上角，所以「只整理选中的几个」不会把它们甩到别处。
// - 连线不该成环（画布本来就禁止）；万一有环，回边按不存在处理，不会死循环。
//
// layoutCanvas({ nodes, edges, groups, ids?, gapX?, gapY? }) → Map(id → { x, y })

const SWEEPS = 4;
export type Point = { x: number; y: number };
export type Size = { w: number; h: number };
type Graph = Map<string, string[]>;
type Block = Size & { res: Map<string, Point> };
type OrderedBlock = Block & { key: number };
export type LayoutNode = {
  id: string;
  x?: number | string;
  y?: number | string;
  w?: number | string;
  h?: number | string;
};
export type LayoutInput = {
  nodes?: LayoutNode[];
  edges?: Array<{ from: string; to: string }>;
  groups?: Array<{ id: string; members?: string[] }>;
  ids?: Iterable<string> | null;
  gapX?: number;
  gapY?: number;
};

function mustGet<K, V>(map: Map<K, V>, key: K): V {
  const value = map.get(key);
  if (value === undefined) throw new Error(`layoutCanvas: missing key ${String(key)}`);
  return value;
}

/** 有向图里的回边（DFS 遇到正在栈上的点）：分层时忽略它们 */
function backEdges(ids: string[], out: Graph): Set<string> {
  const state = new Map<string, number>(); // 1 = 在栈上，2 = 完成
  const back = new Set<string>();
  const visit = (start: string) => {
    const stack: Array<[string, number]> = [[start, 0]];
    state.set(start, 1);
    while (stack.length) {
      const top = stack[stack.length - 1];
      const next = (out.get(top[0]) || [])[top[1]++];
      if (next === undefined) {
        state.set(top[0], 2);
        stack.pop();
        continue;
      }
      const st = state.get(next);
      if (st === 1) back.add(`${top[0]}>${next}`);
      else if (!st) {
        state.set(next, 1);
        stack.push([next, 0]);
      }
    }
  };
  for (const id of ids) if (!state.get(id)) visit(id);
  return back;
}

/** 一个连通块：分层 + 排序 + 坐标（相对块的左上角） */
function layoutComponent(
  comp: string[],
  out: Graph,
  inn: Graph,
  size: Map<string, Size>,
  groupOf: Map<string, string>,
  origY: Map<string, number>,
  gapX: number,
  gapY: number,
): Block {
  const back = backEdges(comp, out);
  const succ = (id: string) => (out.get(id) || []).filter((t) => !back.has(`${id}>${t}`));
  const pred = (id: string) => (inn.get(id) || []).filter((f) => !back.has(`${f}>${id}`));
  // 最长路径分层：拓扑序里 layer(t) = max(layer(f) + 1)
  const indeg = new Map<string, number>(comp.map((id) => [id, pred(id).length]));
  const layer = new Map<string, number>();
  const queue = comp.filter((id) => !indeg.get(id));
  for (const id of queue) layer.set(id, 0);
  for (let i = 0; i < queue.length; i++) {
    const id = queue[i];
    for (const t of succ(id)) {
      layer.set(t, Math.max(layer.get(t) ?? 0, mustGet(layer, id) + 1));
      const nextIndeg = mustGet(indeg, t) - 1;
      indeg.set(t, nextIndeg);
      if (!nextIndeg) queue.push(t);
    }
  }
  for (const id of comp) if (!layer.has(id)) layer.set(id, 0); // 理论上到不了（回边已去掉）
  // 源头往后推：只有出边的节点放到它最早的下游前一列，避免全挤在第 0 列
  for (const id of [...queue].reverse()) {
    const s = succ(id);
    if (!pred(id).length && s.length)
      layer.set(id, Math.max(mustGet(layer, id), Math.min(...s.map((t) => mustGet(layer, t))) - 1));
  }
  const cols: string[][] = [];
  for (const id of comp) {
    const l = mustGet(layer, id);
    (cols[l] ??= []).push(id);
  }
  for (let i = 0; i < cols.length; i++) cols[i] ??= [];
  // 初始顺序：原来的上下位置
  for (const col of cols) col.sort((a, b) => mustGet(origY, a) - mustGet(origY, b));
  const pos = new Map<string, number>();
  const index = () => {
    for (const col of cols) col.forEach((id, i) => pos.set(id, i / Math.max(1, col.length - 1)));
  };
  index();
  const order = (col: string[], neigh: (id: string) => string[]) => {
    const bary = new Map<string, number>(
      col.map((id) => {
        const ns = neigh(id).filter((x) => pos.has(x));
        return [
          id,
          ns.length ? ns.reduce((s, x) => s + mustGet(pos, x), 0) / ns.length : mustGet(pos, id),
        ];
      }),
    );
    // 同组的成员用组内平均值排，挨在一起
    const gBary = new Map<string, [number, number]>();
    for (const id of col) {
      const g = groupOf.get(id);
      if (!g) continue;
      const cur = gBary.get(g) || [0, 0];
      gBary.set(g, [cur[0] + mustGet(bary, id), cur[1] + 1]);
    }
    const key = (id: string): number => {
      const g = groupOf.get(id);
      if (!g) return mustGet(bary, id);
      const gb = mustGet(gBary, g);
      return gb[0] / gb[1];
    };
    col.sort(
      (a, b) =>
        key(a) - key(b) ||
        String(groupOf.get(a) || '').localeCompare(String(groupOf.get(b) || '')) ||
        mustGet(bary, a) - mustGet(bary, b) ||
        mustGet(origY, a) - mustGet(origY, b),
    );
  };
  for (let s = 0; s < SWEEPS; s++) {
    for (let i = 1; i < cols.length; i++) order(cols[i], pred);
    index();
    for (let i = cols.length - 2; i >= 0; i--) order(cols[i], succ);
    index();
  }
  // 坐标：每列宽 = 列里最宽的节点；列内上下堆，按最高的那列居中
  const colW = cols.map((col) => Math.max(0, ...col.map((id) => mustGet(size, id).w)));
  const colH = cols.map(
    (col) => col.reduce((s, id) => s + mustGet(size, id).h, 0) + gapY * Math.max(0, col.length - 1),
  );
  const H = Math.max(0, ...colH);
  const res = new Map<string, Point>();
  let x = 0;
  cols.forEach((col, i) => {
    let y = (H - colH[i]) / 2;
    for (const id of col) {
      res.set(id, { x, y });
      y += mustGet(size, id).h + gapY;
    }
    x += colW[i] + gapX;
  });
  return { res, w: Math.max(0, x - gapX), h: H };
}

/**
 * 一组节点排成一块（相对左上角 0,0）：有连线的连通块各自分层后书架式摆，没连线的排网格在下面。
 * 返回 { res: Map(id → {x,y}), w, h }
 */
function packSet(
  ids: string[],
  out0: Graph,
  inn0: Graph,
  size: Map<string, Size>,
  groupOf: Map<string, string>,
  origX: Map<string, number>,
  origY: Map<string, number>,
  gapX: number,
  gapY: number,
): Block {
  const inSet = new Set(ids);
  const out: Graph = new Map(),
    inn: Graph = new Map();
  for (const id of ids) {
    out.set(
      id,
      (out0.get(id) || []).filter((t) => inSet.has(t)),
    );
    inn.set(
      id,
      (inn0.get(id) || []).filter((f) => inSet.has(f)),
    );
  }
  const comp = new Set<string>();
  const comps: string[][] = [];
  for (const id of ids) {
    if (comp.has(id)) continue;
    const c = [id];
    comp.add(id);
    for (let i = 0; i < c.length; i++)
      for (const m of [...mustGet(out, c[i]), ...mustGet(inn, c[i])])
        if (!comp.has(m)) {
          comp.add(m);
          c.push(m);
        }
    comps.push(c);
  }
  const minOf = (c: string[], m: Map<string, number>) => Math.min(...c.map((id) => mustGet(m, id)));
  const blocks = comps
    .filter((c) => c.length > 1)
    .map((c) => ({
      ...layoutComponent(c, out, inn, size, groupOf, origY, gapX, gapY),
      key: minOf(c, origY) * 1e6 + minOf(c, origX),
    }));
  const loose = comps.filter((c) => c.length === 1).map((c) => c[0]);
  const area = ids.reduce(
    (s, id) => s + (mustGet(size, id).w + gapY) * (mustGet(size, id).h + gapY),
    0,
  );
  const targetW = Math.max(
    ...blocks.map((b) => b.w),
    ...ids.map((id) => mustGet(size, id).w),
    Math.sqrt(area * 1.6) * 1.33,
  );
  const res = new Map<string, Point>();
  const shelf = shelve(
    blocks.sort((a, b) => a.key - b.key),
    targetW,
    gapX * 1.5,
    gapY * 3,
    (b, x, y) => {
      for (const [id, q] of b.res) res.set(id, { x: x + q.x, y: y + q.y });
    },
  );
  let y = shelf.h ? shelf.h + gapY * 3 : 0,
    w = shelf.w;
  if (loose.length) {
    loose.sort(
      (a, b) =>
        String(groupOf.get(a) || '~').localeCompare(String(groupOf.get(b) || '~')) ||
        mustGet(origY, a) - mustGet(origY, b) ||
        mustGet(origX, a) - mustGet(origX, b),
    );
    let gx = 0,
      rowH = 0;
    for (const id of loose) {
      const { w: nw, h: nh } = mustGet(size, id);
      if (gx > 0 && gx + nw > targetW) {
        gx = 0;
        y += rowH + gapY;
        rowH = 0;
      }
      res.set(id, { x: gx, y });
      gx += nw + gapY;
      rowH = Math.max(rowH, nh);
      w = Math.max(w, gx - gapY);
    }
    y += rowH;
  } else if (shelf.h) y = shelf.h;
  return { res, w, h: y };
}

/** 书架式摆块：一行放不下就换行。place(block, x, y)；返回整体 { w, h } */
function shelve<T extends Size>(
  blocks: T[],
  targetW: number,
  gx: number,
  gy: number,
  place: (block: T, x: number, y: number) => void,
): Size {
  let x = 0,
    y = 0,
    rowH = 0,
    w = 0;
  for (const b of blocks) {
    if (x > 0 && x + b.w > targetW) {
      x = 0;
      y += rowH + gy;
      rowH = 0;
    }
    place(b, x, y);
    x += b.w + gx;
    w = Math.max(w, x - gx);
    rowH = Math.max(rowH, b.h);
  }
  return { w, h: blocks.length ? y + rowH : 0 };
}

// 组框在成员包围盒外面还有一圈：顶上标题带、两侧和底边留白（世界坐标，按 100% 缩放估）
const GROUP_PAD = { top: 72, side: 24, bottom: 24 };

export interface LayoutRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/**
 * 为新建节点寻找无碰撞落点（预留框外标题与右上角批注钉安全间距 gapX=36, gapY=52）。
 * - 若显式指定 x/y 且与现有障碍物无碰撞，原样保留；
 * - 若省略坐标或命中碰撞，则沿障碍物外缘候选坐标就近寻找不重叠位置。
 */
export function findFreeNodeSpot(
  desired: { x?: number; y?: number; w: number; h: number },
  obstacles: ReadonlyArray<LayoutRect>,
  opts?: { gapX?: number; gapY?: number },
): Point {
  const gapX = opts?.gapX ?? 36;
  const gapY = opts?.gapY ?? 52;
  const w = Math.max(40, Math.round(desired.w || 240));
  const h = Math.max(30, Math.round(desired.h || 160));
  const hasExplicit =
    typeof desired.x === 'number' &&
    Number.isFinite(desired.x) &&
    typeof desired.y === 'number' &&
    Number.isFinite(desired.y);

  if (!obstacles.length) {
    return hasExplicit
      ? { x: Math.round(desired.x!), y: Math.round(desired.y!) }
      : { x: 120, y: 120 };
  }

  let minX = Infinity,
    minY = Infinity,
    maxX = -Infinity,
    maxY = -Infinity;
  for (const o of obstacles) {
    if (o.x < minX) minX = o.x;
    if (o.y < minY) minY = o.y;
    if (o.x + o.w > maxX) maxX = o.x + o.w;
    if (o.y + o.h > maxY) maxY = o.y + o.h;
  }

  const ax = hasExplicit
    ? Math.round(desired.x!)
    : maxX - minX < 1200
      ? Math.round(maxX + gapX)
      : Math.round(minX);
  const ay = hasExplicit
    ? Math.round(desired.y!)
    : maxX - minX < 1200
      ? Math.round(minY)
      : Math.round(maxY + gapY);

  const overlaps = (cx: number, cy: number) => {
    for (const o of obstacles) {
      if (
        cx < o.x + o.w + gapX &&
        cx + w + gapX > o.x &&
        cy < o.y + o.h + gapY &&
        cy + h + gapY > o.y
      ) {
        return true;
      }
    }
    return false;
  };

  if (!overlaps(ax, ay)) return { x: ax, y: ay };

  const xsSet = new Set<number>([ax, minX, maxX + gapX, 120]);
  const ysSet = new Set<number>([ay, minY, maxY + gapY, 120]);
  for (const o of obstacles) {
    xsSet.add(Math.round(o.x + o.w + gapX));
    xsSet.add(Math.round(o.x - w - gapX));
    ysSet.add(Math.round(o.y + o.h + gapY));
    ysSet.add(Math.round(o.y - h - gapY));
  }
  const xs = [...xsSet].sort((a, b) => Math.abs(a - ax) - Math.abs(b - ax));
  const ys = [...ysSet].sort((a, b) => Math.abs(a - ay) - Math.abs(b - ay));

  let best: Point | null = null;
  let bestScore = Infinity;
  for (const cx of xs) {
    for (const cy of ys) {
      if (overlaps(cx, cy)) continue;
      const dist = Math.hypot(cx - ax, (cy - ay) * 1.1);
      const negPenalty = (cx < 0 ? 500 : 0) + (cy < 0 ? 500 : 0);
      const dirPenalty = (cx < ax ? 2 : 0) + (cy < ay ? 1 : 0);
      const score = dist + negPenalty + dirPenalty;
      if (score < bestScore) {
        bestScore = score;
        best = { x: cx, y: cy };
      }
    }
  }
  return best ?? { x: Math.round(maxX + gapX), y: Math.round(minY) };
}

export function layoutCanvas({
  nodes = [],
  edges = [],
  groups = [],
  ids = null,
  gapX = 140,
  gapY = 48,
}: LayoutInput = {}): Map<string, Point> {
  const pick = ids ? new Set(ids) : null;
  const list = nodes.filter((n) => n && n.id && (!pick || pick.has(n.id)));
  if (!list.length) return new Map();
  const size = new Map(
    list.map((n) => [
      n.id,
      { w: Math.max(40, Number(n.w) || 240), h: Math.max(30, Number(n.h) || 160) },
    ]),
  );
  const origY = new Map(list.map((n) => [n.id, Number(n.y) || 0]));
  const origX = new Map(list.map((n) => [n.id, Number(n.x) || 0]));
  const groupOf = new Map<string, string>();
  for (const g of groups || [])
    for (const id of Array.isArray(g?.members) ? g.members : [])
      if (size.has(id) && !groupOf.has(id)) groupOf.set(id, g.id);
  const out: Graph = new Map(),
    inn: Graph = new Map();
  const seen = new Set<string>();
  for (const e of edges || []) {
    if (!e || e.from === e.to || !size.has(e.from) || !size.has(e.to)) continue;
    const k = `${e.from}>${e.to}`;
    if (seen.has(k)) continue;
    seen.add(k);
    const outList = out.get(e.from) ?? [];
    if (!out.has(e.from)) out.set(e.from, outList);
    outList.push(e.to);
    const innList = inn.get(e.to) ?? [];
    if (!inn.has(e.to)) inn.set(e.to, innList);
    innList.push(e.from);
  }
  const x0 = Math.min(...list.map((n) => mustGet(origX, n.id)));
  const y0 = Math.min(...list.map((n) => mustGet(origY, n.id)));
  const minOf = (c: string[], m: Map<string, number>) => Math.min(...c.map((id) => mustGet(m, id)));

  // 每个组排成一整块（组框不会被拉开、不会盖住别人）；组间的连线不参与摆放，只在组内分层
  const blocks: OrderedBlock[] = [];
  const byGroup: Graph = new Map();
  for (const n of list) {
    const g = groupOf.get(n.id);
    if (g) {
      const mem = byGroup.get(g) ?? [];
      if (!byGroup.has(g)) byGroup.set(g, mem);
      mem.push(n.id);
    }
  }
  for (const [, mem] of byGroup) {
    const b = packSet(mem, out, inn, size, groupOf, origX, origY, gapX * 0.6, gapY * 0.6);
    const res = new Map(
      [...b.res].map(([id, p]) => [id, { x: p.x + GROUP_PAD.side, y: p.y + GROUP_PAD.top }]),
    );
    blocks.push({
      res,
      w: b.w + GROUP_PAD.side * 2,
      h: b.h + GROUP_PAD.top + GROUP_PAD.bottom,
      key: minOf(mem, origY) * 1e6 + minOf(mem, origX),
    });
  }
  // 不在组里的：连通块（只看组外的连线）各成一块，没连线的最后排网格
  const free = list.map((n) => n.id).filter((id) => !groupOf.has(id));
  const rest = packSet(free, out, inn, size, groupOf, origX, origY, gapX, gapY);
  const freeLinked = free.filter(
    (id) =>
      (out.get(id) || []).some((t) => !groupOf.has(t)) ||
      (inn.get(id) || []).some((f) => !groupOf.has(f)),
  );
  // packSet 已经把组外的块排好；整体当成一个块放进书架，和组块一起排
  if (free.length)
    blocks.push({
      res: rest.res,
      w: rest.w,
      h: rest.h,
      key: freeLinked.length ? minOf(freeLinked, origY) * 1e6 + minOf(freeLinked, origX) : Infinity,
    });

  const area = list.reduce(
    (s, n) => s + (mustGet(size, n.id).w + gapY) * (mustGet(size, n.id).h + gapY),
    0,
  );
  const targetW = Math.max(...blocks.map((b) => b.w), Math.sqrt(area * 1.6) * 1.33, 1200);
  // 块的先后：上游块（有线连到别的块）排在前面，箭头尽量往右 / 往下走；同级按原来的位置
  const blockOf = new Map<string, number>();
  blocks.forEach((b, i) => {
    for (const id of b.res.keys()) blockOf.set(id, i);
  });
  const bOut: Array<Set<number>> = blocks.map(() => new Set<number>()),
    bIn: number[] = blocks.map(() => 0);
  for (const [f, ts] of out)
    for (const t of ts) {
      const a = blockOf.get(f),
        b = blockOf.get(t);
      if (a === undefined || b === undefined || a === b || bOut[a].has(b)) continue;
      bOut[a].add(b);
      bIn[b] += 1;
    }
  const order: OrderedBlock[] = [],
    done = new Set<number>();
  while (order.length < blocks.length) {
    // 没有未排上游的块里挑原位置最靠前的；有环就直接挑剩下最靠前的
    const ready = blocks.map((b, i) => i).filter((i) => !done.has(i));
    const free0 = ready.filter((i) => !bIn[i]);
    const i = (free0.length ? free0 : ready).sort((a, b) => blocks[a].key - blocks[b].key)[0];
    done.add(i);
    order.push(blocks[i]);
    for (const t of bOut[i]) bIn[t] -= 1;
  }
  const result = new Map<string, Point>();
  shelve(order, targetW, gapX * 1.5, gapY * 3, (b, x, y) => {
    for (const [id, p] of b.res)
      result.set(id, { x: Math.round(x0 + x + p.x), y: Math.round(y0 + y + p.y) });
  });
  return result;
}
