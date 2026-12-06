import { readJsonBody } from '../adapter/http-body.ts';
import {
  assertWorkspaceLocation,
  lookupWorkspaceStateDir,
  resolveWorkspaceCandidate,
  refreshWorkspaceAnchors,
  rebindWorkspace,
  normalizeWorkspaceDir,
  readWorkspaceIndex,
  lookupWorkspaceEntry,
  sameWorkspaceBinding,
  type WorkspaceIndexEntry,
} from './storage/workspace-storage.ts';
import { resolveDataDir } from './storage/data-dir.ts';
import { err, openStore } from './storage/store.ts';
// 工作台核心：以「会话工作区」为单位。工作区 = 一个项目文件夹（会话的 cwd）。
// - 数据：拆分落盘（机器级工作区状态目录，见 project/store.ts）；画布补丁协议见 project/canvas.ts
// - 编辑器：时间线上只有画布登记过的成片参考，不猜工作区里还有什么
// - 路由由 plugin.ts 挂到 ctx.webServer；项目服务路由（/vw-api/v3/*、/vw-api/fs/*）一起挂
import fs from 'node:fs';
import path from 'node:path';
import { listDir } from './storage/files.ts';
import { openVerifiedFile } from './storage/fsops.ts';
import { setMediaRange } from '../media/media-server.ts';
import {
  readDeletionCursor,
  readDeletionCursorSince,
  DELETION_CURSOR_FILE,
} from './storage/deletion-cursor.ts';
import { createProjectService, collectFsOpPaths, deletionSince } from './api.ts';
import { logical, enrich, applyPatch, validateCanvasPatch } from './model/canvas.ts';
import { checkProductReplacementImpact, listProducts } from './model/products.ts';
import {
  syncExportProductToCanvas,
  syncPendingRefsToRootComposition,
  syncReferenceLinkToCanvas,
  type ExportCurrentHashes,
} from './model/lineage-sync.ts';
import { normalizePlan } from '../shared/plan-normalize.ts';
import { createPacks } from '../packages/packs.ts';
import { createPackPolicy } from '../packages/pack-policy.ts';
import type { NodePack } from '../packages/nodepacks.ts';
import { errorMessage, errorRecord, errorStatus } from '../adapter/errors.ts';
import type { HostHttpRequest, HostHttpResponse } from '../adapter/types.ts';

import type {
  CanvasComment,
  CanvasData,
  CanvasEdge,
  CanvasNode,
  CanvasPatch,
  ExportRecord,
  ProductRecord,
  ScriptPathOf,
  StoreFileName,
} from './storage/types.ts';

const CANVAS_FILE = 'canvas.json';
import { saveText, nodeView } from './storage/documents.ts';
import { loadTypes, typesForClient, nodeTypeFile, filterTypes } from '../packages/nodepacks.ts';
import { extractEditedCanvasNodeIds } from '../shared/stale-ripple.ts';
import { resolveType } from '../shared/nodetypes.ts';
import type { NodeTypeDef } from '../shared/nodetypes.ts';
import { lineageOf } from '../shared/lineage.ts';

const MIME: Record<string, string> = {
  '.mp4': 'video/mp4',
  '.webm': 'video/webm',
  '.wav': 'audio/wav',
  '.mp3': 'audio/mpeg',
  '.flac': 'audio/flac',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.gif': 'image/gif',
  '.svg': 'image/svg+xml',
  '.avif': 'image/avif',
  '.mov': 'video/quicktime',
  '.m4a': 'audio/mp4',
  '.ogg': 'audio/ogg',
  '.ttf': 'font/ttf',
  '.otf': 'font/otf',
  '.woff': 'font/woff',
  '.woff2': 'font/woff2',
};
// 整个工作区递归监听：节点可以绑定任意位置的资产
const IGNORE = /(^|\/)(node_modules|\.git|__pycache__)(\/|$)|\.log$|\.retry$|\.tmp$/;

const MAX_SSE_BYTES = 8 * 1024 * 1024;

export function createSseClient(res: HostHttpResponse, onClose: () => void) {
  const stream = res as HostHttpResponse &
    Partial<NodeJS.WritableStream> & {
      destroyed?: boolean;
      writableEnded?: boolean;
      writableLength?: number;
      destroy?: () => void;
    };
  let closed = false;
  let blocked = false;
  let latest: string | undefined;
  function cleanup() {
    if (closed) return;
    closed = true;
    latest = undefined;
    stream.off?.('drain', drain);
    stream.off?.('close', cleanup);
    onClose();
  }
  function end() {
    cleanup();
    if (stream.destroy) stream.destroy();
    else res.end();
  }
  function write(frame: string, snapshot = false) {
    if (closed || stream.destroyed || stream.writableEnded) return cleanup();
    if ((stream.writableLength ?? 0) + Buffer.byteLength(frame) > MAX_SSE_BYTES) return end();
    if (blocked) {
      if (snapshot) latest = frame;
      else end();
      return;
    }
    try {
      blocked = stream.write?.(frame) === false;
    } catch {
      end();
    }
  }
  function drain() {
    blocked = false;
    const frame = latest;
    latest = undefined;
    if (frame) write(frame, true);
  }
  stream.on?.('close', cleanup);
  stream.on?.('drain', drain);
  return {
    write,
    end,
    cleanup,
    get closed() {
      return closed;
    },
  };
}
type SseClient = ReturnType<typeof createSseClient>;

type CoreOptions = {
  log?: (message: string) => void;
  dataDir?: string;
  trashHook?: (abs: string) => void;
  onRebind?: (
    oldDir: string,
    dir: string,
    oldAliases: readonly string[],
    destinations: readonly string[],
  ) => void;
  extraPacks?: () => string[];
  nodesDir?: string;
  onFiles?: ((dir: string, files: string[]) => void) | null;
  onPush?: (event: string, data: unknown) => void;
};

// The caller opens and stats the descriptor under the expected workspace binding.
function pipeFile(fd: number, res: HostHttpResponse, opts?: { start?: number; end?: number }) {
  const writable = res as HostHttpResponse &
    Partial<NodeJS.WritableStream> & {
      destroyed?: boolean;
      writableEnded?: boolean;
    };
  if (writable.destroyed || writable.writableEnded) {
    fs.closeSync(fd);
    return;
  }
  if (typeof writable.write === 'function') {
    const stream = fs.createReadStream('', { ...opts, fd, autoClose: true });
    writable.once?.('close', () => stream.destroy());
    stream.on('error', () => res.end());
    stream.pipe(writable as NodeJS.WritableStream);
    return;
  }
  try {
    const buf = fs.readFileSync(fd);
    res.end(
      opts?.start !== undefined && opts.end !== undefined
        ? buf.subarray(opts.start, opts.end + 1)
        : buf,
    );
  } finally {
    fs.closeSync(fd);
  }
}

export function createCore({
  log = (_message: string) => {},
  extraPacks = () => [],
  nodesDir = undefined,
  dataDir = resolveDataDir(),
  trashHook,
  onRebind,
  onFiles = null,
  onPush = () => {},
}: CoreOptions = {}) {
  const clients = new Set<SseClient>();
  const watchers = new Map<string, fs.FSWatcher[]>();
  let disposed = false;
  let lastDir: string | null = null; // 最近一次被面板打开的工作区：工具缺省用它
  let lastCmd: Record<string, unknown> | null = null;
  // 项目级节点包开关（阶段 7 A）+ 机器级策略（Wave 2）：policy/packs.json 与 environment.json
  const packPolicy = createPackPolicy({ dataDir, log });
  const packs = createPacks({ log, dataDir, packsOf: () => typesOf().packs, policy: packPolicy });
  // push 在下面定义；项目服务调用时它已经初始化
  // 组锁守卫（M5）：插件挂上来；人改画布 / 文件前先问一下，锁住就 423
  const guards: {
    patch: ((dir: string, patch: CanvasPatch) => void) | null;
    assets: ((dir: string, rels: string[]) => void) | null;
    fsOp: ((dir: string, item: unknown) => void) | null;
    data: ((dir: string, name: StoreFileName, nextData: unknown, curData: unknown) => void) | null;
    hydrateCommentSession:
      | ((dir: string, commentId: string) => Partial<CanvasComment> | null)
      | null;
    workersOf: ((dir: string) => unknown[]) | null;
    leasesOf: ((dir: string) => unknown[]) | null;
    onCommentResolved: ((dir: string, commentId: string, resolved: boolean) => void) | null;
    onCommentsRemoved: ((dir: string, commentIds: string[]) => void) | null;
    sourceHashes:
      | ((dir: string, compositionPath: string) => ExportCurrentHashes | null | undefined)
      | null;
    onCanvasMutated:
      | ((
          dir: string,
          info: {
            editedNodeIds: string[];
            removedNodeIds: string[];
            addedFiles?: string[];
            beforeCanvas: CanvasData;
            afterCanvas: CanvasData;
            reason?: string;
          },
        ) => void)
      | null;
    onNodesRemoved: ((dir: string, before: CanvasData, ids: string[]) => void) | null;
    onFilesMutated: ((dir: string, files: string[], reason: string) => void) | null;
    markFilesHandled: ((dir: string, files: readonly string[]) => void) | null;
  } = {
    patch: null,
    assets: null,
    fsOp: null,
    data: null,
    hydrateCommentSession: null,
    workersOf: null,
    leasesOf: null,
    onCommentResolved: null,
    onCommentsRemoved: null,
    sourceHashes: null,
    onCanvasMutated: null,
    onNodesRemoved: null,
    onFilesMutated: null,
    markFilesHandled: null,
  };
  const setGuards = (g: Partial<typeof guards>) => Object.assign(guards, g);
  const bindings = new Map<string, WorkspaceIndexEntry>();
  const deletionObservers = new Map<string, () => void>();
  function watchDeletions(id: string) {
    if (disposed || deletionObservers.has(id)) return;
    const state = path.join(dataDir, 'workspaces', id);
    const file = path.join(state, DELETION_CURSOR_FILE);
    seenDeletion.set(id, readDeletionCursor(state).deletionEpoch);
    const changed = () => {
      if (!indexChanged() || disposed) return;
      const entry = bindings.get(id);
      if (!entry) return;
      try {
        const { deletionEpoch, deletedPaths, historyIncomplete } = readDeletionCursorSince(
          state,
          seenDeletion.get(id) ?? 0,
        );
        push('changed', {
          dir: entry.dir,
          workspaceId: id,
          generation: entry.generation ?? 0,
          deletionEpoch,
          deletedPaths,
          ...(historyIncomplete ? { historyIncomplete } : {}),
          files: [CANVAS_FILE, 'groups.json', 'refs.json', ...deletedPaths],
          reason: 'file-delete',
        });
      } catch (error) {
        log('无法读取删除回执：' + errorMessage(error));
      }
    };
    fs.watchFile(file, { interval: 150, persistent: false }, changed);
    deletionObservers.set(id, () => fs.unwatchFile(file, changed));
    // Registration and subsequent store repair may race with another host's atomic replacement.
    changed();
  }
  const indexPath = path.join(dataDir, 'workspaces', 'index.json');
  let observing = false;
  let synchronizing = false;
  function indexChanged() {
    try {
      syncBindings();
      return true;
    } catch (error) {
      log(`工作区绑定刷新失败：${errorMessage(error)}`);
      return false;
    }
  }
  function remember(entry: WorkspaceIndexEntry, handingOff = false) {
    const previous = bindings.get(entry.workspaceId);
    if (!handingOff && previous && !sameWorkspaceBinding(previous, entry)) {
      applyBindingChange(previous.dir, entry, previous.normalizedDir);
      return;
    }
    bindings.set(entry.workspaceId, entry);
    watchDeletions(entry.workspaceId);
    if (!observing && !disposed) {
      // Atomic replacement changes the inode. Watch the pathname, including when its parent moves.
      fs.watchFile(indexPath, { interval: 250, persistent: false }, indexChanged);
      observing = true;
    }
  }
  function syncBindings() {
    if (!bindings.size || synchronizing || disposed) return;
    synchronizing = true;
    try {
      const current = readWorkspaceIndex(dataDir).workspaces;
      for (const entry of current) {
        const prior = bindings.get(entry.workspaceId);
        if (prior && !sameWorkspaceBinding(prior, entry)) {
          applyBindingChange(prior.dir, entry, prior.normalizedDir);
        }
      }
    } finally {
      synchronizing = false;
    }
  }
  function observeWorkspace(dir: string) {
    syncBindings();
    const entry = lookupWorkspaceEntry(dir, dataDir);
    if (entry) remember(entry);
    return entry;
  }
  const projectService = createProjectService({
    dataDir,
    onOpen: remember,
    syncBindings,
    trashHook,
    log,
    push: (e, d) => push(e, d),
    typesAt: (dir) => typesAt(dir).types,
    guardFs: (dir, rels) => guards.assets?.(dir, rels),
    guardFsOp: (dir, item) => guards.fsOp?.(dir, item),
    guardData: (dir, name, nextData, curData) => {
      if (guards.data) {
        guards.data(dir, name, nextData, curData);
        return;
      }
      if (name === 'canvas' && guards.patch) {
        const cur = (curData && typeof curData === 'object' ? curData : {}) as {
          nodes?: Array<Partial<CanvasNode>>;
          edges?: Array<Partial<CanvasEdge>>;
        };
        const next = (nextData && typeof nextData === 'object' ? nextData : {}) as {
          nodes?: Array<Partial<CanvasNode>>;
          edges?: Array<Partial<CanvasEdge>>;
        };
        const curNodes = new Map(
          (Array.isArray(cur.nodes) ? cur.nodes : []).map((n) => [n?.id, JSON.stringify(n)]),
        );
        const nextNodes = new Map(
          (Array.isArray(next.nodes) ? next.nodes : []).map((n) => [n?.id, JSON.stringify(n)]),
        );
        const putNodes: Array<Partial<CanvasNode>> = [];
        const removeIds: string[] = [];
        for (const [id, raw] of curNodes)
          if (id && nextNodes.get(id) !== raw) {
            if (nextNodes.has(id)) putNodes.push({ id });
            else removeIds.push(id);
          }
        for (const [id] of nextNodes) if (id && !curNodes.has(id)) putNodes.push({ id });
        const curEdges = new Map(
          (Array.isArray(cur.edges) ? cur.edges : []).map((e) => [
            e?.id || `${e?.from}->${e?.to}`,
            e,
          ]),
        );
        const nextEdges = new Map(
          (Array.isArray(next.edges) ? next.edges : []).map((e) => [
            e?.id || `${e?.from}->${e?.to}`,
            e,
          ]),
        );
        const putEdges: Array<Partial<CanvasEdge>> = [];
        for (const [k, e] of curEdges) {
          const ne = nextEdges.get(k);
          if (!ne || JSON.stringify(ne) !== JSON.stringify(e)) putEdges.push(e);
        }
        for (const [k, e] of nextEdges) {
          if (!curEdges.has(k)) putEdges.push(e);
        }
        if (putNodes.length || removeIds.length || putEdges.length) {
          guards.patch(dir, { remove: removeIds, put: { nodes: putNodes, edges: putEdges } });
        }
      }
    },
    hydrateCommentSession: (dir, commentId) =>
      guards.hydrateCommentSession?.(dir, commentId) ?? null,
    onCommentResolved: (dir, commentId, resolved) =>
      guards.onCommentResolved?.(dir, commentId, resolved),
    onCommentsRemoved: (dir, commentIds) => guards.onCommentsRemoved?.(dir, commentIds),
    onNodesRemoved: (dir, before, ids) => guards.onNodesRemoved?.(dir, before, ids),
    onFilesMutated: (dir, files, reason) => guards.onFilesMutated?.(dir, files, reason),
  });

  const workspace = (dir: unknown) => {
    const raw = String(dir || '');
    const d = path.resolve(raw || lastDir || '');
    if (!raw && !lastDir)
      throw Object.assign(
        new Error('还没有打开任何工作区：请在左侧栏选一个项目文件夹作为会话工作区'),
        { status: 400 },
      );
    if (!fs.existsSync(d) || !fs.statSync(d).isDirectory())
      throw Object.assign(new Error(`工作区不存在：${d}`), { status: 404 });
    assertWorkspaceLocation(d, dataDir);
    return d;
  };

  const seenDeletion = new Map<string, number>();
  const push = (event: string, data: unknown) => {
    if (
      event === 'changed' &&
      data &&
      typeof data === 'object' &&
      'reason' in data &&
      data.reason === 'file-delete' &&
      'workspaceId' in data &&
      typeof data.workspaceId === 'string' &&
      'deletionEpoch' in data &&
      typeof data.deletionEpoch === 'number'
    ) {
      const { workspaceId, deletionEpoch } = data;
      const last = seenDeletion.get(workspaceId) ?? 0;
      if (deletionEpoch <= last) return;
      if (deletionEpoch > last + 1 && bindings.has(workspaceId)) {
        // A local commit can overtake the file watcher for another host's preceding delete.
        const state = path.join(dataDir, 'workspaces', workspaceId);
        const cursor = readDeletionCursorSince(state, last);
        data = {
          ...data,
          deletionEpoch: cursor.deletionEpoch,
          deletedPaths: cursor.deletedPaths,
          files: [CANVAS_FILE, 'groups.json', 'refs.json', ...cursor.deletedPaths],
          ...(cursor.historyIncomplete ? { historyIncomplete: true } : {}),
        };
        seenDeletion.set(workspaceId, cursor.deletionEpoch);
      } else {
        seenDeletion.set(workspaceId, deletionEpoch);
      }
    }
    if (
      event === 'changed' &&
      data &&
      typeof data === 'object' &&
      'dir' in data &&
      typeof data.dir === 'string' &&
      data.dir &&
      !('workspaceId' in data)
    ) {
      try {
        const entry = lookupWorkspaceEntry(data.dir, dataDir);
        if (entry) data = { ...data, workspaceId: entry.workspaceId };
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'workspace_root_overlap')
          log(`无法读取变更事件的工作区标识：${errorMessage(error)}`);
      }
    }
    if (
      event === 'changed' &&
      data &&
      typeof data === 'object' &&
      'files' in data &&
      Array.isArray(data.files)
    ) {
      const keys = data.files
        .filter((key): key is string => typeof key === 'string')
        .map((key) => key.replace(/\\/g, '/'))
        .filter(
          (key) =>
            !path.posix.isAbsolute(key) &&
            !path.win32.isAbsolute(key) &&
            !key.split('/').some((p) => p === '..' || p.toLowerCase() === '.vw'),
        );
      data = { ...data, files: [...new Set(keys)] };
    }
    onPush(event, data);
    const msg = `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
    for (const c of clients) c.write(msg);
  };

  const dirKey = (dir: string) => {
    const resolved = path.resolve(String(dir || ''));
    return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
  };

  const watch = (dir: string) => {
    if (disposed) return;
    const dk = dirKey(dir);
    if (watchers.has(dk)) return;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const changed = new Set<string>();
    const list: fs.FSWatcher[] = [];
    try {
      list.push(
        fs.watch(dir, { recursive: true }, (_ev, file) => {
          const f = String(file || '')
            .split(path.sep)
            .join('/');
          if (!f || IGNORE.test(f) || f.split('/')[0].toLowerCase() === '.vw') return;
          // Windows 下读取目录（如 /vw-api/files）或子文件变更会附带触发目录本体的 'change' 事件，
          // 跳过已有目录的 change 通知避免自激重刷（子文件自身会独立上报，删除目录会抛 ENOENT 仍放行）。
          if (_ev === 'change') {
            try {
              if (fs.lstatSync(path.join(dir, f)).isDirectory()) return;
            } catch {
              /* 目录已不存在，继续上报 */
            }
          }
          changed.add(f);
          if (timer) clearTimeout(timer);
          timer = setTimeout(() => {
            if (!indexChanged() || disposed || watchers.get(dk) !== list) return;
            const files = [...changed];
            // 完整文件列表用于准入缓存失效，避免第 21 个变更恰好是环境 Skill。
            push('changed', { dir, files });
            changed.clear();
            try {
              refreshWorkspaceAnchors(dir, dataDir);
              onFiles?.(dir, files);
            } catch {
              /* 片段源扫描出错不影响界面刷新 */
            }
          }, 400);
        }),
      );
      const state = lookupWorkspaceStateDir(dir, dataDir);
      if (state) {
        list.push(
          fs.watch(state, (_event, file) => {
            if (!indexChanged() || disposed || watchers.get(dk) !== list) return;
            const key = String(file || '');
            if (
              /^(?:canvas|groups|refs|products|gen|settings|plan|workflow|environment|method-notes)\.json$|^continuation\.md$/.test(
                key,
              )
            ) {
              push('changed', { dir, files: [key] });
            }
          }),
        );
      }
    } catch (error: unknown) {
      log(`watch ${dir} 失败：${errorMessage(error)}`);
    }
    watchers.set(dk, list);
  };

  const opened = new Map<string, { dir: string; normalizedDir: string }>();
  const spaceOf = (dirArg: unknown) => {
    const s = projectService.open(workspace(dirArg));
    const dk = dirKey(s.dir);
    if (!opened.has(dk))
      opened.set(dk, { dir: s.dir, normalizedDir: normalizeWorkspaceDir(s.dir) });
    watch(s.dir);
    return s;
  };
  const logicalFor = (s: ReturnType<typeof spaceOf>) =>
    logical(s, {
      resolveSourceHashes: guards.sourceHashes
        ? (compPath) => guards.sourceHashes!(s.dir, compPath)
        : undefined,
    });
  const canvasOf = (dirArg: unknown) => {
    const s = spaceOf(dirArg);
    return { dir: s.dir, canvas: logicalFor(s) };
  };

  // ── 节点类型：从安装目录与已登记目录发现包；工作区里不扫节点包目录 ──
  const typesOf = () => loadTypes(extraPacks(), { nodesDir });
  const scriptOf =
    (loaded: { packs: NodePack[] }): ScriptPathOf =>
    (t) =>
      nodeTypeFile(loaded.packs, t, t.script);
  // 这个工作区能用的类型：关掉的包的类型不参与认领（已有节点退回 未认领文件显示）
  const typesAt = (dir: string) => {
    const loaded = typesOf();
    const disabled = packs.disabled(dir);
    return { ...loaded, types: filterTypes(loaded.types, disabled), disabled };
  };
  const enrichIn = (dir: string, canvas: ReturnType<typeof logical>, loaded = typesOf()) => {
    const disabled = packs.disabled(dir);
    const out = enrich(dir, canvas, filterTypes(loaded.types, disabled), scriptOf(loaded));
    if (!disabled.size) return out;
    // 关掉的包原本认领的节点：卡片角标「包已关闭」用（kind / view 已经退回 未认领文件）
    out.nodes = out.nodes.map((n) => {
      const t = resolveType(loaded.types, n.asset);
      return n.kind === 'unclaimed' && t?.pack && disabled.has(t.pack)
        ? { ...n, packDisabled: t.pack }
        : n;
    });
    return out;
  };

  const applyCanvasPatch = (
    dirArg: unknown,
    patch: CanvasPatch,
    { actor = 'human', guard = true } = {},
  ) => {
    const s = spaceOf(dirArg);
    return s.store.withPublication(() => {
      const before = readDeletionCursor(s.store.root).deletionEpoch;
      const beforeCanvas = logical(s);
      const { loaded, created, undoFs, fileOps } = s.store.withCanvasTransaction(() => {
        validateCanvasPatch(s.fs, patch);
        const filesOps = Array.isArray(patch?.files) ? patch.files : [];
        const fsUndoOps = Array.isArray(patch?.fs) ? patch.fs : [];
        if (guard) {
          guards.patch?.(s.dir, patch);
          // 文件管理器的操作也走这里（files / fs）：碰到锁住成员绑定的文件就拒绝
          const fileOps = [...filesOps, ...fsUndoOps];
          const rels = fileOps.flatMap((f) => collectFsOpPaths(s.store.root, s.fs.norm, f));
          if (rels.length) guards.assets?.(s.dir, rels);
          for (const f of fileOps) guards.fsOp?.(s.dir, f);
        }
        const prevComments = logical(s).comments || [];
        const prevIds = new Set(prevComments.map((c) => c.id).filter(Boolean));
        const prevResolved = new Map(prevComments.map((c) => [c.id, Boolean(c.resolved)]));
        const prepared = patch;
        const loaded = typesOf();
        const { created, undoFs, fileOps } = applyPatch(
          s,
          prepared,
          filterTypes(loaded.types, packs.disabled(s.dir)),
          {
            actor,
            hydrateCommentSession: (commentId) =>
              guards.hydrateCommentSession?.(s.dir, commentId) ?? null,
          },
        );
        const nextComments = logical(s).comments || [];
        const nextIdSet = new Set(nextComments.map((c) => c.id).filter(Boolean));
        const removedCommentIds = [...prevIds].filter((id) => !nextIdSet.has(id));
        if (removedCommentIds.length && guards.onCommentsRemoved) {
          try {
            guards.onCommentsRemoved(s.dir, removedCommentIds);
          } catch {
            /* ignore */
          }
        }
        if (guards.onCommentResolved) {
          const handledResolved = new Set<string>();
          if (Array.isArray(prepared?.update)) {
            for (const u of prepared.update) {
              if (u?.id && nextIdSet.has(u.id) && typeof u.resolved === 'boolean') {
                handledResolved.add(u.id);
                try {
                  guards.onCommentResolved(s.dir, u.id, u.resolved);
                } catch {
                  /* ignore */
                }
              }
            }
          }
          for (const cm of nextComments) {
            if (
              !handledResolved.has(cm.id) &&
              prevResolved.has(cm.id) &&
              prevResolved.get(cm.id) !== Boolean(cm.resolved)
            ) {
              try {
                guards.onCommentResolved(s.dir, cm.id, Boolean(cm.resolved));
              } catch {
                /* ignore */
              }
            }
          }
        }
        return { loaded, created, undoFs, fileOps };
      });
      if (fileOps.length) {
        try {
          refreshWorkspaceAnchors(s.dir, dataDir);
        } catch (error) {
          log('文件操作已提交，工作区锚点刷新失败：' + errorMessage(error));
        }
      }
      const afterCanvas = logical(s);
      if (guards.onCanvasMutated) {
        try {
          const editedNodeIds = extractEditedCanvasNodeIds(patch, beforeCanvas);
          const beforeIds = new Set((beforeCanvas.nodes || []).map((n) => n.id));
          const afterIds = new Set((afterCanvas.nodes || []).map((n) => n.id));
          const removedNodeIds = [...beforeIds].filter((id) => !afterIds.has(id));
          const addedFiles = (afterCanvas.nodes || [])
            .filter((n) => n?.id && !beforeIds.has(n.id) && typeof n.asset === 'string' && n.asset)
            .map((n) => String(n.asset));
          if (editedNodeIds.length || removedNodeIds.length || addedFiles.length) {
            guards.onCanvasMutated(s.dir, {
              editedNodeIds,
              removedNodeIds,
              ...(addedFiles.length ? { addedFiles } : {}),
              beforeCanvas,
              afterCanvas,
              reason: 'canvas-edit',
            });
          }
        } catch (error) {
          log('画布已提交，下游脏标传播失败：' + errorMessage(error));
        }
      }
      const deletion = deletionSince(s, before);
      push('changed', deletion ?? { dir: s.dir, files: [CANVAS_FILE] });
      return {
        ...deletion,
        canvas: enrichIn(s.dir, logicalFor(s), loaded),
        created,
        ...(fileOps.length ? { fileOps } : {}),
        ...(undoFs.length ? { undoFs } : {}),
      };
    });
  };

  const updateCanvas = async (...args: Parameters<typeof applyCanvasPatch>) =>
    applyCanvasPatch(...args);

  const PREVIEW_TMP_IMAGE_EXTS = new Set(['.png', '.jpg', '.jpeg', '.webp', '.gif', '.avif']);
  const resolveFile = (dir: string, p: unknown, opts?: { allowPreviewTmpImage?: boolean }) => {
    if (typeof p !== 'string' || !p.trim())
      throw Object.assign(new Error('缺少 path'), { status: 400 });
    if (opts?.allowPreviewTmpImage && p.startsWith('preview-tmp/')) {
      const state = lookupWorkspaceStateDir(dir, dataDir);
      const parts = p.split('/');
      const denied = () => Object.assign(new Error('预览帧不可访问'), { status: 403 });
      if (
        !state ||
        parts.length !== 3 ||
        !/^[a-zA-Z0-9_-]{1,64}$/.test(parts[1]) ||
        !/^[a-zA-Z0-9_-]+\.[a-zA-Z0-9]+$/.test(parts[2]) ||
        !PREVIEW_TMP_IMAGE_EXTS.has(path.extname(parts[2]).toLowerCase())
      )
        throw denied();
      const abs = path.join(state, ...parts);
      const stat = fs.lstatSync(abs, { bigint: true, throwIfNoEntry: false });
      if (!stat?.isFile() || stat.nlink !== 1n) throw denied();
      let frame = state;
      for (const part of parts.slice(0, 2)) {
        frame = path.join(frame, part);
        if (!fs.lstatSync(frame, { throwIfNoEntry: false })?.isDirectory()) throw denied();
      }
      return { abs, stat };
    }
    const abs = path.isAbsolute(p) ? path.resolve(p) : path.resolve(dir, p);
    const dk = dirKey(dir),
      ak = dirKey(abs);
    const ok = ak === dk || ak.startsWith(dk + path.sep);
    const stat = ok && fs.lstatSync(abs, { bigint: true, throwIfNoEntry: false });
    if (!stat) throw Object.assign(new Error('文件不可访问'), { status: 403 });
    let realDir: string;
    let realAbs: string;
    try {
      realDir = fs.realpathSync(dir);
      realAbs = fs.realpathSync(abs);
    } catch {
      throw Object.assign(new Error('文件不可访问'), { status: 403 });
    }
    const rdk = dirKey(realDir),
      rak = dirKey(realAbs);
    if (rak !== rdk && !rak.startsWith(rdk + path.sep)) {
      throw Object.assign(new Error('文件不可访问'), { status: 403 });
    }
    const segsOf = (base: string, target: string) =>
      path.relative(base, target).split(path.sep).filter(Boolean);
    const rawSegs = segsOf(path.resolve(dir), abs);
    const realSegs = segsOf(realDir, realAbs);
    if (rawSegs.some((s) => s === '..') || realSegs.some((s) => s === '..')) {
      throw Object.assign(new Error('文件不可访问'), { status: 403 });
    }
    const isInVw = rawSegs[0]?.toLowerCase() === '.vw' || realSegs[0]?.toLowerCase() === '.vw';
    if (isInVw) throw Object.assign(new Error('文件不可访问'), { status: 403 });
    return { abs, stat };
  };

  // 绝对路径 → 画布上绑定它的节点（读文件夹时，命中里面的节点）
  const nodesForPaths = async (paths: string[]) => {
    const hits: Array<{ dir: string; file: string; nodes: string[] }> = [];
    for (const { dir } of opened.values()) {
      const dk = dirKey(dir);
      const { canvas } = canvasOf(dir);
      const items = canvas.nodes
        .filter((n) => typeof n?.asset === 'string' && !!n.asset)
        .map((n) => [dirKey(path.resolve(dir, n.asset)), n.id] as const);
      for (const raw of paths) {
        if (!path.isAbsolute(raw)) continue;
        const abs = path.resolve(raw);
        const ak = dirKey(abs);
        if (ak !== dk && !ak.startsWith(dk + path.sep)) continue;
        const ids = items
          .filter(([f]) => f === ak || f.startsWith(ak + path.sep))
          .map(([, id]) => id)
          .slice(0, 30);
        if (ids.length) hits.push({ dir, file: abs, nodes: ids });
      }
    }
    return hits;
  };

  const json = (res: HostHttpResponse, code: number, body: unknown) => {
    res.statusCode = code;
    res.setHeader('content-type', 'application/json; charset=utf-8');
    res.end(JSON.stringify(body));
  };
  const body = async (req: HostHttpRequest): Promise<unknown> => {
    if (!req[Symbol.asyncIterator]) throw Object.assign(new Error('请求体不可读'), { status: 400 });
    return readJsonBody(req, 2_000_000);
  };
  const wrap =
    (
      fn: (
        q: Record<string, string>,
        req: HostHttpRequest,
        res: HostHttpResponse,
      ) => Promise<void> | void,
    ) =>
    async (req: HostHttpRequest, res: HostHttpResponse) => {
      try {
        await fn(Object.fromEntries(new URL(req.url || '/', 'http://x').searchParams), req, res);
      } catch (e: unknown) {
        if (!res.headersSent) {
          const status = errorStatus(e) || 500;
          const rec = errorRecord(e);
          const payload: Record<string, unknown> = { error: errorMessage(e) };
          if (status === 409 && rec) {
            if (rec.code !== undefined) payload.code = rec.code;
            if (rec.failedPaths !== undefined) payload.failedPaths = rec.failedPaths;
            if (rec.failedNodeIds !== undefined) payload.failedNodeIds = rec.failedNodeIds;
            if (rec.failedReceiptIds !== undefined) payload.failedReceiptIds = rec.failedReceiptIds;
          }
          if (status === 423 && rec) {
            if (rec.code !== undefined) payload.code = rec.code;
            if (rec.holder !== undefined) payload.holder = rec.holder;
            if (rec.nodeIds !== undefined) payload.nodeIds = rec.nodeIds;
            if (rec.preemptable !== undefined) payload.preemptable = rec.preemptable;
          }
          json(res, status, payload);
        } else res.end();
      }
    };

  const probe = (dirArg: unknown) => {
    if (!dirArg) return { dir: '', name: '', exists: false, isVideo: false };
    const dir = workspace(dirArg);
    const entry = lookupWorkspaceEntry(dir, dataDir);
    const root = entry && path.join(dataDir, 'workspaces', entry.workspaceId);
    const rebindCandidate = root ? null : resolveWorkspaceCandidate(dir, dataDir);
    return {
      dir,
      name: path.basename(dir),
      exists: !!root,
      isVideo: !!root && fs.existsSync(path.join(root, CANVAS_FILE)),
      ...(entry ? { workspaceId: entry.workspaceId, generation: entry.generation ?? 0 } : {}),
      ...(rebindCandidate ? { rebindCandidate } : {}),
    };
  };

  function applyBindingChange(oldDir: string, next: WorkspaceIndexEntry, oldNormalizedDir: string) {
    const prior = bindings.get(next.workspaceId);
    remember(next, true);
    try {
      const aliases = new Set([oldDir, oldNormalizedDir]);
      const destinations = new Set([next.dir, next.normalizedDir]);
      for (const openedSpace of opened.values()) {
        if (openedSpace.normalizedDir === oldNormalizedDir) aliases.add(openedSpace.dir);
        if (openedSpace.normalizedDir === next.normalizedDir) destinations.add(openedSpace.dir);
      }
      onRebind?.(oldDir, next.dir, [...aliases], [...destinations]);
      for (const released of [...aliases, ...destinations]) {
        const key = dirKey(released);
        for (const watcher of watchers.get(key) || []) watcher.close();
        watchers.delete(key);
        opened.delete(key);
        projectService.release(
          released,
          aliases.has(released) ? oldNormalizedDir : next.normalizedDir,
        );
        packs.invalidate(released);
      }
      if (lastDir && [...aliases].some((alias) => dirKey(lastDir!) === dirKey(alias)))
        lastDir = next.dir;
    } catch (error) {
      if (prior) bindings.set(next.workspaceId, prior);
      throw error;
    }
    const event = {
      dir: next.dir,
      oldDir,
      newDir: next.dir,
      workspaceId: next.workspaceId,
      generation: next.generation ?? 0,
      reason: 'rebind',
    };
    push('rebind', event);
    push('changed', { ...event, files: ['canvas.json', 'plan.json'] });
    push('workflow', event);
  }

  const routes: Record<string, (req: HostHttpRequest, res: HostHttpResponse) => unknown> = {
    '/vw-api/workflow/rebind': wrap(async (_q, req, res) => {
      if (req.method !== 'POST') return json(res, 405, { error: '仅接受 POST' });
      const input = (await body(req)) as Record<string, unknown> | null;
      if (
        !input ||
        typeof input.newDir !== 'string' ||
        !input.newDir.trim() ||
        [input.workspaceId, input.oldWorkspaceId].some(
          (id) => id !== undefined && (typeof id !== 'string' || !/^ws_[0-9a-f]{12}$/.test(id)),
        )
      ) {
        return json(res, 400, { error: '工作区路径或标识无效' });
      }
      const entry = rebindWorkspace(
        {
          newDir: workspace(input.newDir),
          workspaceId: input.workspaceId as string | undefined,
          oldWorkspaceId: input.oldWorkspaceId as string | undefined,
        },
        dataDir,
        applyBindingChange,
      );
      const event = {
        dir: entry.dir,
        oldDir: entry.previousDir ?? entry.dir,
        newDir: entry.dir,
        workspaceId: entry.workspaceId,
        generation: entry.generation ?? 0,
        reason: 'rebind',
      };
      json(res, 200, event);
    }),
    '/vw-api/probe': wrap(async (q, _req, res) => {
      json(res, 200, probe(q.dir));
    }),
    '/vw-api/workspace': wrap(async (q, _req, res) => {
      const dirArg = q.dir || lastDir || '';
      const expected = {
        ...q,
        dir: dirArg,
        expectedWorkspaceId: q.expectedWorkspaceId ?? q.workspaceId,
        expectedGeneration: q.expectedGeneration ?? q.generation,
      };
      projectService.withRequestBinding(
        expected,
        () => {
          const space = spaceOf(dirArg);
          const binding = space.binding;
          const dir = space.dir;
          const canvas = logicalFor(space);
          lastDir = dir;
          const loaded = typesOf();
          const disabled = packs.disabled(dir);
          // 计划面板读这一份；和画布一起加载，agent 用 vw_plan 改完（push changed）就刷新
          const plan = normalizePlan(space.store.read('plan').data.plan, { now: 0 });
          json(res, 200, {
            dir,
            name: path.basename(dir),
            workspaceId: binding.workspaceId,
            generation: binding.generation ?? 0,
            deletionEpoch: readDeletionCursor(space.store.root).deletionEpoch,
            canvas: enrichIn(dir, canvas, loaded),
            nodeTypes: typesForClient(loaded, { disabled }),
            plan,
            workers: guards.workersOf ? guards.workersOf(dir) : [],
            leases: guards.leasesOf ? guards.leasesOf(dir) : [],
          });
        },
        () => projectService.bindingFor(workspace(dirArg)),
      );
    }),
    // 参考 ↔ 成品对应关系：按画布连线算上下游和替代链末端。
    // node 可以是节点 id，也可以是资产路径。
    '/vw-api/products': projectService.workspaceRoute((q, req, res) => {
      if (req.method !== 'GET') throw err(405, '仅接受 GET');
      json(res, 200, listProducts(spaceOf(q.dir), { sourceNodeId: q.sourceNodeId, pack: q.pack }));
    }),
    '/vw-api/products/check-impact': wrap(async (q, req, res) => {
      if (req.method !== 'POST') throw err(405, '仅接受 POST');
      const input = await body(req);
      if (!input || typeof input !== 'object' || Array.isArray(input))
        throw err(400, '需要 JSON 对象');
      const { dir, sourceNodeId, productId } = input as Record<string, unknown>;
      if ([dir, sourceNodeId, productId].some((v) => v !== undefined && typeof v !== 'string'))
        throw err(400, 'dir、sourceNodeId 和 productId 必须是字符串');
      if (dir && q.dir && dir !== q.dir) throw err(400, '请求中的工作区不一致');
      const target = workspace(dir ?? q.dir);
      projectService.withRequestBinding({ ...q, dir: target }, () => {
        json(
          res,
          200,
          checkProductReplacementImpact(spaceOf(target), {
            sourceNodeId: sourceNodeId as string | undefined,
            productId: productId as string | undefined,
          }),
        );
      });
    }),
    '/vw-api/lineage': projectService.workspaceRoute((q, _req, res) => {
      const { dir, canvas } = canvasOf(q.dir);
      const want = String(q.node || '').trim();
      if (!want) throw Object.assign(new Error('缺少 node（节点 id 或资产路径）'), { status: 400 });
      const node =
        canvas.nodes.find((n) => n.id === want) ||
        canvas.nodes.find((n) => typeof n.asset === 'string' && n.asset === want);
      if (!node) throw Object.assign(new Error(`画布上没有这个节点：${want}`), { status: 404 });
      const label =
        node.label ||
        (typeof node.asset === 'string' && node.asset ? path.basename(node.asset) : '') ||
        node.id;
      json(res, 200, { dir, node: node.id, label, lineage: lineageOf({ canvas }, node.id) });
    }),
    '/vw-api/canvas': projectService.workspaceRoute((q, req, res, b) => {
      if (req.method !== 'POST') throw Object.assign(new Error('仅接受 POST'), { status: 405 });
      if (!b || typeof b !== 'object' || Array.isArray(b))
        throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
      json(res, 200, applyCanvasPatch(q.dir, b as CanvasPatch, { actor: 'human' }));
    }, body),
    // 资产选择器：列工作区里的一个文件夹
    '/vw-api/files': projectService.workspaceRoute((q, _req, res) => {
      json(res, 200, listDir(workspace(q.dir), q.path || ''));
    }),
    // 文本：GET 读（md 预览、画布上的 md 节点）；POST 写回（画布上直接改 md，整篇）
    '/vw-api/text': projectService.workspaceRoute((q, req, res, b) => {
      const dir = workspace(q.dir);
      const { abs } = resolveFile(dir, q.path);
      const st = fs.statSync(abs);
      if (st.isDirectory()) throw Object.assign(new Error('path 不能是文件夹'), { status: 400 });
      if (req.method === 'POST') {
        if (!dirKey(abs).startsWith(dirKey(dir) + path.sep))
          throw Object.assign(new Error('只能改工作区里的文件'), { status: 403 });
        if (!b || typeof b !== 'object' || Array.isArray(b))
          throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
        const payload = b as Record<string, unknown>;
        const space = spaceOf(dir);
        space.store.withPublication(() => {
          const { abs: currentPath } = resolveFile(space.dir, q.path);
          const rel = path.relative(space.dir, currentPath).split(path.sep).join('/');
          guards.assets?.(space.dir, [rel]);
          const types = typesAt(space.dir).types;
          const editable = !!resolveType(types, rel).editable;
          const r = saveText({
            abs: currentPath,
            text: payload.text,
            base: payload.base,
            editable,
          });
          try {
            refreshWorkspaceAnchors(dir, dataDir);
          } catch (error) {
            log(errorMessage(error));
          }
          space.store.journal({ actor: 'human', op: 'fs.write', target: rel });
          push('changed', { dir: space.dir, files: [rel] });
          try {
            guards.onFilesMutated?.(space.dir, [rel], 'text-write');
          } catch (error) {
            log(`文本已保存，脏标传播失败：${errorMessage(error)}`);
          }
          json(res, 200, { path: q.path, mtime: r.mtime });
        });
        return;
      }
      if (st.size > 2e6)
        throw Object.assign(new Error('文件太大（超过 2 MB），不适合预览'), { status: 413 });
      json(res, 200, {
        path: q.path,
        text: fs.readFileSync(abs, 'utf8'),
        mtime: Math.round(st.mtimeMs),
      });
    }, body),
    // 脚本节点：节点包里的脚本 + 文件内容拼成 srcdoc（客户端放进沙箱 iframe）
    // POST 带 text = 检查器里的草稿，只做预览，不落盘
    '/vw-api/node-view': projectService.workspaceRoute((q, req, res, b) => {
      const dir = workspace(q.dir);
      const { abs } = resolveFile(dir, q.path);
      const rel = path.relative(dir, abs).split(path.sep).join('/');
      const loaded = typesAt(dir);
      const { canvas } = canvasOf(dir);
      if (!b || typeof b !== 'object' || Array.isArray(b))
        throw Object.assign(new Error('请求体必须是 JSON 对象'), { status: 400 });
      const payload = b as Record<string, unknown>;
      const n = q.node ? canvas.nodes.find((x) => x.id === q.node) : null;
      const t = resolveType(loaded.types, rel); // 类型只由文件决定
      if (t.view !== 'script')
        throw Object.assign(new Error(`节点类型 ${t.id} 不是脚本视图`), { status: 400 });
      if (payload.text != null && !t.editable)
        throw Object.assign(new Error(`节点类型 ${t.id} 不允许改内容`), { status: 403 });
      const node = n ? { id: n.id, label: n.label, w: n.w, h: n.h } : null;
      json(res, 200, {
        path: q.path,
        type: t.id,
        draft: payload.text != null,
        ...nodeView({
          abs,
          rel,
          type: t,
          scriptPath: nodeTypeFile(loaded.packs, t, t.script),
          stylePath: nodeTypeFile(loaded.packs, t, t.style),
          node,
          text: payload.text,
        }),
      });
    }, body),
    // 节点库：当前工作区能用的类型和节点包（含出错的定义；关掉的包的类型不出现）
    '/vw-api/node-types': projectService.workspaceRoute((q, _req, res) => {
      const dir = workspace(q.dir);
      const loaded = typesOf();
      json(res, 200, typesForClient(loaded, { disabled: packs.disabled(dir) }));
    }),
    '/vw-api/media': projectService.workspaceRoute((q, req, res) => {
      const { abs, stat } = resolveFile(workspace(q.dir), q.path, { allowPreviewTmpImage: true });
      const opened = openVerifiedFile(abs, stat);
      const fd = opened.fd;
      let handedOff = false;
      try {
        const size = Number(opened.stat.size);
        const ext = path.extname(abs).toLowerCase();
        res.setHeader('content-type', MIME[ext] || 'application/octet-stream');
        // SVG 是活动文档：顶层导航 / iframe 里会执行脚本。CSP sandbox 把它关进不透明 origin，
        // 即使被同站页面导航到也拿不到宿主 cookie 和 /api；<img> 里的显示不受影响。
        if (ext === '.svg') res.setHeader('content-security-policy', 'sandbox');
        res.setHeader('x-content-type-options', 'nosniff');
        res.setHeader('accept-ranges', 'bytes');
        res.setHeader('cache-control', 'no-cache');
        const range = setMediaRange(res, req.headers?.range, size);
        if (req.method === 'HEAD' || res.statusCode === 416) {
          res.end();
          return;
        }
        handedOff = true;
        pipeFile(fd, res, range);
      } finally {
        if (!handedOff) fs.closeSync(fd);
      }
    }),
    '/vw-api/events': async (req, res) => {
      const stream = res as HostHttpResponse &
        Partial<NodeJS.WritableStream> & {
          destroyed?: boolean;
          writableEnded?: boolean;
        };
      if (stream.destroyed || stream.writableEnded) return;
      res.statusCode = 200;
      res.setHeader('content-type', 'text/event-stream; charset=utf-8');
      res.setHeader('cache-control', 'no-cache');
      res.setHeader('connection', 'keep-alive');
      let heartbeat: ReturnType<typeof setInterval> | undefined;
      const client = createSseClient(res, () => {
        clients.delete(client);
        clearInterval(heartbeat);
      });
      if (!stream.on) (req as Partial<NodeJS.ReadableStream>).on?.('close', client.cleanup);
      clients.add(client);
      heartbeat = setInterval(() => client.write(': ping\n\n'), 25000);
      heartbeat.unref?.();
      client.write(': ok\n\n');
      if (lastCmd && typeof lastCmd.at === 'number' && Date.now() - lastCmd.at < 60000)
        client.write(`event: command\ndata: ${JSON.stringify(lastCmd)}\n\n`);
    },
  };

  const command = (cmd: Record<string, unknown>) => {
    lastCmd = { ...cmd, at: Date.now() };
    push('command', lastCmd);
    return clients.size;
  };
  const dispose = () => {
    disposed = true;
    if (observing) fs.unwatchFile(indexPath, indexChanged);
    for (const stop of deletionObservers.values()) stop();
    deletionObservers.clear();
    bindings.clear();
    seenDeletion.clear();
    projectService.dispose();
    for (const list of watchers.values())
      for (const w of list)
        try {
          w.close();
        } catch {
          /* 忽略 */
        }
    watchers.clear();
    for (const c of clients)
      try {
        c.end();
      } catch {
        /* 忽略 */
      }
  };

  // 注册表变了（有扩展装上或撤下）：通知所有打开的视图重新取类型
  const invalidate = () => {
    push('changed', { files: [], reason: 'registry' });
  };

  Object.assign(routes, projectService.routes);
  const openedDirs = () => [...opened.values()].map((space) => space.dir);
  const projectFile = (dirArg: unknown, rel: unknown) => {
    const dir = workspace(dirArg),
      { abs } = resolveFile(dir, rel);
    return {
      dir,
      abs,
      type: resolveType(typesAt(dir).types, path.relative(dir, abs).split(path.sep).join('/')),
    };
  };
  const onCommentsRemoved = (dir: string, commentIds: string[]) => {
    if (commentIds.length) guards.onCommentsRemoved?.(dir, commentIds);
  };
  const lineagePort = {
    spaceOf: (d?: string) => spaceOf(d),
    canvasOf: (d: string) => canvasOf(d),
    updateCanvas: (d: string, patch: CanvasPatch, opts?: { actor?: string; guard?: boolean }) =>
      updateCanvas(d, patch, opts),
    typesAt: (d: string) => typesAt(d),
  };
  const syncExportProduct = (input: {
    dir: string;
    exportRecord: ExportRecord | ProductRecord;
    compositionPath: string;
    compositionName?: string;
    actor?: string;
  }) => syncExportProductToCanvas(lineagePort, input);
  const syncReferenceLink = (input: {
    dir: string;
    refAsset: string;
    refLabel?: string;
    target?: string;
    purpose?: string;
    addNode?: boolean;
    actor?: string;
  }) => syncReferenceLinkToCanvas(lineagePort, input);
  const syncPendingRefs = (input: { dir: string; rootNodeId: string; actor?: string }) =>
    syncPendingRefsToRootComposition(lineagePort, input);
  return {
    projectFile,
    readGroups(dirArg: string) {
      const dir = dirArg ? path.resolve(dirArg) : (lastDir ?? '');
      const stateDir = dir && lookupWorkspaceStateDir(dir, dataDir);
      const groups = stateDir
        ? openStore(dir, { dataDir, stateDir, log }).read('groups').data.groups
        : [];
      return { dir, groups };
    },
    withRequestBinding: projectService.withRequestBinding,
    bindRequest: projectService.bindRequest,
    withActiveBinding: projectService.withActiveBinding,
    applyCanvasPatch,
    observeWorkspace,
    syncBindings,
    dataDir,
    lookupStateDir: (dir: string) =>
      projectService.withActiveBinding(dir, () => lookupWorkspaceStateDir(dir, dataDir)),
    resolveStateDir(dir: string) {
      syncBindings();
      const entry = projectService.bindingFor(dir);
      remember(entry);
      return path.join(dataDir, 'workspaces', entry.workspaceId);
    },
    refreshWorkspaceAnchors(dir: string) {
      syncBindings();
      refreshWorkspaceAnchors(dir, dataDir);
    },
    invalidate,
    canvasOf,
    spaceOf,
    updateCanvas,
    syncExportProduct,
    syncReferenceLink,
    syncPendingRefs,
    setGuards,
    markHandledFiles: (dir: string, files: readonly string[]) =>
      guards.markFilesHandled?.(dir, files),
    typesOf,
    typesAt,
    packs,
    routes,
    push,
    command,
    nodesForPaths,
    dispose,
    openedDirs,
    onCommentsRemoved,
  };
}
export type ProjectCore = ReturnType<typeof createCore>;
