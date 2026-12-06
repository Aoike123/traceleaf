import { EDGE_KINDS } from '../../shared/lineage.ts';
import { REF_STATUS } from '../../shared/refs.ts';
import { WORKER_STATUSES } from '../../shared/nodetypes.ts';
import { advanceDeletionCursor } from './deletion-cursor.ts';
import { workspaceFileResolver } from './workspace-path.ts';
import fs from 'node:fs';
import path from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { VERSION, atomicWrite, err, type ProjectStore, type StagedCanvasFile } from './store.ts';
import { assetKey } from '../groups/types.ts';
import { trashToOsNative } from './os-trash.ts';
import {
  liftComment,
  mergeComments,
  pruneComments,
  scopeComments,
  targetIds,
} from '../model/annotations.ts';
import type {
  CanvasData,
  CanvasEdge,
  CanvasComment,
  CanvasNode,
  CanvasReference,
} from './types.ts';

/** 有向图里从 a 能不能走到 b；能的话返回路径（含两端）。 */
export function pathBetween(edges: CanvasEdge[], a: string, b: string) {
  const out = new Map<string, string[]>();
  for (const e of edges) {
    let list = out.get(e.from);
    if (!list) {
      list = [];
      out.set(e.from, list);
    }
    list.push(e.to);
  }
  const prev = new Map<string, string | null>([[a, null]]);
  const q = [a];
  while (q.length) {
    const x = q.shift();
    if (x === undefined) continue;
    if (x === b) {
      const p: string[] = [];
      for (let y: string | null | undefined = b; y != null; y = prev.get(y)) p.unshift(y);
      return p;
    }
    for (const y of out.get(x) || [])
      if (!prev.has(y)) {
        prev.set(y, x);
        q.push(y);
      }
  }
  return null;
}

type Snapshot = {
  nodes: CanvasNode[];
  edges: CanvasEdge[];
  comments: CanvasComment[];
  refs: CanvasReference[];
  members: Array<{ group: string; node: string }>;
};

type TrashMeta = Snapshot & {
  version: 1;
  workspaceId: string;
  id: string;
  at: number;
  actor: string;
} & (
    | { kind: 'canvas-remove' }
    | {
        kind: 'file-delete';
        path: string;
        name: string;
        dir: boolean;
        osTrashed: true;
        identity: string;
      }
  );
type FileDelete = Extract<TrashMeta, { kind: 'file-delete' }>;

export function validateTrashId(id: unknown): asserts id is string {
  if (typeof id !== 'string' || !/^t_[a-f0-9]{32}$/.test(id))
    throw err(400, '回收记录 ID 格式无效');
}

function invalidMeta(message: string, fields: ConflictFields = {}) {
  return err(409, message, { code: 'TRASH_META_INVALID', ...fields });
}

interface ConflictFields {
  failedPaths?: string[];
  failedNodeIds?: string[];
  failedReceiptIds?: string[];
}

function metaConflict(message: string, fields: ConflictFields = {}) {
  return err(409, message, { code: 'TRASH_META_CONFLICT', ...fields });
}

function metaFolder(state: string) {
  const folder = path.join(state, 'trash-meta');
  const stat = fs.lstatSync(folder, { throwIfNoEntry: false });
  if (stat && !stat.isDirectory()) throw invalidMeta('回收记录目录无效');
  return folder;
}

function recordPath(state: string, id: unknown) {
  validateTrashId(id);
  return path.join(metaFolder(state), id + '.json');
}

function readRecord(file: string): unknown {
  const stat = fs.lstatSync(file, { throwIfNoEntry: false });
  if (!stat) return null;
  if (!stat.isFile() || stat.nlink !== 1) throw invalidMeta('回收记录不是独立普通文件');
  const body = fs.readFileSync(file, 'utf8');
  try {
    const value: unknown = JSON.parse(body);
    if (value === null) throw invalidMeta('回收记录内容为空');
    return value;
  } catch {
    throw invalidMeta('回收记录 JSON 损坏：' + path.basename(file));
  }
}

function isObject(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

function isId(value: unknown): value is string {
  return typeof value === 'string' && !!value.trim() && !value.includes('\0');
}

function safeRelative(value: unknown): value is string {
  if (
    typeof value !== 'string' ||
    !value.trim() ||
    value.includes('\\') ||
    value.includes('\0') ||
    /^[a-z]:/i.test(value)
  )
    return false;
  const parts = value.split('/');
  return (
    parts[0].toLowerCase() !== '.vw' && parts.every((part) => part && part !== '.' && part !== '..')
  );
}

function uniqueRows(rows: unknown[], key: (row: Record<string, unknown>) => unknown) {
  const seen = new Set<string>();
  for (const row of rows) {
    const id = isObject(row) && key(row);
    if (!isId(id) || seen.has(id)) return false;
    seen.add(id);
  }
  return true;
}

function textFields(row: Record<string, unknown>, keys: string[]) {
  return keys.every((k) => row[k] === undefined || typeof row[k] === 'string');
}

function validComment(row: Record<string, unknown>) {
  const targets = row.targets ?? [{ id: row.target }];
  return (
    typeof row.text === 'string' &&
    typeof row.at === 'string' &&
    (row.workerStatus === undefined ||
      WORKER_STATUSES.some((status) => status === row.workerStatus)) &&
    textFields(row, [
      'resolvedBy',
      'resolvedAt',
      'sessionId',
      'parentSessionId',
      'workerStatus',
      'lastSummary',
      'lastError',
    ]) &&
    [row.resolved, row.escalated].every((v) => v === undefined || typeof v === 'boolean') &&
    Array.isArray(targets) &&
    targets.length > 0 &&
    targets.every(
      (t) =>
        isObject(t) &&
        isId(t.id) &&
        (t.anchor === undefined || (isObject(t.anchor) && isId(t.anchor.kind))),
    ) &&
    (row.replies === undefined ||
      (Array.isArray(row.replies) &&
        row.replies.every(
          (r) =>
            isObject(r) &&
            typeof r.text === 'string' &&
            typeof r.at === 'string' &&
            isId(r.actor) &&
            textFields(r, ['kind']),
        ))) &&
    row.id
  );
}

function validateSnapshot(meta: TrashMeta) {
  const nodeIds = new Set(meta.nodes.filter(isObject).map((n) => n.id));
  if (
    !Number.isFinite(meta.at) ||
    !isId(meta.actor) ||
    !uniqueRows(
      meta.nodes,
      (n) =>
        (n.asset == null || n.asset === '' || safeRelative(n.asset)) &&
        textFields(n, ['label', 'role', 'productKind']) &&
        (n.prompt == null || typeof n.prompt === 'string') &&
        (n.viewport == null || Number.isFinite(n.viewport)) &&
        (n.broken === undefined || typeof n.broken === 'boolean') &&
        ['x', 'y', 'w', 'h'].every((k) => n[k] === undefined || Number.isFinite(n[k])) &&
        n.id,
    ) ||
    !uniqueRows(
      meta.edges,
      (e) =>
        isId(e.from) &&
        isId(e.to) &&
        typeof e.kind === 'string' &&
        (EDGE_KINDS as readonly string[]).includes(e.kind) &&
        (e.provenance === undefined ||
          ['export', 'generate', 'ref-apply', 'manual'].some((v) => v === e.provenance)) &&
        textFields(e, ['note', 'provenance', 'exportId']) &&
        e.id,
    ) ||
    !uniqueRows(meta.comments, validComment) ||
    !uniqueRows(
      meta.refs,
      (r) =>
        typeof r.node === 'string' &&
        nodeIds.has(r.node) &&
        (r.status === undefined || REF_STATUS.some((status) => status === r.status)) &&
        (r.provenance === undefined || r.provenance === 'manual' || r.provenance === 'ref-apply') &&
        textFields(r, ['status', 'category', 'purpose', 'provenance']) &&
        (r.categoryUncertain === undefined || typeof r.categoryUncertain === 'boolean') &&
        (r.evidence === undefined ||
          (Array.isArray(r.evidence) && r.evidence.every((v) => typeof v === 'string'))) &&
        r.node,
    ) ||
    !uniqueRows(
      meta.members,
      (m) =>
        isId(m.group) && isId(m.node) && nodeIds.has(m.node) && JSON.stringify([m.group, m.node]),
    )
  )
    throw invalidMeta('回收快照中的节点、连线、批注、引用或组成员格式无效或 ID 重复');
}

function within(relative: string, parent: string) {
  const child = assetKey(relative.replaceAll('\\', '/'));
  const base = assetKey(parent.replaceAll('\\', '/'));
  return child === base || child.startsWith(base + '/');
}

function validateMeta(state: string, id: unknown, meta: TrashMeta) {
  validateTrashId(id);
  if (
    meta?.version !== 1 ||
    meta.id !== id ||
    meta.workspaceId !== path.basename(state) ||
    !['canvas-remove', 'file-delete'].includes(meta.kind) ||
    ![meta.nodes, meta.edges, meta.comments, meta.refs, meta.members].every(Array.isArray)
  )
    throw invalidMeta('回收记录与当前工作区不匹配或格式无效');
  validateSnapshot(meta);
  if (
    meta.kind === 'file-delete' &&
    (typeof meta.path !== 'string' ||
      meta.osTrashed !== true ||
      !safeRelative(meta.path) ||
      typeof meta.dir !== 'boolean' ||
      meta.name !== path.posix.basename(meta.path) ||
      typeof meta.identity !== 'string')
  )
    throw invalidMeta('文件删除记录格式无效');
  return meta;
}

export function readTrashMeta(state: string, id: unknown): TrashMeta | null {
  validateTrashId(id);
  try {
    const meta = readRecord(recordPath(state, id)) as TrashMeta | null;
    return meta === null ? null : validateMeta(state, id, meta);
  } catch (error) {
    if (error instanceof Error && 'code' in error && error.code === 'TRASH_META_INVALID')
      Object.assign(error, { failedReceiptIds: [id] });
    throw error;
  }
}

export function collectSnapshot(
  canvas: CanvasData,
  ids: Set<string>,
  refs: CanvasReference[],
  groups: Array<{ id: string; members: string[] }>,
): Snapshot {
  return {
    nodes: canvas.nodes.filter((n) => ids.has(n.id)),
    edges: canvas.edges.filter((e) => ids.has(e.from) || ids.has(e.to)),
    comments: canvas.comments.filter((c) => targetIds(c).some((id) => ids.has(id))),
    refs: refs.filter((r) => ids.has(r.node)),
    members: groups.flatMap((g) =>
      (g.members || []).filter((id) => ids.has(id)).map((node) => ({ group: g.id, node })),
    ),
  };
}

export function fileIdentity(abs: string) {
  const stat = fs.lstatSync(abs, { bigint: true, throwIfNoEntry: false });
  return stat ? [stat.dev, stat.ino, stat.birthtimeNs].join('/') : null;
}

export function undoIdentityConflict(rel: string) {
  return err(409, '目标文件已被替换或变更，无法撤销：' + rel, {
    code: 'UNDO_FILE_IDENTITY_MISMATCH',
    failedPaths: [rel],
  });
}

// Hash a deterministic manifest without following links or buffering large media assets.
export function directoryManifestHash(root: string) {
  const manifest = createHash('sha256');
  const buffer = Buffer.allocUnsafe(256 * 1024);
  function walk(dir: string, prefix: string) {
    for (const name of fs.readdirSync(dir).sort()) {
      const file = path.join(dir, name),
        rel = prefix + name;
      const stat = fs.lstatSync(file, { bigint: true });
      let content = '';
      if (stat.isSymbolicLink()) content = fs.readlinkSync(file);
      else if (stat.isFile()) {
        const hash = createHash('sha256');
        const fd = fs.openSync(file, 'r');
        try {
          let count: number;
          while ((count = fs.readSync(fd, buffer, 0, buffer.length, null)) > 0)
            hash.update(buffer.subarray(0, count));
        } finally {
          fs.closeSync(fd);
        }
        content = hash.digest('hex');
      }
      manifest.update(
        JSON.stringify([
          rel,
          String(stat.mode),
          String(stat.dev),
          String(stat.ino),
          String(stat.birthtimeNs),
          content,
        ]) + '\n',
      );
      if (stat.isDirectory()) walk(file, rel + '/');
    }
  }
  walk(root, '');
  return manifest.digest('hex');
}

export function assertUndoIdentity(abs: string, rel: string, expected?: string) {
  const identity = fileIdentity(abs);
  if (expected !== undefined && identity !== expected) throw undoIdentityConflict(rel);
  return identity;
}

function assertDirectoryUndo(file: string, rel: string, treeHash?: string) {
  if (!fs.lstatSync(file).isDirectory()) return;
  if (treeHash ? directoryManifestHash(file) !== treeHash : fs.readdirSync(file).length > 0)
    throw undoIdentityConflict(rel);
}

// Apply only edits this transaction made. The current order and independently added rows
// survive recovery; additions use their stable IDs so replay after a partial publish is safe.
type Row = Record<string, unknown>;

function rowsByKey(rows: unknown[], key: string) {
  const result = new Map<string, Row>();
  for (const row of rows) {
    if (!isObject(row) || typeof row[key] !== 'string' || result.has(row[key] as string))
      throw invalidMeta('恢复事务包含无效或重复的行标识');
    result.set(row[key] as string, row);
  }
  return result;
}

function mergeRows(
  before: unknown[],
  after: unknown[],
  current: unknown[],
  key: string,
  table: string,
): Row[] {
  const base = rowsByKey(before, key),
    next = rowsByKey(after, key),
    merged = rowsByKey(current, key);
  for (const [id, old] of base) {
    const staged = next.get(id),
      present = merged.get(id);
    if (!present || isDeepStrictEqual(old, staged)) continue;
    if (!staged) {
      if (table === 'nodes' && old.asset !== present.asset)
        throw metaConflict('恢复事务中的节点 ID 已重新绑定：' + id, { failedNodeIds: [id] });
      merged.delete(id);
    } else {
      merged.set(id, mergeFields(old, staged, present, table));
    }
  }
  for (const [id, staged] of next) {
    if (base.has(id)) continue;
    const present = merged.get(id);
    if (present && !isDeepStrictEqual(present, staged))
      throw metaConflict(
        '恢复事务中的行 ID 已被占用：' + id,
        table === 'nodes' || table === 'refs' ? { failedNodeIds: [id] } : {},
      );
    merged.set(id, staged);
  }
  return [...merged.values()];
}

function mergeFields(before: Row, after: Row, current: Row, table: string): Row {
  const out = { ...current };
  for (const field of new Set([...Object.keys(before), ...Object.keys(after)])) {
    const old = before[field],
      next = after[field],
      present = current[field];
    if (isDeepStrictEqual(old, next) || isDeepStrictEqual(present, next)) continue;
    if (table === 'comments' && field === 'replies' && !isDeepStrictEqual(old, present)) {
      const baseline = old ?? [];
      const startsWith = (list: unknown[], prefix: unknown[]) =>
        prefix.length <= list.length && prefix.every((v, i) => isDeepStrictEqual(v, list[i]));
      if (
        !Array.isArray(baseline) ||
        !Array.isArray(next) ||
        !Array.isArray(present) ||
        !startsWith(next, baseline) ||
        !startsWith(present, baseline)
      )
        throw metaConflict('批注回复已独立更改，保留恢复记录：' + before.id);
      if (startsWith(present, next)) continue;
      if (startsWith(next, present)) {
        out[field] = next;
        continue;
      }
      const additions = next.slice(baseline.length);
      if (
        present.slice(baseline.length).some((r) => additions.some((v) => isDeepStrictEqual(v, r)))
      )
        throw metaConflict('批注回复追加顺序冲突，保留恢复记录：' + before.id);
      out[field] = [...present, ...additions];
      continue;
    }
    if (Array.isArray(old) && Array.isArray(next) && Array.isArray(present)) {
      if (table === 'groups' && field === 'members') {
        out[field] = [
          ...new Set([
            ...present.filter((id) => !old.includes(id) || next.includes(id)),
            ...next.filter((id) => !old.includes(id)),
          ]),
        ];
        continue;
      }
      if (table === 'comments' && field === 'targets') {
        out[field] = mergeRows(old, next, present, 'id', 'targets');
        continue;
      }
    }
    if (!isDeepStrictEqual(present, old)) continue;
    if (Object.hasOwn(after, field)) out[field] = next;
    else delete out[field];
  }
  return out;
}

type Purge = {
  id: string;
  path: string;
  identity: string;
  verifyDirectory?: boolean;
  treeHash?: string;
};

interface TrashTransaction {
  rollback: Array<() => void>;
  deletes: FileDelete[];
  purges: Purge[];
  snapshots: TrashMeta[];
  consumed: string[];
  restored?: TrashMeta[];
  discarded?: string[]; // Explicit removal of receipts (not a canvas restore).
}

interface Intent {
  version: 1;
  workspaceId: string;
  files: StagedCanvasFile[];
  deletes: FileDelete[];
  purges?: Purge[];
  attempted?: number;
  beforePurge?: { name: StagedCanvasFile['name']; body: string | null }[];
  snapshots: TrashMeta[];
  consumed: string[];
  restored?: TrashMeta[]; // Keep witnesses for replay after an already completed receipt unlink.
  discarded?: string[]; // Explicit removal of receipts (not a canvas restore).
}

export function createTrash(
  store: ProjectStore,
  abs: (relative: string) => string,
  trashHook?: (absPath: string) => void,
) {
  let active: TrashTransaction | null = null;
  const base = (actor: string) => ({
    version: 1 as const,
    workspaceId: path.basename(store.root),
    id: 't_' + randomUUID().replaceAll('-', ''),
    at: Date.now(),
    actor,
  });

  function persist(meta: TrashMeta) {
    store.assertWriteOwnership();
    const file = recordPath(store.root, meta.id);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    atomicWrite(file, JSON.stringify(meta), store.assertWriteOwnership);
    return file;
  }

  function putBack(meta: TrashMeta) {
    for (const node of meta.nodes) {
      if (!node.asset) continue;
      const file = fs.lstatSync(abs(node.asset), { throwIfNoEntry: false });
      if (!file?.isFile() || pendingRemoval(node.asset))
        throw err(409, '快照中的作品文件缺失或不再是普通文件：' + node.asset, {
          code: 'RESTORE_ASSET_MISSING',
          failedPaths: [node.asset],
          failedNodeIds: [node.id],
          failedReceiptIds: [meta.id],
        });
    }
    const groups = store.read('groups').data.groups;
    const current = store.read('canvas').data;
    const existing = new Map(current.nodes.map((n) => [n.id, n]));
    const clash = meta.nodes.find((n) => existing.has(n.id));
    if (clash)
      throw err(409, '画布节点 ID 已被占用：' + clash.id, {
        failedNodeIds: [clash.id],
        failedReceiptIds: [meta.id],
      });
    const ids = new Set([...current.nodes, ...meta.nodes].map((n) => n.id));
    store.update(
      'canvas',
      (c) => {
        c.nodes.push(...meta.nodes);
        for (const edge of meta.edges) {
          if (!ids.has(edge.from) || !ids.has(edge.to)) continue;
          const hit = c.edges.find(
            (e) => e.id === edge.id || (e.from === edge.from && e.to === edge.to),
          );
          if (hit && !isDeepStrictEqual(hit, edge))
            throw err(409, '画布连线已被占用：' + edge.id, {
              failedNodeIds: [edge.from, edge.to],
              failedReceiptIds: [meta.id],
            });
          if (!hit) {
            const cycle = pathBetween(c.edges, edge.to, edge.from);
            if (cycle)
              throw err(409, '恢复连线会形成环路：' + edge.id, {
                cycle,
                failedNodeIds: [edge.from, edge.to],
                failedReceiptIds: [meta.id],
              });
            c.edges.push(edge);
          }
        }
        const targets = new Set([...ids, ...groups.map((g) => g.id)]);
        mergeComments(c.comments, scopeComments(meta.comments.map(liftComment), targets));
      },
      { actor: meta.actor, journal: false },
    );
    const restoredCanvas = store.read('canvas').data;
    const restoredRefSources = new Set(
      meta.edges
        .filter((e) => e.kind === 'reference' && ids.has(e.from) && ids.has(e.to))
        .map((e) => e.from),
    );
    if (meta.refs.length || restoredRefSources.size)
      store.update(
        'refs',
        (r) => {
          for (const ref of meta.refs) {
            const hit = r.refs.find((x) => x.node === ref.node);
            if (hit && !isDeepStrictEqual(hit, ref))
              throw err(409, '参考记录已被占用：' + ref.node, {
                failedNodeIds: [ref.node],
                failedReceiptIds: [meta.id],
              });
            if (!hit) r.refs.push(ref);
          }
          if (restoredRefSources.size) {
            for (const ref of r.refs) {
              if (!restoredRefSources.has(ref.node)) continue;
              const want = new Set([
                ...(Array.isArray(ref.evidence) ? ref.evidence : []),
                ...restoredCanvas.edges
                  .filter((e) => e.kind === 'reference' && e.from === ref.node && e.id)
                  .map((e) => e.id),
              ]);
              const ev = restoredCanvas.edges
                .filter((e) => e.id && want.has(e.id))
                .map((e) => e.id);
              if (ev.length) ref.evidence = ev;
              else delete ref.evidence;
            }
          }
        },
        { actor: meta.actor, journal: false },
      );
    if (meta.members.length)
      store.update(
        'groups',
        (g) => {
          for (const { group, node } of meta.members) {
            const parent = g.groups.find((gr) => gr.id === group);
            if (parent && !parent.members.includes(node)) parent.members.push(node);
          }
        },
        { actor: meta.actor, journal: false },
      );
  }

  function detach(meta: FileDelete) {
    const remaining = new Set(store.read('canvas').data.nodes.map((n) => n.id));
    const ids = meta.nodes.map((n) => n.id).filter((id) => remaining.has(id));
    if (ids.length) store.removeNodes(ids, { actor: meta.actor });
  }

  function purgeBackup(item: Purge) {
    validateTrashId(item.id);
    if (
      !safeRelative(item.path) ||
      !isId(item.identity) ||
      (item.treeHash !== undefined &&
        (typeof item.treeHash !== 'string' || !/^[0-9a-f]{64}$/.test(item.treeHash)))
    )
      throw err(409, '永久删除意图格式无效', {
        ...(safeRelative(item.path) ? { failedPaths: [item.path] } : {}),
      });
    return path.join(metaFolder(store.root), item.id + '.backup');
  }

  const copyOptions = { recursive: true, preserveTimestamps: true, verbatimSymlinks: true };
  function preparePurge(item: Purge) {
    store.assertWriteOwnership();
    const file = abs(item.path);
    const backup = purgeBackup(item);
    if (fileIdentity(file) !== item.identity)
      throw err(409, '待清除文件已变更：' + item.path, { failedPaths: [item.path] });
    if (item.verifyDirectory) assertDirectoryUndo(file, item.path, item.treeHash);
    try {
      fs.renameSync(file, backup);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'EXDEV') throw error;
      fs.cpSync(file, backup + '.tmp', { ...copyOptions, errorOnExist: true, force: false });
      fs.renameSync(backup + '.tmp', backup);
      if (fileIdentity(file) !== item.identity)
        throw err(409, '待清除文件已变更：' + item.path, { failedPaths: [item.path] });
      fs.rmSync(file, { recursive: true });
    }
  }

  function finishPurges(items: Purge[], commit: boolean) {
    for (const item of items) {
      store.assertWriteOwnership();
      const backup = purgeBackup(item);
      fs.rmSync(backup + '.tmp', { recursive: true, force: true });
      if (!fs.lstatSync(backup, { throwIfNoEntry: false })) continue;
      if (!commit) {
        const file = abs(item.path);
        const current = fileIdentity(file);
        if (current !== null && current !== item.identity)
          throw err(409, '永久删除回滚目标已被占用：' + item.path, { failedPaths: [item.path] });
        if (!current) {
          try {
            fs.renameSync(backup, file);
            continue;
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code !== 'EXDEV') throw error;
          }
        }
        fs.cpSync(backup, file, copyOptions);
      }
      fs.rmSync(backup, { recursive: true });
    }
  }

  function rollbackPublication(intent: Intent) {
    for (const record of intent.beforePurge ?? []) {
      if (
        !['canvas', 'groups', 'refs'].includes(record.name) ||
        !intent.files.some((f) => f.name === record.name) ||
        (record.body !== null && typeof record.body !== 'string')
      )
        throw err(409, '永久删除回滚记录格式无效');
      const file = path.join(store.root, record.name + '.json');
      const content = fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : null;
      if (content === record.body) continue;
      const staged = intent.files.find((f) => f.name === record.name)!;
      const expected = JSON.stringify(
        { ...staged.data, version: VERSION, rev: staged.rev },
        null,
        1,
      );
      if (content !== expected) throw err(409, record.name + ' 已在回滚事务外更新，保留恢复记录');
      if (record.body === null) fs.rmSync(file, { force: true });
      else atomicWrite(file, record.body, store.assertWriteOwnership);
    }
    store.invalidate();
  }

  function validateFinalGraph(
    intent: Intent,
    tables: {
      canvas: CanvasData;
      refs: { refs: CanvasReference[] };
      groups: { groups: Array<{ id: string; members: string[] }> };
    },
    {
      alreadyPublished,
      detachedByDeletes = [],
    }: {
      alreadyPublished: boolean;
      detachedByDeletes?: Array<{ path?: string; nodes?: CanvasNode[] }>;
    },
  ): string[] {
    const nodes = new Map(tables.canvas.nodes.map((n) => [n.id, n]));
    for (const meta of intent.snapshots) {
      for (const n of meta.nodes) {
        if (nodes.has(n.id)) {
          throw metaConflict('部分画布节点仍存在，保留恢复记录：' + n.id, {
            failedNodeIds: [n.id],
            failedReceiptIds: [meta.id],
          });
        }
      }
    }
    for (const edge of tables.canvas.edges) {
      if (
        typeof edge.from !== 'string' ||
        typeof edge.to !== 'string' ||
        !nodes.has(edge.from) ||
        !nodes.has(edge.to) ||
        typeof edge.kind !== 'string' ||
        !(EDGE_KINDS as readonly string[]).includes(edge.kind)
      ) {
        const missingNodes = [edge.from, edge.to].filter(
          (id): id is string => typeof id === 'string' && !nodes.has(id),
        );
        throw metaConflict(
          '恢复后画布存在悬空或无效连线：' + (edge.id || `${edge.from}->${edge.to}`),
          missingNodes.length ? { failedNodeIds: missingNodes } : {},
        );
      }
    }
    for (const ref of tables.refs.refs) {
      if (!nodes.has(ref.node)) {
        throw metaConflict('恢复后存在悬空参考记录：' + ref.node, {
          failedNodeIds: [ref.node],
        });
      }
    }
    for (const group of tables.groups.groups) {
      for (const member of group.members || []) {
        if (!nodes.has(member)) {
          throw metaConflict('恢复后存在悬空小组成员：' + member, {
            failedNodeIds: [member],
          });
        }
      }
    }
    const verifiedConsumed: string[] = [];
    for (const id of intent.consumed) {
      const receipt = readTrashMeta(store.root, id);
      if (!receipt) {
        const witness = intent.restored?.find((r) => r.id === id);
        if (
          alreadyPublished &&
          (!witness ||
            witness.nodes.every((n) => nodes.has(n.id) && nodes.get(n.id)?.asset === n.asset))
        ) {
          continue;
        }
        throw metaConflict('恢复回执缺失或未就绪：' + id, { failedReceiptIds: [id] });
      }
      const matchesCanvas =
        receipt.kind === 'canvas-remove' &&
        receipt.nodes.every((n) => nodes.has(n.id) && nodes.get(n.id)?.asset === n.asset);
      if (matchesCanvas) {
        verifiedConsumed.push(id);
        continue;
      }
      const detachedInSameTx =
        detachedByDeletes.length > 0 &&
        receipt.kind === 'canvas-remove' &&
        receipt.nodes.every(
          (n) =>
            (nodes.has(n.id) && nodes.get(n.id)?.asset === n.asset) ||
            detachedByDeletes.some((d) => d.path && n.asset && within(n.asset, d.path)),
        );
      if (detachedInSameTx) continue;
      throw metaConflict('恢复回执与最终画布状态不一致：' + id, {
        failedReceiptIds: [id],
        failedNodeIds: receipt.nodes
          .filter((n) => !nodes.has(n.id) || nodes.get(n.id)?.asset !== n.asset)
          .map((n) => n.id),
      });
    }
    return verifiedConsumed;
  }

  function intentCanvas(intent: Intent) {
    return (intent.files.find((f) => f.name === 'canvas')?.data ??
      store.read('canvas').data) as CanvasData;
  }

  function danglingEdges(canvas: CanvasData) {
    const nodes = new Set(canvas.nodes.map((n) => n.id));
    return canvas.edges.filter((edge) => !nodes.has(edge.from) || !nodes.has(edge.to));
  }

  function alreadyPublished(intent: Intent) {
    return (
      intent.files.length > 0 &&
      intent.files.every((f) => {
        const current = store.read(f.name);
        return current.rev === f.rev && isDeepStrictEqual(current.data, f.data);
      })
    );
  }

  function validateIntent(intent: Intent, replay = false) {
    const refsData = (intent.files.find((f) => f.name === 'refs')?.data ??
      store.read('refs').data) as { refs: CanvasReference[] };
    const groupsData = (intent.files.find((f) => f.name === 'groups')?.data ??
      store.read('groups').data) as { groups: Array<{ id: string; members: string[] }> };
    return validateFinalGraph(
      intent,
      { canvas: intentCanvas(intent), refs: refsData, groups: groupsData },
      { alreadyPublished: replay && alreadyPublished(intent), detachedByDeletes: intent.deletes },
    );
  }

  function publish(intent: Intent, verifiedConsumed: string[], canvasPublished?: () => void) {
    store.publishCanvasWrites(intent.files);
    canvasPublished?.();
    for (const meta of [...intent.deletes, ...intent.snapshots]) persist(meta);
    for (const id of [...verifiedConsumed, ...(intent.discarded ?? [])])
      fs.rmSync(recordPath(store.root, id), { force: true });
  }

  // A pending intent contains the exact staged revisions. Publication can be replayed even
  // after one JSON file was published. A .commit has passed every native handoff.
  // An older host or interrupted commit may have changed one table independently.
  // Work from the current records, preserving rebound node IDs and any replacement file.
  function mergeDeletion(items: Array<{ path?: string; nodes?: CanvasNode[] }>) {
    const canvas = store.read('canvas').data;
    const gone = new Set<string>();
    const existing = new Set(canvas.nodes.map((n) => n.id));
    for (const item of items) {
      for (const old of item.nodes ?? []) if (!existing.has(old.id)) gone.add(old.id);
      for (const node of canvas.nodes) {
        if (
          item.path &&
          node.asset &&
          within(node.asset, item.path) &&
          !fileIdentity(abs(node.asset))
        )
          gone.add(node.id);
      }
    }
    if (!gone.size) return;
    const opts = { actor: 'recovery', journal: false };
    if (store.read('refs').data.refs.some((r) => gone.has(r.node)))
      store.update(
        'refs',
        (r) => {
          r.refs = r.refs.filter((ref) => !gone.has(ref.node));
        },
        opts,
      );
    if (store.read('groups').data.groups.some((g) => g.members.some((id) => gone.has(id))))
      store.update(
        'groups',
        (g) => {
          for (const group of g.groups) group.members = group.members.filter((id) => !gone.has(id));
        },
        opts,
      );
    if (
      canvas.nodes.some((n) => gone.has(n.id)) ||
      canvas.edges.some((e) => gone.has(e.from) || gone.has(e.to)) ||
      canvas.comments.some((c) => targetIds(c).some((id) => gone.has(id)))
    )
      store.update(
        'canvas',
        (c) => {
          c.nodes = c.nodes.filter((n) => !gone.has(n.id));
          c.edges = c.edges.filter((e) => !gone.has(e.from) && !gone.has(e.to));
          c.comments = pruneComments(c.comments, gone);
        },
        opts,
      );
  }
  function mergeCommitted(
    file: string,
    intent: Intent,
    deleted: Array<FileDelete | Purge>,
    exact: boolean,
  ) {
    // Disk deletions are reconciled against the live filesystem by mergeDeletion. Subtract
    // their original detach delta from the baseline so a replacement keeps its bindings.
    const fileIds = new Set(intent.deletes.flatMap((d) => d.nodes.map((n) => n.id)));
    const baselineCanvas = intent.files.find((f) => f.name === 'canvas')?.baseData as
      | CanvasData
      | undefined;
    for (const node of baselineCanvas?.nodes ?? [])
      if (node.asset && deleted.some((d) => within(node.asset, d.path))) fileIds.add(node.id);
    const published = alreadyPublished(intent);
    const staged = store.stageCanvasWrites(() => {
      for (const f of intent.files) {
        if (!['canvas', 'refs', 'groups'].includes(f.name))
          throw invalidMeta('恢复事务包含未知数据表');
        const { rev, data: current } = store.read(f.name);
        if (exact) {
          // Keep the exact staged edits even for legacy commits without a merge baseline.
          if (rev === f.rev && isDeepStrictEqual(current, f.data)) continue;
          if (rev !== f.baseRev) throw metaConflict(f.name + ' 恢复事务基线不匹配');
          store.write(f.name, f.data, { actor: 'recovery', journal: false });
          continue;
        }
        if (!f.baseData) {
          // Legacy delete-only intents have no arbitrary staged patch to reconstruct.
          if (intent.snapshots.length || intent.consumed.length)
            throw metaConflict('旧版混合事务缺少合并基线，保留恢复记录');
          continue;
        }
        const before = structuredClone(f.baseData);
        const collections = f.name === 'canvas' ? ['nodes', 'edges', 'comments'] : [f.name];
        if (f.name === 'canvas') {
          const c = before as CanvasData;
          c.nodes = c.nodes.filter((n) => !fileIds.has(n.id));
          c.edges = c.edges.filter((e) => !fileIds.has(e.from) && !fileIds.has(e.to));
          if (fileIds.size) c.comments = pruneComments(c.comments, fileIds);
        } else if (f.name === 'refs') {
          const r = before as { refs: CanvasReference[] };
          r.refs = r.refs.filter((ref) => !fileIds.has(ref.node));
        } else {
          const g = before as { groups: { members: string[] }[] };
          for (const group of g.groups)
            group.members = group.members.filter((id) => !fileIds.has(id));
        }
        const merged = mergeFields(before, f.data, current, '');
        for (const key of collections) {
          const old = before[key],
            next = f.data[key],
            present = current[key];
          if (!Array.isArray(old) || !Array.isArray(next) || !Array.isArray(present))
            throw invalidMeta('恢复事务中的数据表无效：' + key);
          merged[key] = mergeRows(old, next, present, key === 'refs' ? 'node' : 'id', key);
        }
        if (!isDeepStrictEqual(current, merged))
          store.write(f.name, merged as StagedCanvasFile['data'], {
            actor: 'recovery',
            journal: false,
          });
      }
      mergeDeletion(deleted);
      const removed = intent.snapshots.flatMap((m) => m.nodes.map((n) => n.id));
      if (removed.length) mergeDeletion([{ nodes: intent.snapshots.flatMap((m) => m.nodes) }]);
      const canvas = store.read('canvas').data;
      const dangling = new Set(danglingEdges(canvas));
      const refs = store.read('refs').data;
      if (dangling.size) {
        const opts = { actor: 'recovery', journal: false };
        canvas.edges = canvas.edges.filter((edge) => !dangling.has(edge));
        store.write('canvas', canvas, opts);
        const removedIds = new Set([...dangling].map((edge) => edge.id));
        let refsChanged = false;
        for (const ref of refs.refs) {
          if (!ref.evidence?.some((id) => removedIds.has(id))) continue;
          ref.evidence = ref.evidence.filter((id) => !removedIds.has(id));
          if (!ref.evidence.length) delete ref.evidence;
          refsChanged = true;
        }
        if (refsChanged) store.write('refs', refs, opts);
      }
      return validateFinalGraph(
        intent,
        {
          canvas,
          refs,
          groups: store.read('groups').data,
        },
        { alreadyPublished: published, detachedByDeletes: deleted },
      );
    });
    const repaired = {
      ...intent,
      files: staged.files.map((f) => ({ ...f, rev: f.baseRev + 1 })),
      consumed: staged.result,
    };
    // A crash between table writes must replay the repaired revisions, including legacy staged edits.
    if (repaired.files.length)
      atomicWrite(file, JSON.stringify(repaired), store.assertWriteOwnership);
    publish(repaired, staged.result);
  }

  function recoverLocked(state: string) {
    const folder = metaFolder(state);
    if (!fs.existsSync(folder)) return;
    for (const name of fs.readdirSync(folder)) {
      if (
        name.endsWith('.pending.progress') &&
        !fs.existsSync(path.join(folder, name.slice(0, -'.progress'.length)))
      )
        fs.rmSync(path.join(folder, name), { force: true });
      if (!/\.(pending|commit|rollback)$/.test(name)) continue;
      const id = name.split('.')[0];
      validateTrashId(id);
      const file = path.join(folder, name);
      const intent = readRecord(file) as Intent;
      if (
        intent?.version !== 1 ||
        intent.workspaceId !== path.basename(state) ||
        ![intent.files, intent.snapshots, intent.consumed, intent.deletes].every(Array.isArray)
      )
        throw invalidMeta('回收事务记录无效');
      for (const m of [...intent.deletes, ...intent.snapshots]) validateMeta(state, m.id, m);
      for (const key of [...intent.consumed, ...(intent.discarded ?? [])]) validateTrashId(key);
      const purges = intent.purges ?? [];
      if (!Array.isArray(purges)) throw invalidMeta('永久删除意图无效');
      for (const item of purges) purgeBackup(item);
      const attempted = intent.attempted ?? intent.deletes.length;
      if (!Number.isSafeInteger(attempted) || attempted < 0 || attempted > intent.deletes.length)
        throw invalidMeta('回收事务执行进度无效');
      const progress = name.endsWith('.pending') ? readRecord(file + '.progress') : null;
      if (
        progress !== null &&
        (typeof progress !== 'number' ||
          !Number.isSafeInteger(progress) ||
          progress < 0 ||
          progress > intent.deletes.length)
      )
        throw invalidMeta('回收事务执行进度无效');
      const moved = name.endsWith('.commit')
        ? intent.deletes
        : intent.deletes
            .slice(0, Math.max(attempted, progress ?? 0))
            .filter((m) => fileIdentity(abs(m.path)) !== m.identity);
      if (name.endsWith('.rollback')) rollbackPublication(intent);
      const committed =
        name.endsWith('.commit') ||
        (moved.length === intent.deletes.length && (moved.length > 0 || !purges.length));
      const deleted = committed ? [...moved, ...purges] : moved;
      const advanced = intent.files.some((staged) => {
        const current = store.read(staged.name);
        return (
          current.rev > staged.baseRev &&
          !(current.rev === staged.rev && isDeepStrictEqual(current.data, staged.data))
        );
      });
      const replacement = deleted.some((item) => fileIdentity(abs(item.path)) !== null);
      if (committed) {
        try {
          const exact = !advanced && !replacement;
          if (!exact || danglingEdges(intentCanvas(intent)).length) {
            mergeCommitted(file, intent, deleted, exact);
          } else {
            publish(intent, validateIntent(intent, true));
            // Older writers could bind a previously unbound path while the handoff was pending.
            if (deleted.length) mergeDeletion(deleted);
          }
        } catch (error) {
          if (
            !name.endsWith('.commit') ||
            !isObject(error) ||
            (error.code !== 'TRASH_META_CONFLICT' && error.code !== 'TRASH_META_INVALID')
          )
            throw error;
          store.assertWriteOwnership();
          fs.renameSync(file, file + '.quarantine');
          process.emitWarning('已隔离无法合并的回收事务 ' + name + '：' + String(error));
          continue;
        }
      } else if (moved.length) {
        mergeDeletion(moved);
        for (const m of moved) persist(m);
      }
      finishPurges(purges, committed);
      advanceDeletionCursor(
        state,
        id,
        deleted.map((m) => m.path),
        store.assertWriteOwnership,
      );
      fs.unlinkSync(file);
      if (progress !== null) fs.rmSync(file + '.progress', { force: true });
    }
  }

  function recover() {
    const state = store.lookupRoot();
    if (!state || active) return;
    if (hasPending(state)) store.withCanvasTransaction(() => {});
  }

  function transaction<T>(work: (tx: TrashTransaction) => T): T {
    if (active) return work(active);
    return store.withCanvasTransaction(() => {
      const state = store.root;
      const tx: TrashTransaction = {
        rollback: [],
        deletes: [],
        purges: [],
        snapshots: [],
        consumed: [],
      };
      active = tx;
      let pending = '';
      let attempted = 0;
      let published = false;
      let intent: Intent | undefined;
      try {
        const staged = store.stageCanvasWrites(() => work(tx));
        intent = {
          version: 1,
          workspaceId: path.basename(state),
          files: staged.files,
          deletes: tx.deletes,
          purges: tx.purges,
          attempted,
          snapshots: tx.snapshots,
          consumed: tx.consumed,
          ...(tx.restored?.length ? { restored: tx.restored } : {}),
          discarded: tx.discarded,
        };
        const verifiedConsumed = validateIntent(intent);
        for (const meta of tx.deletes) {
          if (fileIdentity(abs(meta.path)) !== meta.identity)
            throw err(409, '待回收文件已变更：' + meta.path);
        }
        if (tx.purges.length && !tx.deletes.length) {
          intent.beforePurge = staged.files.map(({ name }) => {
            const file = path.join(state, name + '.json');
            return { name, body: fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : null };
          });
        }
        if (
          tx.deletes.length ||
          tx.purges.length ||
          tx.snapshots.length ||
          tx.consumed.length ||
          tx.discarded?.length ||
          staged.files.length > 1
        ) {
          const folder = metaFolder(state);
          fs.mkdirSync(folder, { recursive: true });
          pending = path.join(folder, 't_' + randomUUID().replaceAll('-', '') + '.pending');
          atomicWrite(pending, JSON.stringify(intent), store.assertWriteOwnership);
        }
        for (const item of tx.purges) preparePurge(item);
        for (const meta of tx.deletes) {
          store.assertWriteOwnership();
          if (fileIdentity(abs(meta.path)) !== meta.identity)
            throw err(409, '待回收文件已变更：' + meta.path);
          atomicWrite(pending + '.progress', String(attempted + 1), store.assertWriteOwnership);
          attempted++;
          trashToOsNative(abs(meta.path), { projectRoot: store.dir, hook: trashHook });
        }
        if (pending) {
          const committed = pending.replace(/\.pending$/, '.commit');
          store.assertWriteOwnership();
          const progress = pending + '.progress';
          fs.renameSync(pending, committed);
          pending = committed;
          if (attempted) fs.rmSync(progress, { force: true });
        }
        try {
          publish(intent, verifiedConsumed, () => {
            published = true;
          });
        } catch (error) {
          if (!pending) throw error;
          // An interrupted or transient rename can leave only part of a multi-file commit visible.
          // Retry the same revisions, never the OS move.
          publish(intent, verifiedConsumed, () => {
            published = true;
          });
        }
        published = true;
        for (const entry of staged.journal) store.journal(entry);
        finishPurges(tx.purges, true);
        if (pending) {
          advanceDeletionCursor(
            state,
            path.basename(pending, '.commit'),
            [...tx.deletes, ...tx.purges].map((m) => m.path),
            store.assertWriteOwnership,
          );
          fs.unlinkSync(pending);
        }
        return staged.result;
      } catch (error) {
        store.assertWriteOwnership();
        const moved = tx.deletes
          .slice(0, attempted)
          .filter((m) => fileIdentity(abs(m.path)) !== m.identity);
        if (
          published ||
          (moved.length && moved.length === tx.deletes.length) ||
          (pending.endsWith('.commit') && !tx.purges.length)
        ) {
          // Includes a native helper that moved its target but failed before acknowledging it.
          // Keep the intent so recovery can publish the exact revisions without repeating the move.
          throw err(500, '工作区事务恢复记录待发布：' + String(error));
        }
        if (pending.endsWith('.commit')) {
          // A purge is still reversible while its backup is present. Switch the durable
          // decision back before undoing this process's partially published canvas files.
          const aborted = pending.replace(/\.commit$/, '.rollback');
          fs.renameSync(pending, aborted);
          pending = aborted;
          if (intent) rollbackPublication(intent);
        }
        finishPurges(tx.purges, false);
        for (const rollback of tx.rollback.reverse()) rollback();
        if (moved.length) {
          // A partially successful batch still needs to detach only the items actually moved.
          recoverLocked(state);
          throw err(500, '部分文件已移至系统回收站：' + String(error), {
            committed: moved.map((m) => m.id),
          });
        }
        if (pending) {
          fs.rmSync(pending, { force: true });
          if (attempted) fs.rmSync(pending + '.progress', { force: true });
        }
        throw error;
      } finally {
        active = null;
      }
    });
  }

  function saveCanvas(snapshot: Snapshot, actor: string) {
    if (!active) throw err(500, '画布回收快照缺少事务');
    const meta: TrashMeta = { ...base(actor), ...snapshot, kind: 'canvas-remove' };
    validateMeta(store.root, meta.id, meta);
    active.snapshots.push(meta);
    return meta.id;
  }

  function removeFile(
    relative: string,
    actor: string,
    purge: boolean,
    expectedIdentity?: string,
    treeHash?: string,
  ) {
    return transaction((tx) => {
      const target = abs(relative);
      const witness = assertUndoIdentity(target, relative, expectedIdentity);
      if (expectedIdentity !== undefined) assertDirectoryUndo(target, relative, treeHash);
      const canvas = store.read('canvas').data;
      const ids = new Set(
        canvas.nodes
          .filter((n) => typeof n.asset === 'string' && within(n.asset, relative))
          .map((n) => n.id),
      );
      const snapshot = collectSnapshot(
        canvas,
        ids,
        store.read('refs').data.refs,
        store.read('groups').data.groups,
      );
      if (
        [...tx.deletes, ...tx.purges].some(
          (item) => within(item.path, relative) || within(relative, item.path),
        )
      )
        throw err(409, '同一事务中的删除路径重叠：' + relative, { failedPaths: [relative] });
      if (!witness) throw err(404, '不存在：' + relative);
      if (purge) {
        tx.purges.push({
          id: base(actor).id,
          path: relative,
          identity: witness,
          ...(expectedIdentity !== undefined
            ? { verifyDirectory: true, ...(treeHash ? { treeHash } : {}) }
            : {}),
        });
        if (ids.size) store.removeNodes([...ids], { actor });
        store.journal({ actor, op: 'fs.purge', target: relative });
        return { path: relative, purged: true, undo: null };
      }
      const meta: FileDelete = {
        ...base(actor),
        ...snapshot,
        kind: 'file-delete',
        path: relative,
        name: path.posix.basename(relative),
        dir: fs.lstatSync(target).isDirectory(),
        identity: witness,
        osTrashed: true,
      };
      validateMeta(store.root, meta.id, meta);
      tx.deletes.push(meta);
      detach(meta);
      store.journal({
        actor,
        op: 'fs.trash',
        target: relative,
        after: { trash: meta.id, nodes: ids.size },
      });
      return { path: relative, trash: meta.id, nodes: ids.size, osTrashed: true, undo: null };
    });
  }

  function restore(id: string, actor: string) {
    return transaction((tx) => {
      const meta = tx.consumed.includes(id) ? null : readTrashMeta(store.root, id);
      if (!meta) throw err(404, '没有回收记录：' + id, { failedReceiptIds: [id] });
      if (meta.kind !== 'canvas-remove')
        throw err(409, '请从系统回收站恢复磁盘文件', {
          failedReceiptIds: [id],
          failedPaths: [meta.path],
        });
      putBack(meta);
      tx.consumed.push(id);
      (tx.restored ??= []).push(meta);
      store.journal({ actor, op: 'canvas.restore', target: id });
      return { path: meta.nodes[0]?.asset || '', nodes: meta.nodes.length, undo: null };
    });
  }

  function list() {
    recover();
    const state = store.lookupRoot();
    if (!state || !fs.existsSync(metaFolder(state))) return [];
    return fs
      .readdirSync(metaFolder(state))
      .filter((name) => name.endsWith('.json'))
      .flatMap((name) => {
        const meta = readTrashMeta(state, name.slice(0, -5));
        if (!meta) return [];
        const rel = meta.kind === 'file-delete' ? meta.path : meta.nodes[0]?.asset || '';
        return [
          {
            id: meta.id,
            kind: meta.kind,
            path: rel,
            name: path.posix.basename(rel),
            at: meta.at,
            actor: meta.actor,
            dir: meta.kind === 'file-delete' && meta.dir,
            nodes: meta.nodes.length,
            osTrashed: meta.kind === 'file-delete',
            restorable: meta.kind === 'canvas-remove',
          },
        ];
      })
      .sort((a, b) => b.at - a.at);
  }

  function purge(id: string | undefined, actor: string) {
    return transaction((tx) => {
      const ids = id === undefined ? list().map((m) => m.id) : [id];
      let purged = 0;
      for (const key of ids) {
        const meta = readTrashMeta(store.root, key);
        if (!meta) continue;
        (tx.discarded ??= []).push(key);
        purged++;
      }
      store.journal({ actor, op: 'trash.purge', target: ids });
      return { purged };
    });
  }

  function pendingRemoval(rel: string) {
    return !!active && [...active.deletes, ...active.purges].some((meta) => within(rel, meta.path));
  }

  return {
    recoverLocked,
    transaction,
    saveCanvas,
    removeFile,
    restore,
    list,
    purge,
    recover,
    pendingRemoval,
  };
}

function hasPending(state: string): boolean {
  const folder = metaFolder(state);
  return (
    fs.existsSync(folder) &&
    fs.readdirSync(folder).some((n) => /\.(pending(?:\.progress)?|commit|rollback)$/.test(n))
  );
}

/** Every table writer runs this once after acquiring all three table locks. */
export function recoverPendingTrash(store: ProjectStore) {
  const state = store.root;
  if (hasPending(state))
    createTrash(store, workspaceFileResolver(store.dir).abs).recoverLocked(state);
}
