import { readJsonBody } from '../adapter/http-body.ts';
// v3 地基的路由（M1）：数据文件、journal、文件系统操作、回收站。
// /vw-api/workspace、/vw-api/canvas（src/host/project/core.ts）也走同一套落盘。
//
//   GET  /vw-api/v3/data?dir&name           → { rev, data }               name ∈ canvas | refs | groups | plan | exports | settings
//   POST /vw-api/v3/data?dir&name           { baseRev, data } → { rev }   rev 对不上 409
//   GET  /vw-api/v3/journal?dir&since&actor → { entries }
//   GET  /vw-api/fs/list?dir&path           → { entries }
//   GET  /vw-api/fs/read?dir&path           → { path, text, mtime, hash }
//   GET  /vw-api/fs/trash?dir               → { items }
//   POST /vw-api/fs/op?dir                  { op, ... } → 操作结果（含 undo）
//        op: mkdir {path} | create {path, text?} | write {path, text, base?, onConflict?} | move {from, to}
//          | rename {path, name} | copy {from, to?} | remove {path, purge?} | restore {trash} | purge {trash?} | undo {undo}
// SSE：数据或绑定变了推 'v3'（{ dir, kind: 'data' | 'fs' | 'reconcile', ... }）
import fs from 'node:fs';
import { AsyncLocalStorage } from 'node:async_hooks';
import { assertCanvasAsset } from './model/canvas.ts';
import { readDeletionCursor, readDeletionCursorSince } from './storage/deletion-cursor.ts';
import { initialFileText } from './model/initial-content.ts';
import path from 'node:path';
import { openStore, FILES, err } from './storage/store.ts';
import { resolveDataDir } from './storage/data-dir.ts';
import { readTrashMeta } from './storage/trash-meta.ts';
import {
  lookupWorkspaceEntry,
  resolveWorkspaceEntry,
  refreshWorkspaceAnchors,
  sameWorkspaceBinding,
  withWorkspacePublication,
  type WorkspaceIndexEntry,
} from './storage/workspace-storage.ts';
import { targetIds } from './model/annotations.ts';
import type { ProjectStore } from './storage/store.ts';
import { readVoiceRevision } from './storage/voice-revision.ts';
import { createFs, validateFsOpItem } from './storage/fsops.ts';
import type { FileUndo, ProjectFs } from './storage/fsops.ts';
import { createReconciler } from './model/reconcile.ts';
import type { ProjectReconciler } from './model/reconcile.ts';
import { putComment, sanitizePutComment } from './model/annotations.ts';
import type { CanvasComment, CanvasData, StoreDataMap, StoreFileName } from './storage/types.ts';
import { errorCode, errorMessage, errorRecord, errorStatus } from '../adapter/errors.ts';
import type { HostHttpRequest, HostHttpResponse } from '../adapter/types.ts';

export interface ProjectServiceSpace {
  binding: WorkspaceIndexEntry;
  dir: string;
  verifyBinding(): void;
  store: ProjectStore;
  fs: ProjectFs;
  rec: ProjectReconciler;
}

export function deletionSince(space: ProjectServiceSpace, before: number) {
  const { deletionEpoch, deletedPaths, historyIncomplete } = readDeletionCursorSince(
    space.store.root,
    before,
  );
  if (deletionEpoch <= before) return;
  return {
    dir: space.dir,
    workspaceId: space.binding.workspaceId,
    generation: space.binding.generation ?? 0,
    reason: 'file-delete' as const,
    files: ['canvas.json', 'groups.json', 'refs.json', ...deletedPaths],
    deletedPaths,
    deletionEpoch,
    ...(historyIncomplete ? { historyIncomplete } : {}),
  };
}

interface ProjectServiceOptions {
  dataDir?: string;
  onOpen?: (entry: WorkspaceIndexEntry) => void;
  syncBindings?: () => void;
  trashHook?: (absolute: string) => void;
  log?: (message: string) => void;
  push?: (event: string, data: unknown) => void;
  watch?: boolean;
  typesOf?: () => Map<string, unknown>;
  typesAt?: (dir: string) => Map<string, unknown>;
  guardFs?: (dir: string, paths: string[]) => void;
  guardFsOp?: (dir: string, item: unknown) => void;
  guardData?: (dir: string, name: StoreFileName, nextData: unknown, curData: unknown) => void;
  hydrateCommentSession?: (dir: string, commentId: string) => Partial<CanvasComment> | null;
  onCommentResolved?: (dir: string, commentId: string, resolved: boolean) => void;
  onCommentsRemoved?: (dir: string, commentIds: string[]) => void;
  onNodesRemoved?: (dir: string, beforeCanvas: CanvasData, removedIds: string[]) => void;
  onFilesMutated?: (dir: string, files: string[], reason: string) => void;
}

const BAD_RENAME_NAME = /[\\/\0]|^\.\.?$/;

export function collectFsOpRestoreTargets(
  stateDir: string,
  item: unknown,
  depth = 0,
): { nodeIds: string[]; members: Array<{ group: string; node: string }> } {
  if (!item || typeof item !== 'object' || Array.isArray(item) || depth > 2) {
    return { nodeIds: [], members: [] };
  }
  const obj = item as Record<string, unknown>;
  if (obj.op === 'undo') return collectFsOpRestoreTargets(stateDir, obj.undo, depth + 1);
  if (obj.op !== 'restore' || !obj.trash) return { nodeIds: [], members: [] };
  const meta = readTrashMeta(stateDir, obj.trash);
  if (!meta) return { nodeIds: [], members: [] };
  const nodeSet = new Set<string>();
  const addId = (v: unknown) => {
    if (typeof v === 'string' && v) nodeSet.add(v);
  };
  if (Array.isArray(meta.nodes)) {
    for (const n of meta.nodes) addId((n as { id?: unknown } | null)?.id);
  }
  if (Array.isArray(meta.edges)) {
    for (const e of meta.edges) {
      addId((e as { from?: unknown } | null)?.from);
      addId((e as { to?: unknown } | null)?.to);
    }
  }
  if (Array.isArray(meta.refs)) {
    for (const r of meta.refs) addId((r as { node?: unknown } | null)?.node);
  }
  for (const comment of meta.comments) for (const id of targetIds(comment)) addId(id);
  const members: Array<{ group: string; node: string }> = [];
  if (Array.isArray(meta.members)) {
    for (const m of meta.members) {
      const rec = m && typeof m === 'object' ? (m as Record<string, unknown>) : null;
      const group = typeof rec?.group === 'string' ? rec.group : '';
      const node = typeof rec?.node === 'string' ? rec.node : '';
      if (node) nodeSet.add(node);
      if (group && node) members.push({ group, node });
    }
  }
  return { nodeIds: [...nodeSet], members };
}

export function collectFsOpPaths(
  stateDir: string,
  norm: (rel: string) => string,
  item: unknown,
  depth = 0,
): string[] {
  if (!item || typeof item !== 'object' || Array.isArray(item) || depth > 2) return [];
  const obj = item as Record<string, unknown>;
  if (obj.op === 'voice-revision')
    return readVoiceRevision(stateDir, obj.id).map((row) => norm(row.path));
  if (obj.op === 'undo') return collectFsOpPaths(stateDir, norm, obj.undo, depth + 1);
  if (obj.op === 'mkdir' || obj.op === 'purge') return [];
  const rels = [obj.path, obj.from, obj.to].filter(
    (x): x is string => typeof x === 'string' && !!x,
  );
  if (
    obj.op === 'rename' &&
    typeof obj.path === 'string' &&
    typeof obj.name === 'string' &&
    obj.name &&
    !BAD_RENAME_NAME.test(obj.name)
  ) {
    try {
      const src = norm(obj.path);
      if (src) {
        const parent = path.posix.dirname(src);
        rels.push(parent === '.' ? obj.name : `${parent}/${obj.name}`);
      }
    } catch {
      /* 无效源路径交给 fsops 报错 */
    }
  }
  if (obj.op === 'restore' && obj.trash) {
    const meta = readTrashMeta(stateDir, obj.trash);
    for (const node of meta?.nodes || []) {
      if (typeof node.asset === 'string') rels.push(node.asset);
    }
    if (meta?.kind === 'file-delete') rels.push(meta.path);
  }
  return rels;
}

export function createProjectService({
  dataDir,
  onOpen,
  syncBindings,
  trashHook,
  log = () => {},
  push = () => {},
  watch = true,
  typesOf,
  typesAt,
  guardFs = () => {},
  guardFsOp = () => {},
  guardData = () => {},
  hydrateCommentSession = () => null,
  onCommentResolved = () => {},
  onCommentsRemoved = () => {},
  onNodesRemoved = () => {},
  onFilesMutated = () => {},
}: ProjectServiceOptions = {}) {
  const spaces = new Map<string, ProjectServiceSpace>(); // 绝对路径 → { store, fs, rec }
  let disposed = false;
  const typesFor = (dir: string) => typesAt?.(dir) || typesOf?.() || new Map<string, unknown>();
  const contractError = (status: number, message: string, extra?: Record<string, unknown>) =>
    err(status, message, extra);

  const dirKey = (dir: string) => {
    const resolved = path.resolve(String(dir || ''));
    return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
  };

  function workspace(dirArg: string) {
    const d = path.resolve(String(dirArg || ''));
    if (!dirArg) throw contractError(400, '缺少 dir（工作区绝对路径）');
    if (!fs.existsSync(d) || !fs.statSync(d).isDirectory())
      throw contractError(404, `工作区不存在：${d}`);
    return d;
  }

  // Nested synchronous calls (guards, packs and group services) must use the same
  // binding and cannot register a directory while servicing a guarded request.
  const bindings = new AsyncLocalStorage<WorkspaceIndexEntry>();
  const staleRequest = () =>
    err(409, '工作区绑定已变化，请重新探测', { code: 'WORKSPACE_BINDING_STALE' });
  function bindingFor(dir: string) {
    const requestBinding = bindings.getStore();
    if (!requestBinding) return resolveWorkspaceEntry(dir, dataDir);
    if (!sameWorkspaceBinding(requestBinding, lookupWorkspaceEntry(dir, dataDir)))
      throw staleRequest();
    return requestBinding;
  }

  function bindRequest(q: Record<string, string>, registerForLegacy?: () => WorkspaceIndexEntry) {
    const { expectedWorkspaceId: id, expectedGeneration: generation } = q;
    const guarded = id !== undefined || generation !== undefined;
    if (!guarded && !registerForLegacy) return <T>(run: () => T) => run();
    if (
      generation !== undefined &&
      (!/^(0|[1-9][0-9]*)$/.test(generation) || !Number.isSafeInteger(Number(generation)))
    )
      throw staleRequest();
    syncBindings?.();
    const entry = guarded ? q.dir && lookupWorkspaceEntry(q.dir, dataDir) : registerForLegacy?.();
    if (!entry || (id !== undefined && entry.workspaceId !== id)) throw staleRequest();
    return <T>(run: () => T) =>
      withWorkspacePublication(dataDir, entry.workspaceId, () => {
        if (
          !sameWorkspaceBinding(entry, lookupWorkspaceEntry(entry.dir, dataDir)) ||
          (id !== undefined && entry.workspaceId !== id) ||
          (generation !== undefined && String(entry.generation ?? 0) !== generation)
        )
          throw staleRequest();
        // The synchronous publication lock ends as soon as run yields. The binding
        // follows this request across await so every later workspace publication can recheck it.
        return bindings.run(entry, run);
      });
  }

  function withRequestBinding<T>(
    q: Record<string, string>,
    run: () => T,
    legacy?: () => WorkspaceIndexEntry,
  ) {
    return bindRequest(q, legacy)(run);
  }

  function withActiveBinding<T>(dir: string, run: () => T): T {
    const expected = bindings.getStore();
    if (!expected) return run();
    return withWorkspacePublication(dataDir, expected.workspaceId, () => {
      if (!sameWorkspaceBinding(expected, lookupWorkspaceEntry(dir, dataDir))) throw staleRequest();
      return run();
    });
  }

  function open(dirArg: string): ProjectServiceSpace {
    return withActiveBinding(dirArg, () => openSpace(dirArg));
  }

  function openSpace(dirArg: string): ProjectServiceSpace {
    syncBindings?.();
    const dir = workspace(dirArg);
    const dk = dirKey(fs.realpathSync.native(dir));
    let s = spaces.get(dk);
    if (s) {
      s.verifyBinding();
      return s;
    }
    const binding = bindingFor(dir);
    onOpen?.(binding);
    const verifyBinding = () => {
      if (!sameWorkspaceBinding(binding, lookupWorkspaceEntry(dir, dataDir))) {
        throw err(409, '工作区已重新关联，请重新打开项目', { code: 'WORKSPACE_BINDING_STALE' });
      }
    };
    const stateDir = path.join(resolveDataDir(dataDir), 'workspaces', binding.workspaceId);
    const store = openStore(dir, { log, dataDir, stateDir, verifyBinding });
    const files = createFs(store, { log, trashHook, verifyBinding });
    const rec = createReconciler(store, {
      log,
      onChange: (r) => push('v3', { dir, kind: 'reconcile', ...r }),
    });
    store.repair({ types: typesFor(dir) });
    if (watch && !disposed) {
      try {
        rec.start();
      } catch (e: unknown) {
        log(`watcher 启动失败：${errorMessage(e)}`);
      }
    }
    s = { dir, binding, store, fs: files, rec, verifyBinding };
    spaces.set(dk, s);
    return s;
  }

  const json = (res: HostHttpResponse, code: number, body: unknown) => {
    res.statusCode = code;
    res.setHeader('content-type', 'application/json; charset=utf-8');
    res.end(JSON.stringify(body));
  };
  const body = async (req: HostHttpRequest): Promise<unknown> => {
    if (!req[Symbol.asyncIterator]) throw contractError(400, '请求体不可读');
    return readJsonBody(req, 20_000_000);
  };
  const wrap =
    (fn: (query: Record<string, string>, req: HostHttpRequest, res: HostHttpResponse) => unknown) =>
    async (req: HostHttpRequest, res: HostHttpResponse) => {
      try {
        await fn(Object.fromEntries(new URL(req.url || '/', 'http://x').searchParams), req, res);
      } catch (e: unknown) {
        if (res.headersSent) {
          res.end();
          return;
        }
        const status = errorStatus(e) || 500;
        const rec = errorRecord(e);
        const extra = rec
          ? Object.fromEntries(
              Object.entries(rec).filter(
                ([k]) => k !== 'status' && k !== 'statusCode' && k !== 'message',
              ),
            )
          : {};
        json(res, status, {
          error: errorMessage(e),
          ...(status === 409 || status === 423 ? extra : {}),
        });
      }
    };
  const post = (req: HostHttpRequest) => {
    if (req.method !== 'POST') throw contractError(405, '仅接受 POST');
  };
  const nameOf = (q: Record<string, string>): StoreFileName => {
    if (!(FILES as readonly string[]).includes(q.name))
      throw contractError(400, `name 必须是 ${FILES.join(' / ')} 之一`);
    return q.name as StoreFileName;
  };

  const isPlainObj = (v: unknown): v is Record<string, unknown> =>
    !!v && typeof v === 'object' && !Array.isArray(v);

  function sanitizeCanvasData(
    s: ProjectServiceSpace,
    nextData: Record<string, unknown>,
    curData: Record<string, unknown>,
  ) {
    if (nextData.nodes !== undefined && !Array.isArray(nextData.nodes))
      throw contractError(400, 'canvas.nodes 必须是数组');
    if (nextData.edges !== undefined && !Array.isArray(nextData.edges))
      throw contractError(400, 'canvas.edges 必须是数组');
    if (nextData.comments !== undefined && !Array.isArray(nextData.comments))
      throw contractError(400, 'canvas.comments 必须是数组');
    if (Array.isArray(nextData.comments)) {
      for (const c of nextData.comments) {
        if (!isPlainObj(c)) throw contractError(400, 'canvas.comments 每项必须是对象');
      }
    }
    const nodes = Array.isArray(nextData.nodes)
      ? nextData.nodes
      : Array.isArray(curData?.nodes)
        ? curData.nodes
        : [];
    const edges = Array.isArray(nextData.edges)
      ? nextData.edges
      : Array.isArray(curData?.edges)
        ? curData.edges
        : [];
    const previousAssets = new Map(
      (Array.isArray(curData.nodes) ? curData.nodes : []).map((n) => [n.id, n.asset]),
    );
    for (const n of nodes) {
      if (!isPlainObj(n)) throw contractError(400, 'canvas.nodes 每项必须是对象');
      if (
        typeof n.id !== 'string' ||
        !n.id.trim() ||
        typeof n.asset !== 'string' ||
        !n.asset.trim()
      ) {
        throw contractError(400, 'canvas.nodes 每项必须有非空字符串 id 和 asset');
      }
      if (previousAssets.get(n.id) !== n.asset) assertCanvasAsset(s.fs, s.fs.norm(n.asset));
    }
    for (const e of edges) {
      if (!isPlainObj(e)) throw contractError(400, 'canvas.edges 每项必须是对象');
      if (
        typeof e.from !== 'string' ||
        !e.from.trim() ||
        typeof e.to !== 'string' ||
        !e.to.trim()
      ) {
        throw contractError(400, 'canvas.edges 每项必须有非空字符串 from 和 to');
      }
    }
    const nodeIds = new Set(
      nodes.map((n) => String((n as Record<string, unknown>)?.id || '')).filter(Boolean),
    );
    const groupIds = new Set<string>(
      (s.store.read('groups').data.groups || []).map((g) => String(g?.id || '')).filter(Boolean),
    );
    const exists = (id: string) => nodeIds.has(id) || groupIds.has(id);
    const curComments = Array.isArray(curData?.comments)
      ? (curData.comments as CanvasComment[])
      : [];
    const curById = new Map(curComments.map((c) => [c.id, c]));
    const rawComments =
      nextData.comments === undefined ? curComments : (nextData.comments as unknown[]);
    const comments: CanvasComment[] = [];
    for (const raw of rawComments) {
      if (!isPlainObj(raw) || typeof raw.id !== 'string' || !raw.id.trim()) continue;
      const parsed = putComment(raw as unknown as CanvasComment, exists);
      if (!parsed) continue;
      comments.push(
        sanitizePutComment(parsed, curById.get(parsed.id), {
          actor: 'human',
          hydrateSession: (id) => hydrateCommentSession(s.dir, id),
        }),
      );
    }
    return { ...nextData, nodes, edges, comments };
  }

  function sanitizeGroupsData(nextData: Record<string, unknown>, curData: Record<string, unknown>) {
    if (nextData.groups !== undefined && !Array.isArray(nextData.groups))
      throw contractError(400, 'groups.groups 必须是数组');
    if (Array.isArray(nextData.groups)) {
      for (const g of nextData.groups) {
        if (!isPlainObj(g)) throw contractError(400, 'groups.groups 每项必须是对象');
        if (typeof g.id !== 'string' || !g.id.trim())
          throw contractError(400, 'groups.groups 每项必须有非空字符串 id');
        if (g.members !== undefined && !Array.isArray(g.members))
          throw contractError(400, 'groups.groups[].members 必须是数组');
        if (Array.isArray(g.members) && g.members.some((m) => typeof m !== 'string')) {
          throw contractError(400, 'groups.groups[].members 每项必须是字符串');
        }
      }
    }
    const rawGroups = Array.isArray(nextData.groups)
      ? nextData.groups
      : Array.isArray(curData?.groups)
        ? curData.groups
        : [];
    const groups = rawGroups.map((g: unknown) => {
      if (!isPlainObj(g)) return g;
      const { lock: _lock, ...rest } = g;
      return rest;
    });
    return { ...nextData, groups };
  }

  function sanitizeRefsData(nextData: Record<string, unknown>, curData: Record<string, unknown>) {
    if (nextData.refs !== undefined && !Array.isArray(nextData.refs))
      throw contractError(400, 'refs.refs 必须是数组');
    if (Array.isArray(nextData.refs)) {
      for (const r of nextData.refs) {
        if (!isPlainObj(r)) throw contractError(400, 'refs.refs 每项必须是对象');
      }
    }
    const refs = Array.isArray(nextData.refs)
      ? nextData.refs
      : Array.isArray(curData?.refs)
        ? curData.refs
        : [];
    return { ...nextData, refs };
  }

  /** 执行一个文件操作；actor 缺省是 human（路由来自界面）。 */
  function op(s: ProjectServiceSpace, b: Record<string, unknown>, actor = 'human') {
    s.verifyBinding();
    validateFsOpItem(b, 'op');
    const o = { actor };
    switch (b.op) {
      case 'mkdir':
        return s.fs.mkdir(String(b.path ?? ''), o);
      case 'create':
        return s.fs.createFile(
          String(b.path ?? ''),
          initialFileText(
            String(b.path ?? ''),
            typeof b.text === 'string' ? b.text : undefined,
            typesFor(s.dir),
          ),
          o,
        );
      case 'write':
        return s.fs.writeText(String(b.path ?? ''), String(b.text ?? ''), {
          ...o,
          base: b.base as { hash?: string; mtime?: number } | undefined,
          onConflict: b.onConflict as 'fail' | 'copy' | undefined,
        });
      case 'move':
        return s.fs.move(String(b.from ?? ''), String(b.to ?? ''), o);
      case 'rename':
        return s.fs.rename(String(b.path ?? ''), String(b.name ?? ''), o);
      case 'copy':
        return s.fs.copy(String(b.from ?? ''), typeof b.to === 'string' ? b.to : undefined, o);
      case 'remove':
        return s.fs.remove(String(b.path ?? ''), { ...o, purge: b.purge as boolean | undefined });
      case 'restore':
        return s.fs.restore(String(b.trash ?? ''), {
          ...o,
          to: typeof b.to === 'string' ? b.to : undefined,
        });
      case 'purge':
        return s.fs.purgeTrash(typeof b.trash === 'string' ? b.trash : undefined, o);
      case 'undo':
        return s.fs.apply(b.undo as FileUndo | null | undefined, o);
      default:
        throw contractError(400, `不认识的 op：${String(b.op)}`);
    }
  }

  function workspaceRoute(
    handler: (
      q: Record<string, string>,
      req: HostHttpRequest,
      res: HostHttpResponse,
      input: unknown,
    ) => void,
    readPostBody?: (req: HostHttpRequest) => Promise<unknown>,
  ) {
    return wrap(async (q, req, res) => {
      const input = req.method === 'POST' && readPostBody ? await readPostBody(req) : {};
      withRequestBinding(q, () => handler(q, req, res, input));
    });
  }

  const routes: Record<string, (req: HostHttpRequest, res: HostHttpResponse) => Promise<void>> = {
    '/vw-api/v3/data': workspaceRoute((q, req, res, b) => {
      const s = open(q.dir);
      if (q.name === 'workers')
        throw contractError(403, 'workers.json 仅由宿主内部维护，禁止通过 /vw-api/v3/data 读写');
      const name = nameOf(q);
      if (req.method === 'POST') {
        if (!isPlainObj(b)) throw contractError(400, '请求体必须是 JSON 对象');
        if (!b.data || typeof b.data !== 'object' || Array.isArray(b.data))
          throw contractError(400, '缺少 data（必须是对象）');
        let rev: number;
        let cur: Record<string, unknown>;
        let nextData: Record<string, unknown>;
        try {
          const updated = s.store.update(
            name,
            (data) => {
              const prev = structuredClone(data) as Record<string, unknown>;
              let next = b.data as Record<string, unknown>;
              if (name === 'groups') next = sanitizeGroupsData(next, prev);
              if (name === 'refs') next = sanitizeRefsData(next, prev);
              if (name === 'canvas') next = sanitizeCanvasData(s, next, prev);
              guardData(s.dir, name, next, prev);
              for (const key of Object.keys(data)) delete (data as Record<string, unknown>)[key];
              Object.assign(data, next);
              return { cur: prev, nextData: next };
            },
            {
              baseRev: b.baseRev as number | undefined,
              actor: 'human',
              op: `write:${name}`,
            },
          );
          rev = updated.rev;
          cur = updated.result.cur;
          nextData = updated.result.nextData;
        } catch (updateErr: unknown) {
          if (
            errorStatus(updateErr) === 409 &&
            !errorCode(updateErr) &&
            !/rev|conflict|版本|冲突/i.test(errorMessage(updateErr))
          ) {
            throw contractError(
              409,
              `${errorMessage(updateErr)}（版本冲突 / rev conflict）`,
              errorRecord(updateErr),
            );
          }
          throw updateErr;
        }
        if (name === 'canvas') {
          const curComments = Array.isArray(cur.comments) ? (cur.comments as CanvasComment[]) : [];
          const nextComments = Array.isArray(nextData.comments)
            ? (nextData.comments as CanvasComment[])
            : [];
          const curById = new Map(curComments.map((c) => [c.id, c]));
          const nextIds = new Set(nextComments.map((c) => c.id).filter(Boolean));
          const removedIds = curComments.map((c) => c.id).filter((id) => id && !nextIds.has(id));
          if (removedIds.length) {
            try {
              onCommentsRemoved(s.dir, removedIds);
            } catch {
              /* ignore */
            }
          }
          let resolvedChanged = false;
          for (const nc of nextComments) {
            const prev = curById.get(nc.id);
            if (prev && Boolean(prev.resolved) !== Boolean(nc.resolved)) {
              resolvedChanged = true;
              try {
                onCommentResolved(s.dir, nc.id, Boolean(nc.resolved));
              } catch {
                /* ignore */
              }
            }
          }
          if (removedIds.length || resolvedChanged) {
            push('changed', { dir: s.dir, files: ['canvas.json'] });
          }
        }
        push('v3', { dir: s.dir, kind: 'data', name, rev });
        json(res, 200, { rev });
        return;
      }
      json(res, 200, s.store.read(name));
    }, body),
    '/vw-api/v3/journal': workspaceRoute((q, _req, res) => {
      const s = open(q.dir);
      json(res, 200, {
        entries: s.store.readJournal({
          since: Number(q.since) || 0,
          actor: q.actor || undefined,
          limit: Math.min(2000, Number(q.limit) || 500),
        }),
      });
    }),
    '/vw-api/fs/list': workspaceRoute((q, _req, res) => {
      json(res, 200, { entries: open(q.dir).fs.list(q.path || '') });
    }),
    '/vw-api/fs/read': workspaceRoute((q, _req, res) => {
      json(res, 200, open(q.dir).fs.readText(q.path));
    }),
    '/vw-api/fs/trash': workspaceRoute((q, _req, res) => {
      json(res, 200, { items: open(q.dir).fs.listTrash() });
    }),
    '/vw-api/fs/op': workspaceRoute((q, req, res, b) => {
      post(req);
      const s = open(q.dir);
      if (!isPlainObj(b)) throw contractError(400, '请求体必须是 JSON 对象');
      validateFsOpItem(b, 'op', 0, { requireWitness: false });
      // 组锁 / NodeLease：绑着锁住节点的资产文件，人不能写 / 移动 / 删 / 从回收站覆盖恢复
      s.store.withPublication(() => {
        const before = readDeletionCursor(s.store.root).deletionEpoch;
        const trackRemoval = b.op === 'remove' || b.op === 'undo';
        const beforeCanvas = trackRemoval ? s.store.read('canvas').data : undefined;
        const out = s.store.withCanvasTransaction(() => {
          const rels = collectFsOpPaths(s.store.root, s.fs.norm, b);
          if (rels.length) guardFs(s.dir, rels);
          guardFsOp(s.dir, b);
          const out = op(s, b);
          if (beforeCanvas) {
            const afterCanvas = s.store.read('canvas').data;
            const beforeComments = beforeCanvas.comments;
            const afterComments = afterCanvas.comments;
            const afterIds = new Set(afterComments.map((c) => c.id).filter(Boolean));
            const removedIds = beforeComments
              .map((c) => c.id)
              .filter((id) => id && !afterIds.has(id));
            if (removedIds.length) {
              try {
                onCommentsRemoved(s.dir, removedIds);
              } catch {
                /* ignore */
              }
              push('changed', { dir: s.dir, files: ['canvas.json'] });
            }
          }
          return out;
        });
        if (beforeCanvas?.nodes.length) {
          const surviving = new Set(s.store.read('canvas').data.nodes.map((n) => n.id));
          const removed = beforeCanvas.nodes.map((n) => n.id).filter((id) => !surviving.has(id));
          if (removed.length) onNodesRemoved(s.dir, beforeCanvas, removed);
        }
        try {
          refreshWorkspaceAnchors(s.dir, dataDir);
        } catch (error) {
          log(`文件操作已提交，工作区锚点刷新失败：${errorMessage(error)}`);
        }
        if (
          ['write', 'create', 'move', 'rename', 'copy', 'restore', 'voice-revision'].includes(
            String(b.op || ''),
          )
        ) {
          try {
            const mutatedRels = collectFsOpPaths(s.store.root, s.fs.norm, b);
            if (mutatedRels.length) onFilesMutated(s.dir, mutatedRels, 'fs-op');
          } catch (error) {
            log(`文件操作已提交，脏标传播失败：${errorMessage(error)}`);
          }
        }
        push('v3', { dir: s.dir, kind: 'fs', op: out });
        const deletion = deletionSince(s, before);
        if (deletion) push('changed', deletion);
        json(res, 200, { ...out, ...deletion });
      });
    }, body),
  };

  function dispose() {
    disposed = true;
    for (const s of spaces.values()) s.rec.stop();
    spaces.clear();
  }

  function release(dir: string, normalizedDir?: string) {
    const key = dirKey(dir);
    const canonical = normalizedDir && dirKey(normalizedDir);
    for (const [openedKey, space] of spaces) {
      if (openedKey !== key && openedKey !== canonical && dirKey(space.dir) !== key) continue;
      space.rec.stop();
      spaces.delete(openedKey);
    }
  }

  return {
    routes,
    open,
    op,
    release,
    dispose,
    bindRequest,
    withRequestBinding,
    withActiveBinding,
    bindingFor,
    workspaceRoute,
  };
}
