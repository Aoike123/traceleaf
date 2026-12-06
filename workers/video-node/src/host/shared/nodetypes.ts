// 节点类型：Host 和 Client 共用这一份（client 由 esbuild 打包进去）。
//
// 内容类型由节点包提供：
//   <插件>/nodes/<包>/              随应用分发的普通包
//   其它插件 registerNodePack(目录)  已安装的插件把自己的包注册进来
// 节点类型是开发级能力，工作区里没有节点包目录：项目数据（.vw/ 下的画布 / 参考 / 时间线）和节点定义是两回事。
// 类型 ID 由包声明；不同包争用同一 ID 时均报告冲突。
//
// 一个包 = 一个文件夹：pack.json（可选，{ label?, description? }）+ 若干个节点定义 *.json + 可选的脚本 / 样式。
// 节点定义：
//   {
//     "id": "md",                       必填，类型 id（字母、数字、-、_、.）
//     "label": "Markdown 文稿",          显示名
//     "category": "文档",                节点库里的分类，可以用 / 分层（"文档/脚本"）
//     "icon": "md",                     内置图标名（image video audio md html text file table code）或一两个字符
//     "match": ["*.md", "*.markdown"],  这个类型认哪些文件：glob，不含 / 的只比文件名；不写 = 只能手动指定
//     "priority": 0,                    多个类型都认同一个文件时，大的优先
//     "view": "markdown",               怎么显示：image video audio markdown html text file script
//     "media": "video",                 在时间线 / 成片里算什么媒体（mediaOf）：
//                                       image | video | audio | subtitle（字幕）| text（文字稿，放到字幕轨按字幕稿解析）| none（不进成片）
//                                       不写视为 none；片段源优先，有片段源就按片段源渲染
//     "size": [320, 240],               新建时的默认宽高
//     "editable": true,                 能在节点编辑器里改文件原文（须显式声明）
//     "interactive": true,              节点编辑器里能打开「和页面交互」（须显式声明）
//     "editor": "code",                 节点编辑器 id（md / image / video / code / audio …，缺省无专用编辑器）
//     "script": "csv.js",               view = script：渲染脚本（包内相对路径），在沙箱 iframe 里跑
//     "style": "csv.css",               view = script：可选样式
//     "input": "text",                  view = script：脚本拿到的文件内容，text（≤ 2 MB）| dataUrl（≤ 16 MB）| none
//     "options": {},                    原样交给视图 / 脚本
//     "trace": {                        子 agent 的可读范围从这种节点出发怎么往上游溯源（./trace.ts）
//       "derive": 1, "reference": 1, "depend": 0,   沿每种连线最多走几层（0–5，0 = 不走）；只按起点的类型算
//       "stop": false                   true = 走到它就停：它可读，但不再从它往上走
//     }                                 不写时停止追溯
//   }

export type TraceKind = 'derive' | 'reference' | 'depend';
export type TraceSettings = Record<TraceKind, number> & { stop: boolean };
export const TRACE_KINDS: TraceKind[] = ['derive', 'reference', 'depend'];
// 成品角色（任何类型）：只看直接来源，另外带上它已确认的参考（trace.ts 里处理）
export const PRODUCT_TRACE = { derive: 1, reference: 0, depend: 0 };
/** 校验 / 补全 trace：深度限制在 0–5，未声明时停止追溯 */
export function normalizeTrace(raw: unknown): TraceSettings {
  const r =
    raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {};
  const out: Partial<TraceSettings> = {};
  for (const k of TRACE_KINDS) {
    const v = r[k] ?? 0;
    out[k] = Math.max(0, Math.min(5, Math.floor(Number.isFinite(+v) ? +v : 0)));
  }
  out.stop = r.stop !== undefined ? !!r.stop : !raw;
  return out as TraceSettings;
}
const EDITOR_ID = /^[a-z][\w.-]{0,31}$/;
export type NodeOwner = { kind: 'unclaimed' } | { kind: 'package'; name: string };
const ID = /^[A-Za-z0-9][\w.-]{0,63}$/;
export interface NodeTypeOrigin {
  pack?: string;
  origin: string;
  file?: string;
}

export type NodeTypeDef = {
  id: string;
  label: string;
  category: string;
  icon: string;
  description: string;
  match: string[];
  priority: number;
  view: string;
  media?: string;
  editor: string;
  size: number[];
  editable: boolean;
  interactive: boolean;
  script?: string;
  style?: string;
  input?: string;
  initialDocument?: Record<string, unknown>;
  options: Record<string, unknown>;
  trace: TraceSettings;
  owner: NodeOwner;
  pack?: string;
  origin: string;
  file?: string;
};

export type NodeTypeCollection = Map<string, NodeTypeDef> | readonly NodeTypeDef[];

// ── glob ──
const globCache = new Map<string, RegExp>();
/** glob → 正则。** 跨目录，* / ? 不跨 /，{a,b} 任选；不区分大小写。 */
export function globRe(glob: string): RegExp {
  const cached = globCache.get(glob);
  if (cached) return cached;
  let re = '';
  for (let i = 0; i < glob.length; i++) {
    const ch = glob[i];
    if (ch === '*') {
      if (glob[i + 1] === '*') {
        i++;
        if (glob[i + 1] === '/') {
          i++;
          re += '(?:.*/)?';
        } else re += '.*';
      } else re += '[^/]*';
    } else if (ch === '?') re += '[^/]';
    else if (ch === '{') {
      const j = glob.indexOf('}', i);
      if (j < 0) {
        re += '\\{';
        continue;
      }
      re += `(?:${glob
        .slice(i + 1, j)
        .split(',')
        .map((s) => s.replace(/[.+^$()|[\]\\]/g, '\\$&').replace(/\*/g, '[^/]*'))
        .join('|')})`;
      i = j;
    } else re += ch.replace(/[.+^$()|[\]\\]/g, '\\$&');
  }
  const out = new RegExp(`^${re}$`, 'i');
  globCache.set(glob, out);
  return out;
}
const baseName = (p: string): string => String(p).split('/').pop() ?? '';
/** 这个类型认不认这个文件；返回匹配的那条 glob 的「具体程度」（越长越具体），不认返回 -1 */
export function matchScore(
  type: { match?: readonly string[] } | null | undefined,
  asset: unknown,
): number {
  if (typeof asset !== 'string' || !asset) return -1;
  let best = -1;
  for (const g of type?.match || []) {
    const target = g.includes('/') ? asset : baseName(asset);
    if (globRe(g).test(target)) best = Math.max(best, g.replace(/\*/g, '').length);
  }
  return best;
}

// ── 媒体种类 ──
// 节点在合成 / 成片里的媒体种类。none = 非直接音画素材。
export function mediaOf(typeDef: { media?: string } | null | undefined, _asset?: string): string {
  return typeDef?.media || 'none';
}

// ── 定义 ──
const isSize = (s: unknown): s is unknown[] =>
  Array.isArray(s) &&
  s.length === 2 &&
  s.every((v) => Number.isFinite(Number(v)) && Number(v) >= 40 && Number(v) <= 4000);
/**
 * 校验并补全一份节点定义。出错抛 Error（信息给人看）。
 * @param {object} raw JSON 原文
 * @param {{ pack?: string, origin: string, file?: string }} from
 */
export function normalizeType(raw: unknown, from: NodeTypeOrigin): NodeTypeDef {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw))
    throw new Error('节点定义必须是一个 JSON 对象');
  const r = raw as Record<string, unknown>;
  const id = String(r.id || '');
  if (!ID.test(id))
    throw new Error(`id 不合法：「${id}」（字母数字开头，只能有字母、数字、- _ .）`);
  const view = String(r.view || 'file');
  if (!ID.test(view)) throw new Error('view 必须是合法标识符');
  const media = r.media == null ? null : String(r.media);
  if (media !== null && !ID.test(media)) throw new Error('media 必须是合法标识符');
  const match =
    r.match == null
      ? []
      : Array.isArray(r.match)
        ? r.match.map(String).filter(Boolean)
        : [String(r.match)];
  if (view === 'script' && !r.script)
    throw new Error(`${id}：view 为 script 时必须给出 script（包内的 .js 文件）`);
  const rawInput = typeof r.input === 'string' ? r.input : '';
  const t: NodeTypeDef = {
    id,
    label: String(r.label || id),
    category:
      String(r.category || '其他')
        .split('/')
        .map((s) => s.trim())
        .filter(Boolean)
        .join('/') || '其他',
    icon: r.icon ? String(r.icon).slice(0, 16) : view,
    description: r.description ? String(r.description) : '',
    match,
    priority: Number.isFinite(Number(r.priority)) ? Number(r.priority) : 0,
    view,
    ...(media !== null ? { media } : {}),
    editor: EDITOR_ID.test(String(r.editor || '')) ? String(r.editor) : 'unclaimed',
    size: isSize(r.size) ? r.size.map((v) => Math.round(Number(v))) : [240, 64],
    // 能不能在检查器里改文件：md / 文本缺省可以；html / 脚本要定义里写 editable: true；图片、视频等二进制不行
    editable: r.editable === true,
    interactive: r.interactive === true,
    ...(view === 'script'
      ? {
          script: String(r.script),
          ...(r.style ? { style: String(r.style) } : {}),
          input:
            rawInput === 'text' || rawInput === 'dataUrl' || rawInput === 'none'
              ? rawInput
              : 'text',
        }
      : {}),
    ...(r.initialDocument && typeof r.initialDocument === 'object'
      ? { initialDocument: r.initialDocument as Record<string, unknown> }
      : {}),
    options:
      r.options && typeof r.options === 'object' ? (r.options as Record<string, unknown>) : {},
    trace: normalizeTrace(r.trace),
    owner: (from.pack ? { kind: 'package', name: from.pack } : { kind: 'unclaimed' }) as NodeOwner,
    ...(from.pack ? { pack: from.pack } : {}),
    origin: from.origin,
    ...(from.file ? { file: from.file } : {}),
  };
  return t;
}

/** 文件兜底类型：所有包都没认领这个文件、也没有 file 类型时用 */
export const FALLBACK = Object.freeze(
  normalizeType(
    {
      id: 'unclaimed',
      editor: 'unclaimed',
      label: '文件',
      category: '其他',
      match: [],
      priority: -1000,
      view: 'file',
    },
    { origin: 'unclaimed' },
  ),
);

/**
 * 给一个资产挑类型：节点钉了 type 且存在就用它；否则在 match 认领它的类型里挑
 * priority 大的 → glob 更具体的 → 稳定类型 ID。
 */
export function resolveType(
  types: NodeTypeCollection | null | undefined,
  asset: unknown,
  pinned?: string,
): NodeTypeDef;
export function resolveType(types: unknown, asset: unknown, pinned?: string): NodeTypeDef;
export function resolveType(types: unknown, asset: unknown, pinned?: string): NodeTypeDef {
  const list: readonly NodeTypeDef[] =
    types instanceof Map
      ? [...types.values()]
      : Array.isArray(types)
        ? (types as readonly NodeTypeDef[])
        : [];
  if (pinned) {
    const t = list.find((x) => x.id === pinned);
    if (t) return t;
  }
  let best: NodeTypeDef | null = null;
  let key: readonly [number, number, string] | null = null;
  for (const t of list) {
    const s = matchScore(t, asset);
    if (s < 0) continue;
    const k = [t.priority, s, t.id] as const;
    if (
      !key ||
      k[0] > key[0] ||
      (k[0] === key[0] && (k[1] > key[1] || (k[1] === key[1] && k[2] < key[2])))
    ) {
      best = t;
      key = k;
    }
  }
  return best || FALLBACK;
}
/** 能显示这个资产的所有类型（Inspector 里「换类型」用），按优先程度排 */
export function typesFor(
  types: NodeTypeCollection | null | undefined,
  asset: unknown,
): NodeTypeDef[];
export function typesFor(types: unknown, asset: unknown): NodeTypeDef[];
export function typesFor(types: unknown, asset: unknown): NodeTypeDef[] {
  const list: readonly NodeTypeDef[] =
    types instanceof Map
      ? [...types.values()]
      : Array.isArray(types)
        ? (types as readonly NodeTypeDef[])
        : [];
  return list
    .filter((t) => matchScore(t, asset) >= 0)
    .sort(
      (a, b) =>
        b.priority - a.priority ||
        matchScore(b, asset) - matchScore(a, asset) ||
        a.id.localeCompare(b.id),
    );
}

export const WORKER_STATUSES = Object.freeze([
  'idle',
  'running',
  'paused',
  'done',
  'error',
  'escalated',
] as const);
export type WorkerStatus = (typeof WORKER_STATUSES)[number];

// ── 画布的存储字段（Host 写盘 / Client 撤销比较都按这张表；展示用的 kind / view / exists / preview 不在里面）──
// v3：节点没有 type（类型由文件决定）、没有 section；容器只有组（groups.json），连线带 kind
export const FIELDS = {
  nodes: ['id', 'asset', 'label', 'x', 'y', 'w', 'h', 'viewport', 'role', 'productKind', 'prompt'],
  comments: [
    'id',
    'targets',
    'text',
    'at',
    'resolved',
    'resolvedBy',
    'resolvedAt',
    'replies',
    'sessionId',
    'parentSessionId',
    'workerStatus',
    'lastSummary',
    'escalated',
    'lastError',
  ],
  edges: ['id', 'from', 'to', 'kind', 'note', 'provenance', 'exportId'],
};
