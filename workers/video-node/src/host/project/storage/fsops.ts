import { workspaceFileResolver } from './workspace-path.ts';
// v3 文件系统 API：工作区里的真实文件是唯一本体。
// - 所有路径都是工作区相对路径，统一用 '/'；越界（.. / 绝对路径 / 符号链接指到外面）一律 403
// - 插件内部目录不参与作品操作。
// - 改名 / 移动：真实文件动了，绑定它（或它下面）的节点跟着改绑定
// - 从磁盘删除移至系统回收站；从画布移除仅保留机器级恢复快照。
// - 写文本：写前比对 mtime / 内容哈希，冲突时 409，可以「另存为副本」
// 可撤销操作返回 undo；系统回收站接管的文件删除返回 undo: null。
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import {
  commitVoiceRevision,
  readVoiceReceipt,
  recoverVoiceRevision,
  validateVoiceRevisionId,
} from './voice-revision.ts';
import { VW_DIR, err, atomicWrite } from './store.ts';
import type { ProjectStore } from './store.ts';
import type { FileUndo } from './types.ts';
export type { FileUndo } from './types.ts';
import {
  createTrash,
  fileIdentity,
  validateTrashId,
  assertUndoIdentity,
  directoryManifestHash,
  undoIdentityConflict,
} from './trash-meta.ts';
import { safePath } from '../../assets/validation.ts';
import { errorCode } from '../../adapter/errors.ts';

const BAD_NAME = /[\\/\0]|^\.\.?$/;
const MAX_READ_TEXT_BYTES = 4 * 1024 * 1024;

/** Caller owns the returned descriptor. Never create over or truncate an unverified leaf. */
export function openVerifiedFile(
  file: string,
  approved: fs.BigIntStats | undefined,
  access: 'read' | 'write' = 'read',
) {
  const unsafe = () => err(403, '文件已变化或不是独占普通文件');
  if (approved ? !approved.isFile() || approved.nlink !== 1n : access === 'read') throw unsafe();
  const flags = fs.constants;
  const mode = access === 'read' ? flags.O_RDONLY : flags.O_WRONLY;
  const create = approved ? 0 : flags.O_CREAT | flags.O_EXCL;
  const fd = fs.openSync(file, mode | create | (flags.O_NONBLOCK ?? 0) | (flags.O_NOFOLLOW ?? 0));
  try {
    const stat = fs.fstatSync(fd, { bigint: true });
    if (
      !stat.isFile() ||
      stat.nlink !== 1n ||
      (approved && (approved.dev !== stat.dev || approved.ino !== stat.ino))
    )
      throw unsafe();
    const named = fs.lstatSync(file, { bigint: true });
    if (!named.isFile() || named.dev !== stat.dev || named.ino !== stat.ino || named.nlink !== 1n)
      throw unsafe();
    return { fd, stat };
  } catch (error) {
    fs.closeSync(fd);
    throw error;
  }
}

interface ActorOptions {
  actor?: string;
}
interface WriteBase {
  hash?: string;
  mtime?: number;
}
interface WriteTextOptions extends ActorOptions {
  base?: WriteBase;
  onConflict?: 'fail' | 'copy';
}
interface RestoreOptions extends ActorOptions {
  to?: string;
}

export const hashOf = (buf: string | NodeJS.ArrayBufferView) =>
  crypto.createHash('sha1').update(buf).digest('hex');

/** 流式内容哈希（默认 sha256）：大视频不整份读进内存，用于渲染缓存键。 */
export function hashFile(abs: string, { algo = 'sha256', chunk = 1 << 20 } = {}): Promise<string> {
  return new Promise((resolve, reject) => {
    const h = crypto.createHash(algo);
    const s = fs.createReadStream(abs, { highWaterMark: chunk });
    s.on('data', (d) => h.update(d));
    s.on('end', () => resolve(h.digest('hex')));
    s.on('error', reject);
  });
}

export const hashText = (text: unknown, algo = 'sha256') =>
  crypto.createHash(algo).update(String(text)).digest('hex');

export function validateFsOpItem(
  item: unknown,
  mode: 'op' | 'files' | 'undo' = 'op',
  depth = 0,
  options: { requireWitness?: boolean } = {},
): void {
  const { requireWitness = true } = options;
  if (!item || typeof item !== 'object' || Array.isArray(item)) {
    throw err(400, mode === 'undo' ? '缺少 undo' : '文件操作项必须是对象');
  }
  const x = item as Record<string, unknown>;
  if (typeof x.op !== 'string' || !x.op) {
    throw err(
      400,
      mode === 'undo' ? `不认识的 undo：${String(x.op)}` : `不认识的 op：${String(x.op)}`,
    );
  }
  if (x.op === 'remove' && x.purge !== undefined && typeof x.purge !== 'boolean')
    throw err(400, 'purge 必须是布尔值');
  if (x.op === 'restore' || (x.op === 'purge' && x.trash !== undefined)) validateTrashId(x.trash);
  if (mode === 'undo') {
    function checkWitness(rel: string) {
      if (x.identity === undefined || x.identity === null || x.identity === '') {
        if (requireWitness) throw undoIdentityConflict(rel);
        return;
      }
      if (typeof x.identity !== 'string' || !x.identity.trim() || x.identity.includes('\0'))
        throw err(400, 'undo.identity 必须是非空文件身份字符串');
    }
    switch (x.op) {
      case 'voice-revision':
        validateVoiceRevisionId(x.id);
        return;
      case 'write':
        if (
          typeof x.path !== 'string' ||
          !x.path ||
          typeof x.text !== 'string' ||
          !x.base ||
          typeof x.base !== 'object' ||
          typeof (x.base as { hash?: unknown }).hash !== 'string' ||
          !/^[0-9a-f]{40}$/.test((x.base as { hash: string }).hash)
        ) {
          throw err(400, 'undo.write 需要路径、原文和当前文件的内容哈希');
        }
        checkWitness(x.path);
        return;
      case 'move':
        if (typeof x.from !== 'string' || typeof x.to !== 'string')
          throw err(400, 'undo.move 需要字符串 from 和 to');
        checkWitness(x.from);
        return;
      case 'remove':
        if (typeof x.path !== 'string') throw err(400, 'undo.remove 需要字符串 path');
        checkWitness(x.path);
        if (
          x.treeHash !== undefined &&
          (typeof x.treeHash !== 'string' || !/^[0-9a-f]{64}$/.test(x.treeHash))
        )
          throw err(400, 'undo.treeHash 必须是有效目录摘要');
        return;
      case 'restore':
        if (typeof x.trash !== 'string' || !x.trash.trim())
          throw err(400, 'undo.restore 需要非空字符串 trash');
        return;
      default:
        throw err(400, `不认识的 undo：${x.op}`);
    }
  }
  if (
    mode === 'files' &&
    !['mkdir', 'create', 'rename', 'move', 'copy', 'remove', 'restore'].includes(x.op)
  ) {
    throw err(400, `不认识的文件操作：${x.op}`);
  }
  switch (x.op) {
    case 'mkdir':
    case 'create':
    case 'write':
    case 'remove':
      if (typeof x.path !== 'string') throw err(400, 'path 必须是字符串');
      return;
    case 'rename':
      if (typeof x.path !== 'string') throw err(400, 'path 必须是字符串');
      if (typeof x.name !== 'string' || !x.name || BAD_NAME.test(x.name))
        throw err(400, `名字不合法：${String(x.name)}`);
      return;
    case 'move':
      if (typeof x.from !== 'string' || typeof x.to !== 'string')
        throw err(400, 'from 和 to 必须是字符串');
      return;
    case 'copy':
      if (typeof x.from !== 'string') throw err(400, 'from 必须是字符串');
      if (x.to !== undefined && typeof x.to !== 'string') throw err(400, 'to 必须是字符串');
      return;
    case 'restore':
      if (typeof x.trash !== 'string' || !x.trash.trim()) throw err(400, 'trash 必须是非空字符串');
      if (x.to !== undefined && typeof x.to !== 'string') throw err(400, 'to 必须是字符串');
      return;
    case 'purge':
      if (x.trash !== undefined && typeof x.trash !== 'string')
        throw err(400, 'trash 必须是字符串');
      return;
    case 'undo':
      if (depth >= 2) throw err(400, 'undo 嵌套过深');
      validateFsOpItem(x.undo, 'undo', depth + 1, options);
      return;
    default:
      throw err(400, `不认识的 op：${x.op}`);
  }
}

export function createFs(
  store: ProjectStore,
  {
    log = (_message: string) => {},
    trashHook,
    verifyBinding,
  }: {
    log?: (message: string) => void;
    trashHook?: (abs: string) => void;
    verifyBinding?: () => void;
  } = {},
) {
  const dir = store.dir;
  const { norm, abs: resolveFile } = workspaceFileResolver(dir);
  function abs(rel: string) {
    const result = resolveFile(rel);
    if (/\.(voice|composition)\.json$/i.test(rel)) recoverVoiceRevision(dir, store.lookupRoot());
    return result;
  }

  const exists = (rel: string) => !trash.pendingRemoval(norm(rel)) && fs.existsSync(abs(rel));
  const must = (rel: string) => {
    verifyBinding?.();
    if (!exists(rel)) throw err(404, `不存在：${rel}`);
  };
  const mustNot = (rel: string) => {
    verifyBinding?.();
    if (trash.pendingRemoval(norm(rel)))
      throw err(409, '不能在同一事务中覆盖待回收的路径：' + rel, { failedPaths: [rel] });
    if (exists(rel)) throw err(409, `已经存在：${rel}`, { failedPaths: [rel] });
  };
  const isDir = (rel: string) => {
    try {
      if (trash.pendingRemoval(norm(rel))) return false;
      return fs.statSync(abs(rel)).isDirectory();
    } catch {
      return false;
    }
  };
  const statOf = (rel: string) => {
    const s = fs.statSync(abs(rel));
    return { size: s.size, mtime: s.mtimeMs, dir: s.isDirectory() };
  };

  // ── 读 ──

  /** 列一个文件夹（不含 .vw）。 */
  function list(relDir = '') {
    const n = norm(relDir);
    const a = abs(n);
    if (!isDir(n)) throw err(404, `不是文件夹：${n || '（工作区根）'}`);
    const out: Array<{ path: string; name: string; dir: boolean; size: number; mtime: number }> =
      [];
    for (const e of fs.readdirSync(a, { withFileTypes: true })) {
      if (!n && e.name.toLowerCase() === VW_DIR) continue;
      const rel = n ? `${n}/${e.name}` : e.name;
      if (trash.pendingRemoval(rel)) continue;
      try {
        const s = fs.statSync(path.join(a, e.name));
        out.push({ path: rel, name: e.name, dir: s.isDirectory(), size: s.size, mtime: s.mtimeMs });
      } catch {
        /* 坏链接 */
      }
    }
    return out.sort((x, y) => Number(y.dir) - Number(x.dir) || x.name.localeCompare(y.name));
  }

  function readText(rel: string) {
    const n = norm(rel);
    if (!n) throw err(400, '缺少路径');
    must(n);
    const file = abs(n);
    const stat = fs.statSync(file);
    if (stat.size > MAX_READ_TEXT_BYTES) throw err(413, '文本文件超过 4 MiB：' + n);
    const buf = fs.readFileSync(file);
    return {
      path: n,
      text: buf.toString('utf8'),
      mtime: stat.mtimeMs,
      hash: hashOf(buf),
    };
  }

  // ── 写 ──

  function undoIdentity(rel: string) {
    const id = fileIdentity(abs(rel));
    if (!id) throw err(409, '无法记录目标文件身份：' + rel, { failedPaths: [rel] });
    return id;
  }

  function mkdir(rel: string, { actor = 'human' }: ActorOptions = {}) {
    const n = norm(rel);
    if (!n) throw err(400, '缺少路径');
    mustNot(n);
    fs.mkdirSync(abs(n), { recursive: true });
    store.journal({ actor, op: 'fs.mkdir', target: n });
    return {
      path: n,
      undo: { op: 'remove' as const, path: n, purge: true, identity: undoIdentity(n) },
    };
  }

  function createFile(rel: string, text = '', { actor = 'human' }: ActorOptions = {}) {
    const n = norm(rel);
    if (!n) throw err(400, '缺少路径');
    mustNot(n);
    fs.mkdirSync(path.dirname(abs(n)), { recursive: true });
    atomicWrite(abs(n), String(text));
    store.journal({ actor, op: 'fs.create', target: n });
    return {
      path: n,
      ...statOf(n),
      undo: { op: 'remove' as const, path: n, purge: true, identity: undoIdentity(n) },
    };
  }
  function createBinary(rel: string, data: Buffer, { actor = 'human' }: ActorOptions = {}) {
    const n = norm(rel);
    if (!n || !Buffer.isBuffer(data) || data.length > 128 * 1024 * 1024)
      throw err(400, '二进制文件无效或超过 128 MiB');
    const file = abs(n);
    safePath(path.dirname(file), true);
    safePath(file);
    mustNot(n);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const fd = fs.openSync(file, 'wx');
    try {
      fs.writeFileSync(fd, data);
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    store.journal({ actor, op: 'fs.create', target: n });
    return {
      path: n,
      ...statOf(n),
      undo: { op: 'remove' as const, path: n, purge: true, identity: undoIdentity(n) },
    };
  }

  /**
   * 写文本。base = 客户端开始编辑时看到的 { mtime, hash }；文件之后被改过：
   *   onConflict 'fail'（默认）→ 409；'copy' → 另存为「名字 (副本).ext」。
   */
  function writeText(
    rel: string,
    text: string,
    { base, onConflict = 'fail', actor = 'human' }: WriteTextOptions = {},
  ) {
    const n = norm(rel);
    if (!n) throw err(400, '缺少路径');
    must(n);
    if (base) {
      const cur = readText(n);
      const same =
        (base.hash ? base.hash === cur.hash : true) &&
        (base.mtime ? Math.round(base.mtime) === Math.round(cur.mtime) : true);
      if (!same) {
        if (onConflict === 'copy')
          return { ...createFile(copyName(n), text, { actor }), conflict: true };
        throw err(409, `文件在你编辑期间被改过了：${n}`, {
          current: { mtime: cur.mtime, hash: cur.hash },
          failedPaths: [n],
        });
      }
    }
    const before = fs.readFileSync(abs(n), 'utf8');
    atomicWrite(abs(n), String(text));
    store.journal({
      actor,
      op: 'fs.write',
      target: n,
      before: { hash: hashOf(before) },
      after: { hash: hashOf(String(text)) },
    });
    const hash = hashOf(String(text));
    return {
      path: n,
      mtime: fs.statSync(abs(n)).mtimeMs,
      hash,
      undo: {
        op: 'write' as const,
        path: n,
        text: before,
        base: { hash },
        identity: undoIdentity(n),
      },
    };
  }

  function copyName(n: string) {
    const ext = path.posix.extname(n),
      stem = n.slice(0, n.length - ext.length);
    for (let i = 1; ; i++) {
      const c = `${stem} (副本${i > 1 ? ' ' + i : ''})${ext}`;
      if (!exists(c)) return c;
    }
  }

  /** 移动到新路径（改名也走这里）。文件夹连同内容一起；绑定跟着改。 */
  function move(from: string, to: string, { actor = 'human' }: ActorOptions = {}) {
    const a = norm(from),
      b = norm(to);
    if (!a || !b) throw err(400, '缺少路径');
    if (a === b) return { path: b, rebound: 0, undo: null };
    if (b.startsWith(a + '/')) throw err(400, '不能把文件夹移进它自己里面');
    must(a);
    mustNot(b);
    fs.mkdirSync(path.dirname(abs(b)), { recursive: true });
    renameOrCopy(abs(a), abs(b));
    const identity = undoIdentity(b);
    const rebound = store.rebind(a, b, { actor });
    store.journal({ actor, op: 'fs.move', target: a, before: a, after: b });
    return { path: b, rebound, undo: { op: 'move' as const, from: b, to: a, identity } };
  }

  /** 改名：只改最后一段。 */
  function rename(rel: string, name: string, { actor = 'human' }: ActorOptions = {}) {
    const n = norm(rel);
    if (typeof name !== 'string' || !name || BAD_NAME.test(name))
      throw err(400, `名字不合法：${String(name)}`);
    const parent = path.posix.dirname(n);
    return move(n, parent === '.' ? name : `${parent}/${name}`, { actor });
  }

  function copy(from: string, to?: string, { actor = 'human' }: ActorOptions = {}) {
    if (to !== undefined && typeof to !== 'string') throw err(400, '目标路径必须是字符串');
    const a = norm(from),
      b = norm(to || copyName(a));
    must(a);
    mustNot(b);
    fs.mkdirSync(path.dirname(abs(b)), { recursive: true });
    fs.cpSync(abs(a), abs(b), { recursive: true, preserveTimestamps: true });
    store.journal({ actor, op: 'fs.copy', target: a, after: b });
    return {
      path: b,
      undo: {
        op: 'remove' as const,
        path: b,
        purge: true,
        identity: undoIdentity(b),
        ...(fs.lstatSync(abs(b)).isDirectory() ? { treeHash: directoryManifestHash(abs(b)) } : {}),
      },
    };
  }

  const trash = createTrash(store, abs, trashHook);
  trash.recover();

  function remove(
    rel: string,
    {
      actor = 'human',
      purge = false,
      expectedIdentity,
      treeHash,
    }: ActorOptions & { purge?: boolean; expectedIdentity?: string; treeHash?: string } = {},
  ) {
    if (typeof purge !== 'boolean') throw err(400, 'purge 必须是布尔值');
    const n = norm(rel);
    if (!n) throw err(400, '不能删除工作区根');
    return trash.removeFile(n, actor, purge, expectedIdentity, treeHash);
  }

  function restore(id: string, { actor = 'human', to }: RestoreOptions = {}) {
    validateTrashId(id);
    if (to !== undefined && typeof to !== 'string') throw err(400, '目标路径必须是字符串');
    return trash.restore(id, actor);
  }

  function purgeTrash(id?: string, { actor = 'human' }: ActorOptions = {}) {
    if (id !== undefined) validateTrashId(id);
    return trash.purge(id, actor);
  }

  /** 执行一个 undo 描述（客户端撤销时发回来）。 */
  function apply(undo: FileUndo | null | undefined, { actor = 'human' }: ActorOptions = {}) {
    validateFsOpItem(undo, 'undo');
    if (!undo) throw err(400, '缺少 undo');
    if (undo.op === 'write' || undo.op === 'move' || undo.op === 'remove') {
      const rel = undo.op === 'move' ? undo.from : undo.path;
      if (typeof undo.identity !== 'string' || !undo.identity.trim()) {
        throw undoIdentityConflict(rel);
      }
    }
    switch (undo.op) {
      case 'voice-revision': {
        const state = store.root;
        const { files, direction } = readVoiceReceipt(state, undo.id);
        const result = commitVoiceRevision(dir, state, files, direction);
        for (const file of files) store.journal({ actor, op: 'fs.write', target: file.path });
        return { path: files[0].path, files: files.map((file) => file.path), undo: result.undo };
      }
      case 'write': {
        const rel = undo.path ?? '';
        assertUndoIdentity(abs(rel), rel, undo.identity);
        if (readText(rel).hash !== undo.base.hash) throw undoIdentityConflict(rel);
        const text = undo.text ?? '';
        return writeText(rel, text, { actor, base: undo.base });
      }
      case 'move':
        assertUndoIdentity(abs(undo.from), undo.from, undo.identity);
        return move(undo.from ?? '', undo.to ?? '', { actor });
      case 'remove':
        return remove(undo.path ?? '', {
          actor,
          purge: undo.purge,
          expectedIdentity: undo.identity,
          treeHash: undo.treeHash,
        });
      case 'restore':
        return restore(undo.trash ?? '', { actor });
      default:
        throw err(400, `不认识的 undo：${String((undo as { op?: unknown }).op)}`);
    }
  }

  function renameOrCopy(src: string, dst: string) {
    if (fs.lstatSync(src).isFile()) {
      try {
        try {
          fs.linkSync(src, dst);
        } catch (error) {
          if (errorCode(error) !== 'EXDEV') throw error;
          fs.copyFileSync(src, dst, fs.constants.COPYFILE_EXCL);
        }
      } catch (error) {
        if (errorCode(error) === 'EEXIST') throw err(409, '目标路径已存在：' + dst);
        throw error;
      }
      const created = fs.lstatSync(dst, { bigint: true });
      try {
        fs.unlinkSync(src);
      } catch (error) {
        const current = fs.lstatSync(dst, { bigint: true, throwIfNoEntry: false });
        if (current?.dev === created.dev && current.ino === created.ino) fs.unlinkSync(dst);
        throw error;
      }
      return;
    }
    try {
      fs.renameSync(src, dst);
    } catch (e: unknown) {
      if (errorCode(e) !== 'EXDEV') throw e; // 跨盘：复制再删
      fs.cpSync(src, dst, { recursive: true, preserveTimestamps: true });
      fs.rmSync(src, { recursive: true, force: true });
      log(`跨文件系统移动：${src} → ${dst}`);
    }
  }

  function mutation<A extends unknown[], R>(fn: (...args: A) => R) {
    return (...args: A): R => store.withCanvasTransaction(() => fn(...args));
  }

  return {
    norm,
    abs,
    exists,
    statOf,
    list,
    readText,
    mkdir: mutation(mkdir),
    createFile: mutation(createFile),
    createBinary: mutation(createBinary),
    writeText: mutation(writeText),
    move: mutation(move),
    rename: mutation(rename),
    copy: mutation(copy),
    remove: mutation(remove),
    listTrash: trash.list,
    transaction: trash.transaction,
    saveCanvasRemoval: trash.saveCanvas,
    restore: mutation(restore),
    purgeTrash: mutation(purgeTrash),
    apply: mutation(apply),
  };
}
export type ProjectFs = ReturnType<typeof createFs>;
