// v3 画布操作（M2）：在 v3 落盘（store）和文件系统（fsops）之上，实现客户端 / vw_* 工具用的「补丁」协议。
//
// 规则：
// - 节点类型只由文件决定：没有 type 字段，update 里的 type 一律忽略
// - 画布上只有一种容器：组（groups.json，显式成员，成员包围盒在客户端算）。节点不再有 section，文件位置和组无关
// - 把文件夹放上画布 = 给文件夹第一层文件建节点；建组时把这些节点作为一次性成员（见 groups.mjs）
// - md 不拆段：一个 .md 文件就是画布上的一个普通节点
// - 连线必须有类型：supersede（替代）/ derive（派生自）/ reference（引用）/ depend（依赖）
//   方向统一：from = 上游 / 旧版，to = 下游 / 新版；禁止成环（任何类型合起来算）；
//   一个版本只能被一个直接后继替代（再连第二条替代要 replace: true，旧的那条会被换掉）
// - 成片参考：refs.json（三态、分类）+ timeline.json（参考轨 / 成品轨、折叠展开、clips）。M4 起走 clips / tracks 协议
import fs from 'node:fs';
import { initialFileText } from './initial-content.ts';
import path from 'node:path';
import { atomicWrite, err, uid } from '../storage/store.ts';
import type { ProjectStore } from '../storage/store.ts';
import { collectSnapshot, pathBetween } from '../storage/trash-meta.ts';
import { createFs, validateFsOpItem } from '../storage/fsops.ts';
import { EDGE_KINDS } from '../../shared/lineage.ts';
import type { FileUndo, ProjectFs } from '../storage/fsops.ts';
import { resolveType, mediaOf, FALLBACK } from '../../shared/nodetypes.ts';
import { findFreeNodeSpot, type LayoutRect } from '../../shared/layout.ts';
import { REF_STATUS, REF_CATEGORIES, categoryOf } from '../../shared/refs.ts';
import { applyCommentPatch, pruneComments, putComment, sanitizePutComment } from './annotations.ts';
import {
  buildProductSources,
  protectedEdgeReason,
  type ExportCurrentHashes,
} from './lineage-sync.ts';
import type {
  CanvasComment,
  CanvasData,
  CanvasEdge,
  CanvasNode,
  CanvasNodeInput,
  CanvasPatch,
  CanvasReference,
  EdgeProvenance,
  JournalEntry,
  ScriptPathOf,
  StoreDataMap,
  StoreFileName,
  StoreWriteOptions,
} from '../storage/types.ts';
import { errorCode } from '../../adapter/errors.ts';

export interface CanvasSpace {
  dir: string;
  store: ProjectStore;
  fs: ProjectFs;
}

export { EDGE_KINDS };
const EDGE_PROVENANCES = ['export', 'generate', 'ref-apply', 'manual'] as const;
const isEdgeProvenance = (v: unknown): v is EdgeProvenance =>
  typeof v === 'string' && (EDGE_PROVENANCES as readonly string[]).includes(v);
export const EDGE_LABEL: Record<string, string> = {
  supersede: '替代',
  derive: '派生自',
  reference: '引用',
  depend: '依赖',
};
const SKIP = /^(\.|node_modules$|__pycache__$)/;
const HEAD = 40,
  PAD = 16,
  GAP = 14;
const NODE_KEYS = [
  'id',
  'asset',
  'label',
  'x',
  'y',
  'w',
  'h',
  'viewport',
  'role',
  'productKind',
  'prompt',
];
// 生成物的提示词（生图 / 生视频 / 生音频）：存在节点上，不单独建节点；子 agent 能读这个节点就能读到它
const PROMPT_MAX = 8000;
const promptOf = (v: unknown) =>
  String(v ?? '')
    .replace(/\r\n/g, '\n')
    .trim()
    .slice(0, PROMPT_MAX);
const pick = (keys: readonly string[], it: Record<string, unknown>) =>
  Object.fromEntries(keys.filter((k) => it[k] !== undefined).map((k) => [k, it[k]]));
const num = (v: unknown, d: number) => (Number.isFinite(Number(v)) ? Number(v) : d);

/**
 * 给客户端 / 工具看的画布：
 *   nodes、edges（带 kind）、comments、
 *   references（参考三态 + 停靠位置）、registered（已确认参考的节点 id）、
 *   clips（时间线片段）、timeline.tracks（参考轨 / 成品轨设置）、refs（媒体池用的参考片段投影）
 * 组在 groups.json，不在这里；客户端另拉 /vw-api/groups。
 */
export function logical(
  space: { store: Pick<ProjectStore, 'read'>; dir?: string },
  opts?: {
    resolveSourceHashes?: (compositionPath: string) => ExportCurrentHashes | null | undefined;
  },
) {
  const { store } = space;
  const c = store.read('canvas').data;
  const refs = store.read('refs').data.refs;
  const { products } = store.read('products').data;
  const nodes = c.nodes.map((n) => ({ ...n }));
  const confirmed = refs.filter((r) => r.status === 'confirmed');
  const nodeById = new Map<string, CanvasNode>(c.nodes.map((n) => [n.id, n]));
  // 参考三态（M3）：分类 / 用途 / 证据链。evidence 只给有 id 的真实连线；用途没写就按「引用」关系推导。
  const usedBy = new Map<string, CanvasEdge[]>();
  for (const e of c.edges)
    if (e.kind === 'reference') {
      let list = usedBy.get(e.from);
      if (!list) {
        list = [];
        usedBy.set(e.from, list);
      }
      list.push(e);
    }
  const references = refs.flatMap((r) => {
    const n = nodeById.get(r.node);
    if (!n || n.role === 'product') return [];
    const used = usedBy.get(r.node) || [];
    const want = new Set([
      ...(Array.isArray(r.evidence) ? r.evidence : []),
      ...used.map((e) => e.id).filter(Boolean),
    ]);
    const evidence = c.edges.filter((e) => e.id && want.has(e.id)).map((e) => e.id);
    const labels = used.map((e) => labelOf(c, e.to));
    return [
      {
        node: r.node,
        status: r.status && REF_STATUS.includes(r.status) ? r.status : 'candidate',
        category: r.category || 'other',
        ...(r.purpose ? { purpose: r.purpose } : {}),
        ...(labels.length ? { purposeDerived: `被「${labels.join('」「')}」引用` } : {}),
        ...(evidence.length ? { evidence } : {}),
        ...(r.categoryUncertain ? { categoryUncertain: true } : {}),
      },
    ];
  });
  const productSources = buildProductSources({
    nodes: c.nodes,
    edges: c.edges,
    products,
    dir: space.dir,
    resolveSourceHashes: opts?.resolveSourceHashes,
  });
  return {
    version: 3,
    nodes,
    edges: c.edges.map((e) => ({ ...e })),
    comments: c.comments.map((x) => ({ ...x })),
    registered: confirmed.map((r) => r.node),
    references,
    productSources,
  };
}

/**
 * 给客户端用：补上 kind（= 节点类型 id）/ view / exists / preview / mtime（不落盘）
 * @param {Map<string, object>} types
 * @param {(t: object) => string|null} scriptOf 脚本节点：类型 → 脚本绝对路径（脚本改了也要重新渲染）
 */
export function enrich(
  dir: string,
  c: CanvasData,
  types: unknown = new Map(),
  scriptOf: ScriptPathOf = (_nodeType) => null,
) {
  const head = (abs: string, max: number) => {
    try {
      const fd = fs.openSync(abs, 'r');
      const b = Buffer.alloc(max);
      const n = fs.readSync(fd, b, 0, max, 0);
      fs.closeSync(fd);
      return b.subarray(0, n).toString('utf8');
    } catch {
      return '';
    }
  };
  const readJsonSafe = (abs: string): unknown => {
    try {
      const st = fs.statSync(abs);
      if (!st.isFile() || st.size > 512 * 1024) return undefined;
      return JSON.parse(fs.readFileSync(abs, 'utf8'));
    } catch {
      return undefined;
    }
  };
  const clipLine = (raw: unknown, max = 80): string => {
    const s = String(raw ?? '')
      .replace(/\s+/g, ' ')
      .trim();
    if (!s) return '';
    return s.length > max ? `${s.slice(0, max - 1)}…` : s;
  };
  const summarizeVoiceDoc = (doc: unknown): string => {
    if (!doc || typeof doc !== 'object' || Array.isArray(doc)) return '配音轨';
    const rec = doc as { sentences?: unknown };
    const sentences = Array.isArray(rec.sentences) ? rec.sentences : [];
    const count = sentences.length;
    if (count === 0) return '配音轨 · 暂无台词';
    let excerpt = '';
    for (const s of sentences) {
      if (s && typeof s === 'object' && typeof (s as { text?: unknown }).text === 'string') {
        const line = clipLine((s as { text: string }).text, 80);
        if (line) {
          excerpt = line;
          break;
        }
      }
    }
    return excerpt ? `配音轨 · ${count} 句台词\n${excerpt}` : `配音轨 · ${count} 句台词`;
  };
  const summarizeCompositionDoc = (doc: unknown): string => {
    if (!doc || typeof doc !== 'object' || Array.isArray(doc)) return '合成序列';
    const rec = doc as { layers?: unknown; duration?: unknown };
    const layers = Array.isArray(rec.layers) ? rec.layers : [];
    const count = layers.length;
    const dur =
      typeof rec.duration === 'number' && Number.isFinite(rec.duration) && rec.duration > 0
        ? ` · ${rec.duration.toFixed(1)}s`
        : '';
    return count > 0 ? `合成序列 · ${count} 个图层${dur}` : `合成序列 · 暂无图层${dur}`;
  };
  const summarizeGenericJson = (doc: unknown): string => {
    if (doc === undefined || doc === null || typeof doc !== 'object') return '';
    if (Array.isArray(doc)) return `结构化数据 · ${doc.length} 项`;
    const rec = doc as { sentences?: unknown; layers?: unknown; title?: unknown; name?: unknown };
    if (Array.isArray(rec.sentences)) return summarizeVoiceDoc(doc);
    if (Array.isArray(rec.layers)) return summarizeCompositionDoc(doc);
    const label =
      typeof rec.title === 'string' && rec.title.trim()
        ? clipLine(rec.title, 60)
        : typeof rec.name === 'string' && rec.name.trim()
          ? clipLine(rec.name, 60)
          : '';
    return label ? `结构化数据 · ${label}` : '';
  };
  const summarizeNodePreview = (abs: string, asset: string, view: string, kind: string): string => {
    const lower = asset.toLowerCase();
    const isVoice = lower.endsWith('.voice.json') || kind === 'voice';
    const isComposition = lower.endsWith('.composition.json') || kind === 'composition';
    const isJsonExt = lower.endsWith('.json');
    if (isVoice) return summarizeVoiceDoc(readJsonSafe(abs));
    if (isComposition) return summarizeCompositionDoc(readJsonSafe(abs));
    if (isJsonExt) {
      if (view !== 'markdown' && view !== 'text') return '';
      return summarizeGenericJson(readJsonSafe(abs));
    }
    if (view !== 'markdown' && view !== 'text') return '';
    const raw = head(abs, 1200);
    const trimmed = raw.trimStart();
    if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
      const parsed = readJsonSafe(abs);
      if (parsed !== undefined && typeof parsed === 'object' && parsed !== null) {
        return summarizeGenericJson(parsed);
      }
    }
    return raw;
  };
  const nodes = c.nodes.map((n) => {
    const asset = typeof n?.asset === 'string' ? n.asset : '';
    const abs = asset ? path.resolve(dir, asset) : '';
    // 项目 JSON 不是授权凭据；禁止伪造 asset 让宿主读取外部文本预览。
    const exists = !!abs && abs.startsWith(path.resolve(dir) + path.sep) && fs.existsSync(abs);
    const t = resolveType(types, asset);
    const view = t.view;
    let preview = '';
    if (exists) preview = summarizeNodePreview(abs, asset, view, t.id);
    let mtime;
    if (
      exists &&
      (view === 'markdown' || view === 'html' || view === 'script' || view === 'text')
    ) {
      mtime = Math.round(fs.statSync(abs).mtimeMs);
      const sp = view === 'script' && scriptOf(t);
      if (sp) {
        try {
          mtime = Math.max(mtime, Math.round(fs.statSync(sp).mtimeMs));
        } catch {
          /* 脚本不见了 */
        }
      }
    }
    return {
      ...n,
      asset,
      kind: t.id,
      view,
      media: mediaOf(t, asset),
      ...(t.editable ? { editable: true } : {}),
      ...(t.interactive ? { interactive: true } : {}),
      exists,
      preview: preview.slice(0, 600),
      ...(mtime ? { mtime } : {}),
    };
  });
  return { ...c, nodes };
}

/**
 * 改画布。字段全部可选（没有 type；画布上只有组一种容器，组在 groups.json）：
 *   fs: [undo]                      先执行文件操作描述（撤销 / 重做「移动文件」用，见 fsops.apply）
 *   files: [{ op: mkdir|create|rename|move|copy|remove|restore, ... }]  文件管理器操作（参数同 fsops），逆操作进 undoFs
 *   addNodes: [{ asset, label?, x, y, w?, h?, role?, productKind?, prompt? }]   prompt = 生成物的提示词
 *   addFolderNodes: [{ asset, x?, y? }]
 *                给一个真实文件夹的第一层文件建节点（已在画布上的同 asset 节点复用并重排进网格）；只建节点，不碰文件
 *   update: [{ id, x?, y?, w?, h?, label?, viewport?, text?, resolved?, role?, productKind? }]
 *   remove: [id]                    节点 / 批注；只从画布移除，文件不动
 *   link: [{ from, to, kind, note?, replace? }]   已有的线再 link = 改类型 / 备注
 *   unlink: [{ from, to }]
 *   addComments: [{ targets: [{ id, anchor? }], text }]  只有人能建（agent 调会 403）；reply: [{ id, text }]（见 annotations.mjs）
 *   references: [{ node, status?, category?, purpose?, evidence?, remove? }] 参考三态（候选 / 已确认 / 已排除）
 *                agent 不给 status 默认 candidate，也能显式 confirmed / excluded；确认要过前置条件（4.5 节）；evidence = 连线 id 数组
 *   clips: [{ id?, node, track?, start?, dur?, in?, out? }] 时间线片段（参考 / 成品；见 v3/timeline.mjs）
 *   clipRemove: [id] 从时间线移除；removeClips: [id] 撤销「新建片段」用（直接删）
 *   tracks: { ref?: 名字 | { name?, collapsed?, order? }, product?: [{ id, kind, label, order }] }
 *   put: { nodes?, comments?, edges?, clips? }  原样写回整条记录（撤销 / 重做用）
 * 返回 { created: [id], undoFs: [undo] }（undoFs = 这次文件操作的逆操作，客户端放进撤销历史）
 */
const isPlainObj = (v: unknown): v is Record<string, unknown> =>
  !!v && typeof v === 'object' && !Array.isArray(v);

export function validateCanvasPatch(files: { norm: (rel: string) => string }, p: CanvasPatch) {
  if (!isPlainObj(p)) throw err(400, '画布补丁必须是对象');
  for (const field of [
    'fs',
    'files',
    'addNodes',
    'addFolderNodes',
    'update',
    'remove',
    'link',
    'unlink',
    'references',
    'addComments',
    'reply',
  ] as const) {
    if (p[field] !== undefined && !Array.isArray(p[field])) throw err(400, `${field} 必须是数组`);
  }
  for (const u of p.fs || []) validateFsOpItem(u, 'undo', 0, { requireWitness: false });
  for (const f of p.files || []) validateFsOpItem(f, 'files');
  if (p.put !== undefined) {
    if (!isPlainObj(p.put)) throw err(400, 'put 必须是对象');
    for (const k of ['nodes', 'edges', 'comments'] as const) {
      if (p.put[k] !== undefined && !Array.isArray(p.put[k])) throw err(400, `put.${k} 必须是数组`);
    }
  }
  for (const raw of (p.put?.nodes as unknown[]) || []) {
    if (!isPlainObj(raw)) throw err(400, 'put.nodes 每项必须是对象');
    if (typeof raw.asset !== 'string' || !raw.asset.trim())
      throw err(400, 'put.nodes 每项必须有非空字符串 asset');
    const rel = files.norm(raw.asset);
    if (!rel) throw err(400, 'put.nodes 每项必须有非空字符串 asset');
  }
  for (const spec of (p.addNodes as unknown[]) || []) {
    if (!isPlainObj(spec)) throw err(400, 'addNodes 每项必须是对象');
    if (typeof spec.asset !== 'string') throw err(400, 'asset 必须是字符串');
  }
  for (const spec of (p.addFolderNodes as unknown[]) || []) {
    if (!isPlainObj(spec)) throw err(400, 'addFolderNodes 每项必须是对象');
    if (typeof spec.asset !== 'string') throw err(400, '路径必须是字符串');
  }
  for (const u of (p.update as unknown[]) || []) {
    if (!isPlainObj(u)) throw err(400, 'update 每项必须是对象');
  }
  for (const e of (p.link as unknown[]) || []) {
    if (!isPlainObj(e)) throw err(400, 'link 每项必须是对象');
  }
  for (const e of (p.unlink as unknown[]) || []) {
    if (!isPlainObj(e)) throw err(400, 'unlink 每项必须是对象');
  }
}

function outermostMissingAncestor(dir: string, absTarget: string): string | null {
  const realRoot = fs.realpathSync(dir);
  let cur = path.resolve(absTarget);
  let top: string | null = null;
  while (cur !== realRoot && cur.startsWith(realRoot + path.sep) && !fs.existsSync(cur)) {
    top = cur;
    cur = path.dirname(cur);
  }
  return top;
}

function renameOrCopyLocal(src: string, dst: string) {
  try {
    fs.renameSync(src, dst);
  } catch (e: unknown) {
    if (errorCode(e) !== 'EXDEV') throw e;
    fs.cpSync(src, dst, { recursive: true, preserveTimestamps: true });
    fs.rmSync(src, { recursive: true, force: true });
  }
}

interface FsOpOutcome {
  path?: string;
  trash?: string;
  undo?: FileUndo | null;
  [key: string]: unknown;
}

export function applyPatch(
  space: CanvasSpace,
  p: CanvasPatch = {},
  types: unknown = new Map(),
  {
    actor = 'human',
    hydrateCommentSession,
    trustedSessionFields,
  }: {
    actor?: string;
    hydrateCommentSession?: (commentId: string) => Partial<CanvasComment> | null;
    trustedSessionFields?: boolean;
  } = {},
) {
  const { store, fs: files = createFs(store), dir } = space;
  validateCanvasPatch(files, p);
  const created: string[] = [];
  const undoFs: unknown[] = [];

  return files.transaction((tx) => {
    const fileOps: FsOpOutcome[] = [];
    const rollbacks = tx.rollback;

    const runFsWithRollback = (
      opSpec: Record<string, unknown>,
      execFn: () => FsOpOutcome,
    ): FsOpOutcome => {
      const missingFor = (relPath: string) => {
        try {
          return outermostMissingAncestor(dir, files.abs(relPath));
        } catch {
          return null;
        }
      };
      const missingDirFor = (relPath: string) => {
        try {
          return outermostMissingAncestor(dir, path.dirname(files.abs(relPath)));
        } catch {
          return null;
        }
      };
      if (opSpec.op === 'voice-revision') {
        const result = execFn();
        const inverse = result.undo;
        if (inverse)
          rollbacks.push(() => {
            files.apply(inverse, { actor });
          });
        return result;
      }
      if (opSpec.op === 'write' && typeof opSpec.path === 'string') {
        const target = files.abs(opSpec.path);
        const previous = fs.readFileSync(target);
        const result = execFn();
        rollbacks.push(() => atomicWrite(target, previous));
        return result;
      }
      if (opSpec.op === 'mkdir' || opSpec.op === 'create') {
        const top = typeof opSpec.path === 'string' && opSpec.path ? missingFor(opSpec.path) : null;
        const r = execFn();
        if (top) rollbacks.push(() => fs.rmSync(top, { recursive: true, force: true }));
        else if (r?.path) {
          const p = r.path;
          rollbacks.push(() => fs.rmSync(files.abs(p), { recursive: true, force: true }));
        }
        return r;
      }
      if (opSpec.op === 'copy') {
        const top = typeof opSpec.to === 'string' && opSpec.to ? missingFor(opSpec.to) : null;
        const r = execFn();
        if (top) rollbacks.push(() => fs.rmSync(top, { recursive: true, force: true }));
        else if (r?.path) {
          const p = r.path;
          rollbacks.push(() => fs.rmSync(files.abs(p), { recursive: true, force: true }));
        }
        return r;
      }
      if (opSpec.op === 'move' || opSpec.op === 'rename') {
        let topDir: string | null = null;
        if (opSpec.op === 'move' && typeof opSpec.to === 'string' && opSpec.to)
          topDir = missingDirFor(opSpec.to);
        if (
          opSpec.op === 'rename' &&
          typeof opSpec.path === 'string' &&
          typeof opSpec.name === 'string' &&
          opSpec.name &&
          !/[\\/\0]|^\.\.?$/.test(opSpec.name)
        ) {
          try {
            const n = files.norm(opSpec.path);
            const parent = path.posix.dirname(n);
            topDir = missingDirFor(parent === '.' ? opSpec.name : `${parent}/${opSpec.name}`);
          } catch {
            /* 交给 files.rename 报 */
          }
        }
        const r = execFn();
        if (r?.undo?.op === 'move') {
          const dstAbs = files.abs(r.undo.from ?? '');
          const srcAbs = files.abs(r.undo.to ?? '');
          rollbacks.push(() => {
            fs.mkdirSync(path.dirname(srcAbs), { recursive: true });
            renameOrCopyLocal(dstAbs, srcAbs);
            if (topDir) fs.rmSync(topDir, { recursive: true, force: true });
          });
        }
        return r;
      }
      return execFn();
    };

    // 0) 文件操作：fs = 撤销描述（fsops.apply）；files = 文件管理器的操作（新建 / 改名 / 移动 / 删除进回收站 / 恢复）
    for (const u of p.fs || []) {
      const r = runFsWithRollback(
        u as unknown as Record<string, unknown>,
        () => files.apply(u as unknown as FileUndo, { actor }) as FsOpOutcome,
      );
      fileOps.push(r);
      if (r?.undo) undoFs.push(r.undo);
    }
    for (const f of p.files || []) {
      const r = runFsWithRollback(f, () => {
        switch (f.op) {
          case 'mkdir':
            return files.mkdir(f.path ?? '', { actor });
          case 'create':
            return files.createFile(f.path ?? '', initialFileText(f.path ?? '', f.text, types), {
              actor,
            });
          case 'rename':
            return files.rename(f.path ?? '', f.name ?? '', { actor });
          case 'move':
            return files.move(f.from ?? '', f.to ?? '', { actor });
          case 'copy':
            return files.copy(f.from ?? '', f.to, { actor });
          case 'remove':
            return files.remove(f.path ?? '', { actor, purge: f.purge });
          case 'restore':
            return files.restore(f.trash ?? '', { actor, to: f.to });
          default:
            throw err(400, `不认识的文件操作：${f.op}`);
        }
      });
      fileOps.push(r);
      if (r?.path) created.push(r.path);
      if (r?.undo) undoFs.push(r.undo);
    }

    // 1..5) 在内存暂存 store 上跑完 canvas / _removed / refs / timeline / deriveRefClips，全部通过后再原子提交
    const stagedMem = new Map<StoreFileName, { rev: number; data: StoreDataMap[StoreFileName] }>();
    const stagedOps: Array<
      | {
          kind: 'write';
          name: StoreFileName;
          data: StoreDataMap[StoreFileName];
          opts: StoreWriteOptions;
        }
      | { kind: 'journal'; entry: JournalEntry }
    > = [];
    const stagedRead = <K extends StoreFileName>(
      name: K,
    ): { rev: number; data: StoreDataMap[K] } => {
      if (!stagedMem.has(name)) {
        const cur = store.read(name);
        stagedMem.set(name, { rev: cur.rev, data: structuredClone(cur.data) });
      }
      const hit = stagedMem.get(name);
      if (!hit) throw err(500, `暂存状态缺失：${name}`);
      return { rev: hit.rev, data: structuredClone(hit.data) as StoreDataMap[K] };
    };
    const stagedWrite = <K extends StoreFileName>(
      name: K,
      data: StoreDataMap[K],
      opts: StoreWriteOptions = {},
    ) => {
      const existing = stagedMem.get(name);
      const cur =
        existing ??
        (() => {
          const r = store.read(name);
          const e = { rev: r.rev, data: structuredClone(r.data) };
          stagedMem.set(name, e);
          return e;
        })();
      if (opts.baseRev !== undefined && opts.baseRev !== cur.rev) {
        throw err(409, `${name} 已被改过（当前 rev ${cur.rev}，你基于 ${opts.baseRev}）`, {
          rev: cur.rev,
        });
      }
      const nextRev = cur.rev + 1;
      const cloned = structuredClone(data);
      stagedMem.set(name, { rev: nextRev, data: cloned });
      stagedOps.push({ kind: 'write', name, data: structuredClone(cloned), opts });
      return { rev: nextRev };
    };
    const stagedUpdate = <K extends StoreFileName, Result>(
      name: K,
      fn: (data: StoreDataMap[K]) => Result,
      opts: StoreWriteOptions = {},
    ) => {
      const { rev, data } = stagedRead(name);
      const result = fn(data);
      const { rev: nrev } = stagedWrite(name, data, { ...opts, baseRev: opts.baseRev ?? rev });
      return { rev: nrev, data, result };
    };
    const stagedStore = {
      ...store,
      read: stagedRead,
      write: stagedWrite,
      update: stagedUpdate,
      journal: (entry: JournalEntry) => {
        stagedOps.push({ kind: 'journal', entry });
      },
    };
    const stagedSpace = { ...space, store: stagedStore };

    const removedIds = new Set<string>();

    // 1) canvas 本体
    stagedStore.update(
      'canvas',
      (c) => {
        const node = (id: string) => c.nodes.find((x) => x.id === id);
        // 批注可以指向节点，也可以指向组（组的批注由人用批注工具点出来）
        const groupIds = new Set((stagedStore.read('groups').data.groups || []).map((g) => g.id));
        const target = (id: string) => node(id) || groupIds.has(id);

        for (const [k, list] of Object.entries(p.put || {})) {
          if (!Array.isArray(list)) continue;
          for (const raw of list) {
            if (!raw || typeof raw !== 'object' || Array.isArray(raw)) continue;
            const rawObj = raw as Record<string, unknown>;
            const at =
              typeof rawObj.at === 'number' && Number.isInteger(rawObj.at) ? rawObj.at : -1;
            if (k === 'edges') {
              const from = typeof rawObj.from === 'string' ? rawObj.from : '';
              const to = typeof rawObj.to === 'string' ? rawObj.to : '';
              if (!from || !to) continue;
              const i = c.edges.findIndex((x) => x.from === from && x.to === to);
              if (i >= 0) {
                const reason = protectedEdgeReason(c.edges[i], actor);
                if (reason) throw err(403, reason);
              }
              const keep = i >= 0 ? c.edges[i].id : null;
              const rawId = typeof rawObj.id === 'string' ? rawObj.id : '';
              const idOk =
                rawId && !c.edges.some((x) => x.id === rawId && x.from === from && x.to === to);
              const rawKind = typeof rawObj.kind === 'string' ? rawObj.kind : '';
              const trustedActor = actor === 'system' || actor === 'human';
              const provenance = trustedActor
                ? isEdgeProvenance(rawObj.provenance)
                  ? rawObj.provenance
                  : i >= 0
                    ? c.edges[i].provenance
                    : undefined
                : i >= 0
                  ? c.edges[i].provenance
                  : undefined;
              const exportId = trustedActor
                ? typeof rawObj.exportId === 'string' && rawObj.exportId
                  ? rawObj.exportId
                  : i >= 0
                    ? c.edges[i].exportId
                    : undefined
                : i >= 0
                  ? c.edges[i].exportId
                  : undefined;
              const e: CanvasEdge = {
                id: keep || (idOk ? rawId : uid('e')),
                from,
                to,
                kind: (EDGE_KINDS as readonly string[]).includes(rawKind) ? rawKind : 'reference',
                ...(typeof rawObj.note === 'string' && rawObj.note ? { note: rawObj.note } : {}),
                ...(provenance ? { provenance } : {}),
                ...(exportId ? { exportId } : {}),
              };
              if (i >= 0) c.edges[i] = e;
              else c.edges.push(e);
              continue;
            }
            if (k === 'nodes') {
              const rel = files.norm(String(rawObj.asset ?? ''));
              if (!rel) throw err(400, 'put.nodes 每项必须有非空字符串 asset');
              if (typeof rawObj.id !== 'string' || !rawObj.id.trim()) continue;
              const it = { ...pick(NODE_KEYS, rawObj), asset: rel } as CanvasNode;
              const i = c.nodes.findIndex((x) => x.id === it.id);
              if (c.nodes[i]?.asset !== rel) assertCanvasAsset(files, rel);
              if (i >= 0)
                c.nodes[i] = {
                  ...it,
                  ...(c.nodes[i].asset === rel && c.nodes[i].broken ? { broken: true } : {}),
                };
              else if (at >= 0) c.nodes.splice(Math.min(at, c.nodes.length), 0, it);
              else c.nodes.push(it);
              continue;
            }
            if (k === 'comments') {
              if (typeof rawObj.id !== 'string' || !rawObj.id.trim()) continue;
              const parsed = putComment(rawObj as unknown as CanvasComment, (id) => !!target(id));
              if (!parsed) continue;
              const existing = c.comments.find((x) => x.id === parsed.id);
              const it = sanitizePutComment(parsed, existing, {
                actor,
                hydrateSession: hydrateCommentSession,
                trustedSessionFields,
              });
              const i = c.comments.findIndex((x) => x.id === it.id);
              if (i >= 0)
                c.comments[i] = { ...it, ...(c.comments[i].broken ? { broken: true } : {}) };
              else if (at >= 0) c.comments.splice(Math.min(at, c.comments.length), 0, it);
              else c.comments.push(it);
            }
          }
        }

        if ((p.addNodes && p.addNodes.length) || (p.addFolderNodes && p.addFolderNodes.length)) {
          const obstacles: LayoutRect[] = c.nodes.map((n) => ({
            x: Number(n.x) || 0,
            y: Number(n.y) || 0,
            w: Number(n.w) || 240,
            h: Number(n.h) || 160,
          }));
          const nodeMap = new Map(c.nodes.map((n) => [n.id, n]));
          try {
            const gs = stagedStore.read('groups').data.groups || [];
            for (const gr of gs) {
              const mem = (Array.isArray(gr.members) ? gr.members : [])
                .map((id) => nodeMap.get(id))
                .filter((n): n is CanvasNode => Boolean(n));
              if (!mem.length) continue;
              const gx0 = Math.min(...mem.map((n) => Number(n.x) || 0));
              const gy0 = Math.min(...mem.map((n) => Number(n.y) || 0));
              const gx1 = Math.max(...mem.map((n) => (Number(n.x) || 0) + (Number(n.w) || 240)));
              const gy1 = Math.max(...mem.map((n) => (Number(n.y) || 0) + (Number(n.h) || 160)));
              obstacles.push({ x: gx0 - 24, y: gy0 - 72, w: gx1 - gx0 + 48, h: gy1 - gy0 + 96 });
            }
          } catch {
            /* ignore */
          }

          for (const spec of p.addNodes || []) {
            if (!spec || typeof spec !== 'object' || Array.isArray(spec))
              throw err(400, 'addNodes 每项必须是对象');
            const rel = typeof spec.asset === 'string' ? files.norm(spec.asset) : '';
            const [dw, dh] = rel ? sizeOf(types, rel) : FALLBACK.size;
            const w = spec.w || dw;
            const h = spec.h || dh;
            const spot = findFreeNodeSpot(
              {
                x: typeof spec.x === 'number' && Number.isFinite(spec.x) ? spec.x : undefined,
                y: typeof spec.y === 'number' && Number.isFinite(spec.y) ? spec.y : undefined,
                w,
                h,
              },
              obstacles,
            );
            const n = makeNode(files, types, { ...spec, x: spot.x, y: spot.y });
            c.nodes.push(n);
            created.push(n.id);
            obstacles.push({ x: n.x, y: n.y, w: n.w || w, h: n.h || h });
          }
          for (const spec of p.addFolderNodes || []) {
            if (!spec || typeof spec !== 'object' || Array.isArray(spec))
              throw err(400, 'addFolderNodes 每项必须是对象');
            const rel = files.norm(spec.asset);
            if (!rel || !files.exists(rel)) throw err(404, `文件夹不存在：${spec.asset}`);
            if (!files.statOf(rel).dir) throw err(400, `不是文件夹：${spec.asset}`);
            const specs = files
              .list(rel)
              .filter((e) => !e.dir && !SKIP.test(e.name))
              .map((e) => ({ asset: e.path }));
            let ox = Number.isFinite(Number(spec.x)) ? Math.round(Number(spec.x)) : 0;
            let oy = Number.isFinite(Number(spec.y)) ? Math.round(Number(spec.y)) : 0;
            if (specs.length) {
              const g0 = grid(types, specs, 0, 0);
              const sizes = specs.map((s) => sizeOf(types, s.asset));
              const gridW = Math.max(240, ...g0.map((pt, i) => pt.x + sizes[i][0]));
              const gridH = Math.max(160, ...g0.map((pt, i) => pt.y + sizes[i][1]));
              const folderAssets = new Set(specs.map((s) => s.asset));
              const nonFolderObstacles = obstacles.filter((o) => {
                const matching = c.nodes.find(
                  (n) =>
                    folderAssets.has(n.asset) &&
                    Math.round(n.x) === Math.round(o.x) &&
                    Math.round(n.y) === Math.round(o.y),
                );
                return !matching;
              });
              const spot = findFreeNodeSpot(
                {
                  x: Number.isFinite(Number(spec.x)) ? Math.round(Number(spec.x)) : undefined,
                  y: Number.isFinite(Number(spec.y)) ? Math.round(Number(spec.y)) : undefined,
                  w: gridW,
                  h: gridH,
                },
                nonFolderObstacles,
              );
              ox = spot.x;
              oy = spot.y;
            }
            const g = grid(types, specs, ox, oy);
            specs.forEach((s, i) => {
              const had = c.nodes.find((n) => n.asset === s.asset);
              if (had) {
                had.x = g[i].x;
                had.y = g[i].y;
                obstacles.push({ x: had.x, y: had.y, w: had.w || 240, h: had.h || 160 });
                return;
              }
              const n = makeNode(files, types, { asset: s.asset, ...g[i] });
              c.nodes.push(n);
              created.push(n.id);
              obstacles.push({ x: n.x, y: n.y, w: n.w || 240, h: n.h || 160 });
            });
          }
        }

        // 批注：只有人能建，可以指向多处（annotations.mjs）
        applyCommentPatch(c, p, { actor, exists: (id) => !!target(id), created });

        for (const u of p.update || []) {
          if (!u || typeof u !== 'object' || Array.isArray(u))
            throw err(400, 'update 每项必须是对象');
          const n = node(u.id);
          if (n) {
            for (const k of ['x', 'y', 'w', 'h'] as const) {
              const value = u[k];
              if (typeof value === 'number' && Number.isFinite(value)) n[k] = Math.round(value);
            }
            for (const k of ['label', 'text'] as const)
              if (typeof u[k] === 'string') {
                const strVal = u[k] as string;
                if (strVal) n[k] = strVal;
                else delete n[k];
              }
            if (typeof u.prompt === 'string' || u.prompt === null) {
              const v = promptOf(u.prompt);
              if (v) n.prompt = v;
              else delete n.prompt;
            }
            if ('viewport' in u) {
              const v = Math.round(Number(u.viewport));
              if (v >= 320) n.viewport = Math.min(3840, v);
              else delete n.viewport;
            }
            if (u.role === 'reference' || u.role === 'product') {
              n.role = u.role;
              if (u.role === 'reference') delete n.productKind;
            }
            if (typeof u.productKind === 'string') {
              if (['voice', 'sfx', 'picture', 'effect', 'subtitle'].includes(u.productKind)) {
                n.productKind = u.productKind;
                n.role = 'product';
              }
            }
            continue;
          }
          const cm = c.comments.find((x) => x.id === u.id);
          if (!cm) continue;
          if (typeof u.text === 'string') {
            const v = u.text.trim().slice(0, 4000);
            if (v) cm.text = v;
          }
          if (typeof u.resolved === 'boolean') {
            // 记下谁、何时标的已解决（界面显示「agent 已解决」；人只能退回）；退回 = 清掉这三项
            if (u.resolved) {
              if (!cm.resolved) {
                cm.resolved = true;
                cm.resolvedBy = actor === 'human' ? 'human' : 'agent';
                cm.resolvedAt = new Date().toISOString();
              }
            } else {
              delete cm.resolved;
              delete cm.resolvedBy;
              delete cm.resolvedAt;
            }
          }
        }

        if (p.remove?.length) {
          const rm = new Set(p.remove);
          const hit = new Set(c.nodes.filter((n) => rm.has(n.id)).map((n) => n.id));
          if (hit.size) {
            const snapshot = collectSnapshot(
              c,
              hit,
              stagedStore.read('refs').data.refs,
              stagedStore.read('groups').data.groups,
            );
            const trash = files.saveCanvasRemoval(snapshot, actor);
            undoFs.push({
              op: 'restore',
              trash,
              assetPaths: [...new Set(snapshot.nodes.map((n) => n.asset).filter(Boolean))].sort(),
            });
          }
          c.nodes = c.nodes.filter((n) => !rm.has(n.id));
          c.comments = pruneComments(
            c.comments.filter((x) => !rm.has(x.id)),
            rm,
          );
          c.edges = c.edges.filter((e) => !rm.has(e.from) && !rm.has(e.to));
          for (const id of rm) removedIds.add(id);
        }

        const ids = new Set(c.nodes.map((n) => n.id));
        for (const e of p.link || []) {
          if (!e || typeof e !== 'object' || Array.isArray(e))
            throw err(400, 'link 每项必须是对象');
          if (!ids.has(e.from) || !ids.has(e.to))
            throw err(400, `连线两端必须是画布上的节点：${e.from} → ${e.to}`);
          if (e.from === e.to) throw err(400, '节点不能连到自己');
          const old = c.edges.find((x) => x.from === e.from && x.to === e.to);
          if (actor === 'system' && old && (!old.provenance || old.provenance === 'manual'))
            continue;
          const kind = e.kind ?? old?.kind ?? '';
          if (!(EDGE_KINDS as readonly string[]).includes(kind))
            throw err(
              400,
              `连线要选类型：${EDGE_KINDS.map((k) => `${k}（${EDGE_LABEL[k]}）`).join(' / ')}`,
            );
          if (old) {
            const reason = protectedEdgeReason(old, actor);
            if (reason && (kind !== old.kind || (e.note !== undefined && e.note !== old.note))) {
              throw err(403, reason);
            }
          }
          if (!old) {
            if (c.edges.some((x) => x.from === e.to && x.to === e.from))
              throw err(409, '这两个节点之间已经有一条反方向的连线');
            const loop = pathBetween(c.edges, e.to, e.from);
            if (loop)
              throw err(
                409,
                `连这条会成环：${[...loop, e.to].map((id) => labelOf(c, id)).join(' → ')}`,
                { cycle: loop },
              );
          }
          if (kind === 'supersede' && old?.kind !== 'supersede') {
            const other = c.edges.find(
              (x) => x.kind === 'supersede' && x.from === e.from && x.to !== e.to,
            );
            if (other && !e.replace)
              throw err(
                409,
                `「${labelOf(c, e.from)}」已经被「${labelOf(c, other.to)}」替代；一个版本只能有一个直接后继（要换掉旧的那条就带 replace: true）`,
                { conflict: other },
              );
            if (other) {
              const reason = protectedEdgeReason(other, actor);
              if (reason) throw err(403, reason);
              c.edges = c.edges.filter((x) => x !== other);
            }
          }
          const trustedActor = actor === 'system' || actor === 'human';
          const provenance =
            trustedActor && isEdgeProvenance(e.provenance) ? e.provenance : undefined;
          const exportId =
            trustedActor && typeof e.exportId === 'string' && e.exportId ? e.exportId : undefined;
          if (!old)
            c.edges.push({
              id: uid('e'),
              from: e.from,
              to: e.to,
              kind,
              ...(e.note ? { note: e.note } : {}),
              ...(provenance ? { provenance } : {}),
              ...(exportId ? { exportId } : {}),
            });
          else {
            old.kind = kind;
            if (typeof e.note === 'string') {
              if (e.note) old.note = e.note;
              else delete old.note;
            }
            if (provenance) old.provenance = provenance;
            if (exportId) old.exportId = exportId;
          }
        }
        for (const e of p.unlink || []) {
          if (!e || typeof e !== 'object' || Array.isArray(e))
            throw err(400, 'unlink 每项必须是对象');
          for (const m of c.edges) {
            if (m.from === e.from && m.to === e.to) {
              const reason = protectedEdgeReason(m, actor);
              if (reason) throw err(403, reason);
            }
          }
          c.edges = c.edges.filter((x) => !(x.from === e.from && x.to === e.to));
        }
      },
      { actor, op: 'canvas.patch' },
    );

    // 3) 引用方（refs / groups）：节点在 canvas 里以后再写；删掉的节点把引用一起清掉
    if (removedIds.size) {
      const rm = removedIds;
      stagedStore.update(
        'refs',
        (r) => {
          r.refs = r.refs.filter((x) => !rm.has(x.node));
        },
        { actor, journal: false },
      );
      // 删掉的节点从组里剪掉（组本身留着）
      stagedStore.update(
        'groups',
        (g) => {
          for (const gr of g.groups)
            gr.members = (Array.isArray(gr.members) ? gr.members : []).filter((m) => !rm.has(m));
        },
        { actor, journal: false },
      );
    }
    syncReferences(stagedSpace, p, types, actor);

    for (const op of stagedOps) {
      if (op.kind === 'write') {
        switch (op.name) {
          case 'canvas':
            store.write('canvas', op.data as StoreDataMap['canvas'], op.opts);
            break;
          case 'refs':
            store.write('refs', op.data as StoreDataMap['refs'], op.opts);
            break;
          case 'groups':
            store.write('groups', op.data as StoreDataMap['groups'], op.opts);
            break;
          case 'plan':
            store.write('plan', op.data as StoreDataMap['plan'], op.opts);
            break;
          case 'products':
            store.write('products', op.data as StoreDataMap['products'], op.opts);
            break;
          case 'settings':
            store.write('settings', op.data as StoreDataMap['settings'], op.opts);
            break;
          case 'gen':
            store.write('gen', op.data as StoreDataMap['gen'], op.opts);
            break;
        }
      } else store.journal(op.entry);
    }
    return { created, undoFs, fileOps };
  });
}

function labelOf(c: CanvasData, id: string) {
  const n = c.nodes.find((x) => x.id === id);
  return n
    ? n.label || (typeof n.asset === 'string' && n.asset ? path.posix.basename(n.asset) : '') || id
    : id;
}

function sizeOf(types: unknown, asset: string) {
  const t = resolveType(types, asset);
  return t.size || FALLBACK.size;
}

export function assertCanvasAsset(files: Pick<ProjectFs, 'exists' | 'abs'>, rel: string) {
  if (!files.exists(rel) || !fs.lstatSync(files.abs(rel), { throwIfNoEntry: false })?.isFile())
    throw err(409, `绑定的作品文件已删除或不再是普通文件：${rel}`, { code: 'ASSET_DELETED' });
}

function makeNode(
  files: Pick<ProjectFs, 'norm' | 'exists' | 'statOf'>,
  types: unknown,
  spec: CanvasNodeInput,
): CanvasNode {
  if (!spec || typeof spec !== 'object' || Array.isArray(spec))
    throw err(400, 'addNodes 每项必须是对象');
  const { asset, label, x = 0, y = 0, w, h, role, productKind, prompt } = spec;
  if (typeof asset !== 'string') throw err(400, 'asset 必须是字符串');
  const rel = files.norm(asset);
  if (!rel || !files.exists(rel)) throw err(404, `资产不存在：${asset}`);
  if (files.statOf(rel).dir) throw err(400, `节点要绑定文件，不是文件夹：${asset}`);
  const [dw, dh] = sizeOf(types, rel);
  return {
    id: uid('n'),
    asset: rel,
    ...(label ? { label } : {}),
    role: role === 'product' ? 'product' : 'reference',
    ...(role === 'product' && productKind ? { productKind } : {}),
    x: Math.round(x),
    y: Math.round(y),
    w: w || dw,
    h: h || dh,
    ...(promptOf(prompt) ? { prompt: promptOf(prompt) } : {}),
  };
}

/** 一群节点在落点附近的网格坐标：列数按数量开方，每行高度取该行最高的节点。 */
function grid(types: unknown, specs: Array<{ asset: string }>, ox: number, oy: number) {
  const cols = Math.max(1, Math.min(4, Math.ceil(Math.sqrt(specs.length))));
  const sizes = specs.map((s) => sizeOf(types, s.asset));
  const cw = Math.max(240, ...sizes.map((s) => s[0]));
  const rows: number[] = [];
  sizes.forEach((s, i) => {
    const r = Math.floor(i / cols);
    rows[r] = Math.max(rows[r] || 0, s[1]);
  });
  return specs.map((_, i) => {
    const r = Math.floor(i / cols),
      col = i % cols;
    return {
      x: ox + PAD + col * (cw + GAP),
      y: oy + HEAD + rows.slice(0, r).reduce((a, b) => a + b + GAP, 0),
    };
  });
}

/**
 * 参考三态：references 补丁落到 refs.json。
 * - 候选由规则（被「引用」连过去的上游）和 agent 提名产生；确认 / 排除人和 agent 都能做（2026-11-06 起）——
 *   agent 确认要过前置条件：文件在、分类已定、有依据连线、有用途（显式或按「引用」推导），缺一样 409
 * - 确认后参考片段由系统按「引用」/「派生」连线推导（applyPatch 最后的 deriveRefClips）：对齐到手边每条成品片段
 * - category 由 agent 给或按文件类型推；agent 给 other 标 categoryUncertain（待人工确认）
 * - purpose 没写就由 logical() 按「引用」关系推导，这里只存显式的
 * - evidence = 这个节点出发的连线 id（关系网就是证据链）
 * - 时间线只放已确认的参考：降级 / 排除时片段收进 parked，重新确认后还能摆回去
 */
function syncReferences(
  space: { dir: string; store: { read: ProjectStore['read']; write: ProjectStore['write'] } },
  p: CanvasPatch,
  types: unknown,
  actor: string,
) {
  const { store } = space;
  const canvas = store.read('canvas').data;
  const byNode = new Map<string, CanvasNode>(canvas.nodes.map((n) => [n.id, n]));
  const R = store.read('refs');
  let refs = R.data.refs.map((r) => ({ ...r }));
  const before = JSON.stringify(refs);
  let changed = false;
  const refOf = (node: string) => refs.find((r) => r.node === node);
  const edgeById = new Map<string, CanvasEdge>(canvas.edges.map((e) => [e.id, e]));
  const refEdgesOf = (node: string) =>
    canvas.edges.filter((e) => e.kind === 'reference' && e.from === node && e.id);
  const catIds = new Set(REF_CATEGORIES);

  const agentConfirms = new Set<string>(); // agent 这次要确认的：步骤 4 补完证据后统一查前置条件

  // 1) 显式补丁
  for (const spec of p.references || []) {
    if (!spec || !spec.node) continue;
    // remove 先处理：节点可能已经在同一次补丁里从画布删掉了（重做 / 清理），撤销登记不该再要求它还在
    if (spec.remove) {
      const gone = refOf(spec.node);
      if (gone) {
        // 有「引用」连线撑着的参考不能真删：规则会在同一补丁里重新提名，所以记为已排除。
        const held = canvas.edges.some((e) => e.kind === 'reference' && e.from === spec.node);
        if (held) {
          gone.status = 'excluded';
        } else refs = refs.filter((x) => x !== gone);
        changed = true;
      }
      continue;
    }
    const n = byNode.get(spec.node);
    if (!n) throw err(404, `参考要指向画布上的节点：${spec.node}`);
    let r = refOf(spec.node);
    if (n.role === 'product') throw err(400, `成品节点不能登记为参考：${n.label || n.asset}`);
    const status = spec.status ?? r?.status ?? (actor === 'agent' ? 'candidate' : 'confirmed');
    if (!REF_STATUS.includes(status)) throw err(400, `参考状态只能是 ${REF_STATUS.join(' / ')}`);
    if (actor === 'agent' && status === 'confirmed' && r?.status !== 'confirmed')
      agentConfirms.add(spec.node);
    if (!r) {
      const auto = categoryOf(types, n.asset);
      r = { node: spec.node, status, category: catIds.has(auto) ? auto : 'other' };
      if (actor === 'agent' && r.category === 'other') r.categoryUncertain = true;
      refs.push(r);
      changed = true;
    }
    if (r.status !== status) {
      r.status = status;
      changed = true;
    }
    if (spec.category !== undefined) {
      if (!catIds.has(spec.category)) throw err(400, `参考分类不存在：${spec.category}`);
      if (r.category !== spec.category) {
        r.category = spec.category;
        changed = true;
      }
      // agent 只能在分类为「其它」时标待确认；人改分类默认视为已确认，
      // 但撤销可以显式把 agent 留下的待确认标记带回来（categoryUncertain: true）。
      const unsure =
        actor === 'agent'
          ? spec.category === 'other'
          : spec.categoryUncertain !== undefined &&
            !!spec.categoryUncertain &&
            spec.category === 'other';
      if (unsure !== !!r.categoryUncertain) {
        if (unsure) r.categoryUncertain = true;
        else delete r.categoryUncertain;
        changed = true;
      }
    }
    if (spec.purpose !== undefined) {
      const v = String(spec.purpose || '')
        .trim()
        .slice(0, 160);
      if (v !== (r.purpose || '')) {
        if (v) r.purpose = v;
        else delete r.purpose;
        changed = true;
      }
    }
    if (
      actor === 'system' &&
      (spec.provenance === 'ref-apply' || spec.provenance === 'manual') &&
      r.provenance !== spec.provenance
    ) {
      r.provenance = spec.provenance;
      changed = true;
    }
    if (spec.evidence !== undefined) {
      if (!Array.isArray(spec.evidence)) throw err(400, 'evidence 要是连线 id 数组');
      const bad = spec.evidence.filter((id) => edgeById.get(id)?.from !== spec.node);
      if (bad.length) throw err(400, `证据链要指向这个节点出发的连线：${bad.join('、')}`);
      const ev = [...new Set(spec.evidence)];
      if (JSON.stringify(ev) !== JSON.stringify(r.evidence || [])) {
        if (ev.length) r.evidence = ev;
        else delete r.evidence;
        changed = true;
      }
    }
  }

  // 2) 角色变成成品 / 节点不在了：登记一起清掉
  for (const r of [...refs]) {
    const n = byNode.get(r.node);
    if (!n || n.role === 'product') {
      refs = refs.filter((x) => x !== r);
      changed = true;
    }
  }

  // 3) 规则：被「引用」连过去的上游节点，没有登记就提名为候选
  for (const e of canvas.edges) {
    if (e.kind !== 'reference') continue;
    const n = byNode.get(e.from);
    if (!n || n.role === 'product' || refOf(e.from)) continue;
    refs.push({
      node: e.from,
      status: 'candidate',
      category: categoryOf(types, n.asset),
      ...(e.id ? { evidence: [e.id] } : {}),
    });
    changed = true;
  }

  // 4) 证据链：这个节点出发的引用关系都算依据（显式给的其它连线也保留）
  for (const r of refs) {
    const want = new Set([
      ...(Array.isArray(r.evidence) ? r.evidence : []),
      ...refEdgesOf(r.node).map((e) => e.id),
    ]);
    const ev = canvas.edges.filter((e) => e.id && want.has(e.id)).map((e) => e.id);
    if (JSON.stringify(ev) !== JSON.stringify(r.evidence || [])) {
      if (ev.length) r.evidence = ev;
      else delete r.evidence;
      changed = true;
    }
  }

  // 4.5) agent 确认参考的前置条件（人确认不卡：人的判断本身就是依据）
  for (const node of agentConfirms) {
    const r = refOf(node);
    const n = byNode.get(node);
    if (!r || !n) continue;
    const name = n.label || n.asset;
    const miss: string[] = [];
    if (
      n.broken ||
      typeof n.asset !== 'string' ||
      !n.asset ||
      !fs.existsSync(path.resolve(space.dir || '', n.asset))
    )
      miss.push('绑定的文件不在了');
    if (r.categoryUncertain)
      miss.push('分类没定（给 category：picture / sound / text，确实是其它就写 other 并说明）');
    const ev = (r.evidence || []).filter((id) => edgeById.has(id));
    const anyEdge = canvas.edges.some((e) => e.id && e.from === node);
    if (!ev.length && !anyEdge) miss.push('没有依据连线（先连「引用」或「派生」到用它的节点）');
    const derivedPurpose = refEdgesOf(node).length > 0;
    if (!r.purpose && !derivedPurpose) miss.push('没写用途（purpose）');
    if (miss.length) throw err(409, `确认参考「${name}」的前置条件不满足：${miss.join('；')}`);
  }

  if (changed || JSON.stringify(refs) !== before) {
    store.write('refs', { ...R.data, refs }, { baseRev: R.rev, actor, op: 'refs.patch' });
  }
}
