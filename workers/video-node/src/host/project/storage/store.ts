import { recoverPendingTrash } from './trash-meta.ts';
import { resolveDataDir } from './data-dir.ts';
import {
  lookupWorkspaceEntry,
  resolveWorkspaceEntry,
  sameWorkspaceBinding,
  withWorkspacePublication,
  type WorkspaceIndexEntry,
} from './workspace-storage.ts';
// v3 落盘：工作区状态目录/ 下按实体拆文件，每个文件 { version: 3, rev, ...数据 }。
// - 写入一律 临时文件 + 原子 rename；写前比对 rev（调用方传 baseRev）和 mtime（防止别的进程绕过本进程写过）
// - 跨文件操作不是原子的：靠「写入顺序 + 加载修复」兜底
//     删除：先删引用方（refs / groups.members），最后删 canvas 里的节点
//     新建：先写 canvas 节点，再写引用它的条目
//     加载：指向不存在节点的 ref / member / comment / edge 直接清掉并记 journal
// - journal.jsonl：追加写的改动记录 { at, actor, op, target?, before?, after? }，按大小滚动
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { REF_STATUS, REF_CATEGORIES, categoryOf } from '../../shared/refs.ts';
import { pruneComments, liftComment } from '../model/annotations.ts';
import { errorMessage } from '../../adapter/errors.ts';
import type {
  CanvasData,
  CanvasNode,
  CanvasNodeInput,
  CanvasReference,
  JournalEntry,
  JournalReadOptions,
  JournalRecord,
  RepairOptions,
  StoreDataMap,
  StoreFileName,
  StoreUpdateOptions,
  StoreWriteOptions,
} from './types.ts';

export const VERSION = 3;
export const VW_DIR = '.vw';
const JOURNAL = 'journal.jsonl';
const JOURNAL_MAX = 5 * 1024 * 1024; // 5 MB 一份
const JOURNAL_KEEP = 3; // 留最近 3 份（journal.jsonl + .1 + .2）

/** 每个文件的默认内容（不含 version / rev）。 */
export const SHAPES: { [K in StoreFileName]: () => StoreDataMap[K] } = {
  canvas: () => ({ nodes: [], edges: [], comments: [] }),
  refs: () => ({ refs: [] }),
  groups: () => ({ groups: [] }),
  plan: () => ({ plan: { updatedAt: 0, steps: [] } }),
  products: () => ({ products: [] }),
  settings: () => ({}),
  gen: () => ({ jobs: [], assets: [] }), // M7④ 生成任务与导入素材的记录（提示词、输入、取件去向），见 v3/generation.mjs
};
export const FILES = Object.keys(SHAPES) as StoreFileName[];

export const err = (status: number, msg: string, extra: Record<string, unknown> = {}) =>
  Object.assign(new Error(msg), { status, ...extra });
export const uid = (prefix: string) => `${prefix}_${crypto.randomBytes(4).toString('hex')}`;

const pause = (ms: number) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
const errno = (error: unknown) => (error as NodeJS.ErrnoException)?.code;

function retryTransientFs<T>(read: () => T): T {
  for (let attempt = 0; ; attempt++) {
    try {
      return read();
    } catch (error) {
      if (attempt >= 3 || !['EPERM', 'EACCES', 'EBUSY'].includes(errno(error) ?? '')) throw error;
      pause(10 << attempt);
    }
  }
}

function inspectLock(file: string) {
  try {
    const stat = fs.lstatSync(file);
    if (!stat.isFile()) throw err(409, '写锁不是普通文件：' + file);
    const raw = fs.readFileSync(file, 'utf8');
    let owner;
    try {
      owner = JSON.parse(raw);
    } catch {
      /* A legacy lock can be empty. */
    }
    return { raw, mtime: stat.mtimeMs, owner };
  } catch (error) {
    if (errno(error) !== 'ENOENT') throw error;
    return undefined;
  }
}

// Use the kernel's start time so two live observations of the same PID can be
// distinguished across PID reuse. Only this process's value is safe to cache
// indefinitely; other live PIDs are cached briefly to avoid spawning helper
// processes on every lock-poll iteration under burst contention.
let ownProcessStart: string | undefined;
const observedProcessStarts = new Map<number, { start: string; at: number }>();

function processStart(pid: number): string {
  if (pid === process.pid && ownProcessStart) return ownProcessStart;
  if (pid !== process.pid) {
    const cached = observedProcessStarts.get(pid);
    if (cached && Date.now() - cached.at < 500) return cached.start;
  }
  let start: string;
  if (process.platform === 'linux') {
    const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
    // comm is parenthesized and can itself contain spaces and parentheses.
    const ticks = stat.slice(stat.lastIndexOf(')') + 2).split(' ')[19];
    if (!/^\d+$/.test(ticks)) throw new Error('Invalid process start time');
    start = fs.readFileSync('/proc/sys/kernel/random/boot_id', 'utf8').trim() + '/' + ticks;
  } else if (process.platform === 'win32') {
    const powershell = path.join(
      process.env.SystemRoot!,
      'System32/WindowsPowerShell/v1.0/powershell.exe',
    );
    start = execFileSync(
      powershell,
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `[Diagnostics.Process]::GetProcessById(${pid}).StartTime.ToUniversalTime().Ticks`,
      ],
      { encoding: 'utf8', windowsHide: true, timeout: 5000, stdio: ['ignore', 'pipe', 'ignore'] },
    ).trim();
    if (!/^[1-9]\d+$/.test(start)) throw new Error('Invalid process start time');
  } else {
    start = execFileSync('/bin/ps', ['-o', 'lstart=', '-p', String(pid)], {
      encoding: 'utf8',
      env: { ...process.env, LC_ALL: 'C', TZ: 'UTC' },
      timeout: 5000,
    }).trim();
    if (!start) throw new Error('Missing process start time');
  }
  if (pid === process.pid) ownProcessStart = start;
  else {
    const now = Date.now();
    if (observedProcessStarts.size >= 256) {
      for (const [id, observation] of observedProcessStarts)
        if (now - observation.at >= 500) observedProcessStarts.delete(id);
      if (observedProcessStarts.size >= 256)
        observedProcessStarts.delete(observedProcessStarts.keys().next().value!);
    }
    observedProcessStarts.set(pid, { start, at: now });
  }
  return start;
}

type ImmediateLockPolicy = { staleMs: number; corruptMs: number };

function staleLock(
  lock: NonNullable<ReturnType<typeof inspectLock>>,
  waitedMs: number,
  policy?: ImmediateLockPolicy,
) {
  const pid = lock.owner?.pid;
  const at = lock.owner?.at ?? lock.owner?.createdAt;
  const lockAgeMs = Date.now() - (Number.isFinite(at) ? at : lock.mtime);
  const validPid = Number.isSafeInteger(pid) && pid > 0 && pid <= 0x7fffffff;
  if (validPid) {
    try {
      process.kill(pid, 0);
    } catch (error) {
      if (errno(error) === 'ESRCH') return true;
      if (!policy) return false;
    }
  }
  if (policy) {
    const valid =
      validPid && typeof lock.owner.token === 'string' && lock.owner.token && Number.isFinite(at);
    return valid ? lockAgeMs > policy.staleMs : Date.now() - lock.mtime > policy.corruptMs;
  }
  if (validPid) {
    if (typeof lock.owner.processStart !== 'string') return false;
    // On Windows/macOS, inspecting another live PID spawns a helper subprocess.
    // Defer checking short-lived fresh locks for ~100ms so normal 2-10ms critical
    // sections hand off cleanly without blocking contenders in subprocess spawns.
    if (process.platform !== 'linux' && pid !== process.pid && waitedMs < 100 && lockAgeMs <= 200) {
      return false;
    }
    try {
      return processStart(pid) !== lock.owner.processStart;
    } catch {
      // Permissions or a transient process lookup failure cannot authorize stealing a lock.
      return false;
    }
  }
  return lockAgeMs > 300_000;
}

function retire(
  file: string,
  seen: NonNullable<ReturnType<typeof inspectLock>>,
  busy: () => Error,
  policy?: ImmediateLockPolicy,
) {
  const key = crypto
    .createHash('sha256')
    .update(JSON.stringify([file, seen.raw, seen.mtime]))
    .digest('hex');
  // A crashed reclaimer leaves an ordinary reclaimable lock, specific to this generation.
  const release = acquireFileLock(path.join(path.dirname(file), '.recover-' + key), busy, policy);
  try {
    const current = inspectLock(file);
    if (current?.raw === seen.raw && current.mtime === seen.mtime) fs.unlinkSync(file);
  } finally {
    release();
  }
}

/** Serialize local project and library mutations, including concurrent recovery of the same abandoned lock. */
export function acquireFileLock(
  file: string,
  busy: () => Error,
  immediate?: ImmediateLockPolicy,
): (() => void) & { assertOwned(): void } {
  const token = crypto.randomUUID();
  const start = immediate ? undefined : processStart(process.pid);
  const startedAt = Date.now();
  const deadline = startedAt + 2500;
  for (let attempt = 0; ; attempt++) {
    let fd: number;
    try {
      // Windows may report a sharing violation while the previous owner unlinks its lock.
      const claim = () => fs.openSync(file, 'wx', 0o600);
      fd = process.platform === 'win32' ? retryTransientFs(claim) : claim();
    } catch (error) {
      if (errno(error) !== 'EEXIST') throw error;
      if (immediate && attempt > 0) throw busy();
      const seen =
        process.platform === 'win32'
          ? retryTransientFs(() => inspectLock(file))
          : inspectLock(file);
      if (seen && staleLock(seen, Date.now() - startedAt, immediate)) {
        // Only one contender may remove this generation. The generation-specific name
        // also prevents an old recovery attempt from blocking retirement of a newer lock.
        retire(file, seen, busy, immediate);
        continue;
      }
      if ((immediate && seen) || Date.now() >= deadline) throw busy();
      if (seen) pause(15);
      continue;
    }
    const at = Date.now();
    try {
      fs.writeFileSync(
        fd,
        JSON.stringify({ pid: process.pid, processStart: start, token, at, createdAt: at }),
      );
    } catch (error) {
      fs.unlinkSync(file);
      throw error;
    } finally {
      fs.closeSync(fd);
    }
    const owned = () => inspectLock(file)?.owner?.token === token;
    return Object.assign(
      () => {
        if (owned()) {
          retryTransientFs(() => {
            try {
              fs.unlinkSync(file);
            } catch (error) {
              if (errno(error) !== 'ENOENT') throw error;
            }
          });
        }
      },
      {
        assertOwned() {
          if (!owned()) throw busy();
        },
      },
    );
  }
}

/** Deterministic machine-local lockfile path for a workspace file (keeps workspace root pure). */
export function targetLockPath(targetPath: string, dataDir?: string): string {
  const resolved = path.resolve(targetPath);
  const keySource =
    process.platform === 'win32' || process.platform === 'darwin'
      ? resolved.toLowerCase()
      : resolved;
  const digest = crypto.createHash('sha256').update(keySource).digest('hex');
  return path.join(resolveDataDir(dataDir), 'locks', `${digest}.lock`);
}

/**
 * Serializes read-verify-atomicWrite mutations for a target file under `acquireFileLock`.
 * The lockfile is placed under the machine data dir (`resolveDataDir`) so no hidden lock files
 * are ever left inside the user workspace.
 */
export function withTargetFileLock<T>(
  targetPath: string,
  busy: () => Error,
  fn: (assertOwned: () => void) => T,
  dataDir?: string,
): T {
  const lockFile = targetLockPath(targetPath, dataDir);
  fs.mkdirSync(path.dirname(lockFile), { recursive: true });
  const release = retryTransientFs(() => acquireFileLock(lockFile, busy));
  try {
    return fn(release.assertOwned);
  } finally {
    release();
  }
}

/** 原子写：同目录临时文件 + rename（同一文件系统上 rename 是原子的）。 */
export function atomicWrite(
  abs: string,
  data: string | Buffer,
  verify?: () => void,
  flush = false,
) {
  const tmp = path.join(
    path.dirname(abs),
    `.${path.basename(abs)}.${process.pid}.${crypto.randomBytes(3).toString('hex')}.tmp`,
  );
  // 先独占临时文件，写入失败也清理，避免多文件回滚留下半份正文。
  const fd = fs.openSync(tmp, 'wx');
  let closed = false;
  try {
    fs.writeFileSync(fd, data);
    if (flush) fs.fsyncSync(fd);
    fs.closeSync(fd);
    closed = true;
    const publish = () => {
      verify?.();
      fs.renameSync(tmp, abs);
    };
    if (process.platform === 'win32') retryTransientFs(publish);
    else publish();
  } catch (e: unknown) {
    if (!closed) {
      try {
        fs.closeSync(fd);
      } catch {
        /* 清理不覆盖原始写入错误 */
      }
    }
    try {
      fs.unlinkSync(tmp);
    } catch {
      /* 清理不覆盖原始写入错误 */
    }
    throw e;
  }
}

/**
 * 往 工作区状态目录/journal.jsonl 追加一条改动记录（超过 JOURNAL_MAX 先滚动）。
 * 不经过 store 的模块（例如项目级节点包开关 v3/packs.mjs）也用它，保证 journal 是同一份。
 */
export function writeJournal(
  root: string,
  entry: JournalEntry,
  {
    log = (_message: string) => {},
    verify,
  }: { log?: (message: string) => void; verify?: () => void } = {},
) {
  try {
    fs.mkdirSync(root, { recursive: true });
    const abs = path.join(root, JOURNAL);
    const lock = acquireFileLock(path.join(root, '.journal.lock'), () =>
      err(409, 'journal 正在更新'),
    );
    try {
      verify?.();
      const st = fs.statSync(abs, { throwIfNoEntry: false });
      if (st && st.size > JOURNAL_MAX) rotateJournal(abs);
      lock.assertOwned();
      verify?.();
      fs.appendFileSync(abs, JSON.stringify({ at: Date.now(), ...entry }) + '\n');
    } finally {
      lock();
    }
  } catch (error) {
    log(`journal 写失败：${errorMessage(error)}`);
    throw error;
  }
}

function rotateJournal(abs: string) {
  for (let i = JOURNAL_KEEP - 1; i >= 1; i--) {
    const from = i === 1 ? abs : `${abs}.${i - 1}`;
    try {
      retryTransientFs(() => fs.renameSync(from, `${abs}.${i}`));
    } catch (error) {
      if (errno(error) !== 'ENOENT') throw error;
    }
  }
}

/**
 * 一个工作区的 v3 数据。
 * 进程内缓存每个文件的 { rev, mtimeMs, data }；mtime 和缓存对不上就重读（别的进程 / 手工改过）。
 */
interface LoadedStoreEntry<K extends StoreFileName> {
  rev: number;
  mtimeMs: number | null;
  data: StoreDataMap[K];
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === 'object' && !Array.isArray(value);

export function openStore(
  dir: string,
  {
    log = (_message: string) => {},
    dataDir,
    verifyBinding,
    stateDir,
  }: {
    log?: (message: string) => void;
    dataDir?: string;
    stateDir?: string;
    verifyBinding?: () => void;
  } = {},
) {
  const machineRoot = resolveDataDir(dataDir);
  const preferredId = 'ws_' + crypto.randomBytes(6).toString('hex');
  const statePath = (id: string) => path.join(machineRoot, 'workspaces', id);
  // A handed-in state directory pins the caller to the current generation even before the first read.
  let binding = lookupWorkspaceEntry(dir, machineRoot);
  const stale = () =>
    err(409, '工作区已重新关联，请重新打开项目', { code: 'WORKSPACE_BINDING_STALE' });
  if (stateDir && (!binding || statePath(binding.workspaceId) !== stateDir)) throw stale();
  const lookup = () => {
    verifyBinding?.();
    const current = lookupWorkspaceEntry(dir, machineRoot);
    if (binding && !sameWorkspaceBinding(binding, current)) throw stale();
    binding ??= current;
    return binding ? statePath(binding.workspaceId) : null;
  };
  let publicationOwner: (() => void) | undefined;
  const ensure = () => {
    const existing = lookup();
    if (existing) return existing;
    binding = resolveWorkspaceEntry(dir, machineRoot, preferredId);
    return statePath(binding.workspaceId);
  };
  return createStore(
    dir,
    lookup,
    ensure,
    log,
    () => lookup() ?? statePath(preferredId),
    () => {
      publicationOwner?.();
      lookup();
    },
    <T>(work: () => T): T => {
      const state = ensure();
      return withWorkspacePublication(machineRoot, path.basename(state), (assertOwned) => {
        const previous = publicationOwner;
        publicationOwner = assertOwned;
        try {
          lookup();
          return work();
        } finally {
          publicationOwner = previous;
        }
      });
    },
  );
}

/** The caller supplies an authorized isolation task root, outside the user workspace index. */
export function openTaskStore(dir: string) {
  return createStore(
    dir,
    () => dir,
    () => {
      fs.mkdirSync(dir, { recursive: true });
      return dir;
    },
    () => {},
  );
}

export interface StagedCanvasFile {
  name: 'canvas' | 'refs' | 'groups';
  baseRev: number;
  baseData?: StoreDataMap['canvas' | 'refs' | 'groups']; // Absent on pre-migration intents.
  rev: number;
  data: StoreDataMap['canvas' | 'refs' | 'groups'];
}

function createStore(
  dir: string,
  lookupRoot: () => string | null,
  ensureRoot: () => string,
  log: (message: string) => void,
  rootPath = ensureRoot,
  verifyBinding?: () => void,
  withPublication: <T>(work: () => T) => T = (work) => work(),
) {
  const cache = new Map<StoreFileName, LoadedStoreEntry<StoreFileName>>();
  let canvasStage: { files: Map<StoreFileName, StagedCanvasFile>; journal: JournalEntry[] } | null =
    null;

  function stageCanvasWrites<T>(work: () => T) {
    if (!canvasLocks.size || canvasStage) throw err(500, '画布事务未正确取得锁');
    const stage = {
      files: new Map<StoreFileName, StagedCanvasFile>(),
      journal: [] as JournalEntry[],
    };
    for (const name of ['canvas', 'refs', 'groups'] as const) load(name, true);
    canvasStage = stage;
    try {
      return { result: work(), files: [...stage.files.values()], journal: stage.journal };
    } finally {
      canvasStage = null;
    }
  }

  function publishCanvasWrites(files: StagedCanvasFile[]) {
    assertWriteOwnership();
    for (const file of files) {
      if (!['canvas', 'refs', 'groups'].includes(file.name) || !canvasLocks.has(file.name))
        throw err(409, '画布提交记录无效');
      const current = load(file.name, true);
      const body = JSON.stringify({ ...file.data, version: VERSION, rev: file.rev }, null, 1);
      if (current.rev === file.rev && JSON.stringify(current.data) === JSON.stringify(file.data))
        continue;
      if (current.rev !== file.baseRev) throw err(409, file.name + ' 已在事务外更新');
      atomicWrite(path.join(ensureRoot(), file.name + '.json'), body, assertWriteOwnership);
      cache.delete(file.name);
    }
  }

  const mtimeOf = (abs: string) => {
    try {
      return retryTransientFs(() => fs.statSync(abs).mtimeMs);
    } catch (error) {
      if (errno(error) === 'ENOENT') return null;
      throw error;
    }
  };

  function load<K extends StoreFileName>(name: K, fresh = false): LoadedStoreEntry<K> {
    if (!Object.hasOwn(SHAPES, name)) throw err(400, '未知数据文件：' + name);
    const staged = canvasStage?.files.get(name);
    if (staged) return { rev: staged.rev, data: staged.data as StoreDataMap[K], mtimeMs: null };
    const root = lookupRoot();
    const abs = root && path.join(root, name + '.json');
    const mtimeMs = abs ? mtimeOf(abs) : null;
    const hit = cache.get(name) as LoadedStoreEntry<K> | undefined;
    if (hit && !fresh && hit.mtimeMs === mtimeMs) return hit;
    let data = SHAPES[name]();
    let rev = 0;
    if (abs && mtimeMs !== null) {
      const raw = retryTransientFs(() => fs.readFileSync(abs, 'utf8'));
      let record: unknown;
      try {
        record = JSON.parse(raw);
      } catch {
        throw err(409, name + '.json 损坏，已阻止覆盖原文件', { code: 'STORE_READ_ONLY' });
      }
      // The original v1 canvas has no revision. Preserve its actual nodes and metadata on upgrade.
      const legacyCanvas =
        isRecord(record) &&
        name === 'canvas' &&
        record.version === 1 &&
        Array.isArray(record.nodes) &&
        Array.isArray(record.edges) &&
        Array.isArray(record.comments);
      if (!isRecord(record) || (!legacyCanvas && record.version !== VERSION))
        throw err(409, name + '.json 版本不兼容，已阻止覆盖原文件', { code: 'STORE_READ_ONLY' });
      const revision = record.rev === undefined ? 0 : record.rev;
      if (typeof revision !== 'number' || !Number.isSafeInteger(revision) || revision < 0)
        throw err(409, name + '.json 修订无效，已阻止覆盖原文件', { code: 'STORE_READ_ONLY' });
      rev = revision;
      data = { ...data, ...strip(record) };
    }
    const entry = { rev, mtimeMs, data };
    if (!fresh) cache.set(name, entry);
    return entry;
  }
  const strip = (j: Record<string, unknown>) => {
    const { version: _version, rev: _rev, ...rest } = j;
    return rest;
  };

  /** 读：返回 { rev, data }（data 是拷贝，改了不影响缓存）。 */
  function read<K extends StoreFileName>(
    name: K,
  ): { rev: number; data: StoreDataMap[K]; diagnostic?: string } {
    try {
      const e = load(name);
      return { rev: e.rev, data: structuredClone(e.data) };
    } catch (error) {
      if (errno(error) !== 'STORE_READ_ONLY') throw error;
      const diagnostic = errorMessage(error);
      log(diagnostic);
      const previous = cache.get(name) as LoadedStoreEntry<K> | undefined;
      return {
        rev: previous?.rev ?? 0,
        data: structuredClone(previous?.data ?? SHAPES[name]()),
        diagnostic,
      };
    }
  }

  /**
   * 写整份数据。baseRev 给了就必须等于当前 rev，否则 409（调用方读到的是旧数据）。
   * 写前再看一次 mtime：缓存之后有人绕过本进程改过文件，同样 409。
   */
  function writeLocked<K extends StoreFileName>(
    name: K,
    data: StoreDataMap[K],
    cur: LoadedStoreEntry<K>,
    { baseRev, actor = 'system', op = `write:${name}`, journal: j = true }: StoreWriteOptions = {},
  ) {
    if (baseRev !== undefined && baseRev !== cur.rev)
      throw err(409, `${name} 已被改过（当前 rev ${cur.rev}，你基于 ${baseRev}）`, {
        rev: cur.rev,
      });
    if (canvasStage && (name === 'canvas' || name === 'groups' || name === 'refs')) {
      const previous = canvasStage.files.get(name);
      const rev = cur.rev + 1;
      canvasStage.files.set(name, {
        name,
        rev,
        baseRev: previous?.baseRev ?? cur.rev,
        baseData: previous?.baseData ?? (structuredClone(cur.data) as StagedCanvasFile['data']),
        data: structuredClone(data) as StagedCanvasFile['data'],
      });
      if (j) journal({ actor, op, target: name, rev });
      return { rev };
    }
    const abs = path.join(ensureRoot(), name + '.json');
    if (mtimeOf(abs) !== cur.mtimeMs) {
      cache.delete(name);
      throw err(409, `${name}.json 在磁盘上被别处改过，请重读`);
    }
    const rev = cur.rev + 1;
    atomicWrite(
      abs,
      JSON.stringify({ ...data, version: VERSION, rev }, null, 1),
      assertWriteOwnership,
    );
    cache.set(name, {
      rev,
      mtimeMs: mtimeOf(abs),
      data: structuredClone(data),
    } as LoadedStoreEntry<StoreFileName>);
    if (j) journal({ actor, op, target: name, rev });
    return { rev };
  }

  // Compound canvas edits use the same locks as ordinary single-file writers.
  const locks = new Map<StoreFileName, ReturnType<typeof acquireFileLock>>();
  const canvasLocks = new Set<StoreFileName>();
  function assertWriteOwnership() {
    verifyBinding?.();
    for (const lock of locks.values()) lock.assertOwned();
  }
  function withCanvasTransaction<T>(work: () => T): T {
    if (canvasLocks.size) return work();
    return withPublication(() => {
      const root = ensureRoot();
      const release: Array<() => void> = [];
      try {
        for (const name of ['canvas', 'groups', 'refs'] as const) {
          const lock = acquireFileLock(path.join(root, '.' + name + '.lock'), () =>
            err(409, name + ' 正在更新'),
          );
          release.push(lock);
          locks.set(name, lock);
          canvasLocks.add(name);
        }
        recoverPendingTrash(store);
        return work();
      } finally {
        for (const name of canvasLocks) locks.delete(name);
        canvasLocks.clear();
        for (const unlock of release.reverse()) retryTransientFs(unlock);
      }
    });
  }

  function locked<K extends StoreFileName, T>(
    name: K,
    baseRev: number | undefined,
    run: (cur: LoadedStoreEntry<K>) => T,
  ): T {
    if (!Object.hasOwn(SHAPES, name)) throw err(400, '未知数据文件：' + name);
    if (!canvasLocks.size && (name === 'canvas' || name === 'refs' || name === 'groups'))
      return withCanvasTransaction(() => locked(name, baseRev, run));
    return withPublication(() => {
      const root = ensureRoot();
      const release = canvasLocks.has(name)
        ? null
        : retryTransientFs(() =>
            acquireFileLock(path.join(root, '.' + name + '.lock'), () =>
              err(409, name + ' 正在更新'),
            ),
          );
      if (release) locks.set(name, release);
      try {
        const observed = cache.get(name);
        const cur = load(name, true);
        if (
          !canvasStage?.files.has(name) &&
          baseRev !== undefined &&
          observed?.rev === baseRev &&
          observed.mtimeMs !== cur.mtimeMs
        )
          throw err(409, name + '.json 在磁盘上被别处改过，请重读');
        return run(cur);
      } finally {
        if (release) {
          locks.delete(name);
          retryTransientFs(release);
        }
      }
    });
  }

  function write<K extends StoreFileName>(
    name: K,
    data: StoreDataMap[K],
    opts: StoreWriteOptions = {},
  ) {
    return locked(name, opts.baseRev, (cur) => writeLocked(name, data, cur, opts));
  }

  /** 读-改-写：fn(data) 原地改，返回值原样带回（result）。baseRev 缺省 = 刚读到的 rev。 */
  function update<K extends StoreFileName, Result>(
    name: K,
    fn: (data: StoreDataMap[K]) => Result,
    opts: StoreUpdateOptions = {},
  ) {
    return locked(name, opts.baseRev, (cur) => {
      if (opts.baseRev !== undefined && opts.baseRev !== cur.rev)
        throw err(409, name + ' 已被改过', { rev: cur.rev });
      const data = structuredClone(cur.data);
      const result = fn(data);
      const { rev } = writeLocked(name, data, cur, opts);
      return { rev, data, result };
    });
  }

  // ── journal ──
  let lastJournalWarning = -Infinity;
  function journal(entry: JournalEntry) {
    if (canvasStage) {
      canvasStage.journal.push(entry);
      return;
    }
    try {
      writeJournal(ensureRoot(), entry, { verify: assertWriteOwnership });
    } catch (error) {
      if (Date.now() - lastJournalWarning >= 60_000) {
        lastJournalWarning = Date.now();
        try {
          log('工作区变更已提交，journal 追加失败：' + errorMessage(error));
        } catch {
          /* logging is best-effort */
        }
      }
    }
  }
  /** 读 journal：since 之后的条目（含滚动出去的旧份），可按 actor 过滤。 */
  function readJournal({
    since = 0,
    actor,
    limit = 500,
  }: JournalReadOptions = {}): JournalRecord[] {
    const root = lookupRoot();
    if (!root) return [];
    const abs = path.join(root, JOURNAL);
    const out: JournalRecord[] = [];
    limit = Math.trunc(limit);
    for (let i = 0; i < JOURNAL_KEEP && out.length < limit; i++) {
      const f = i === 0 ? abs : `${abs}.${i}`;
      let lines: string[];
      try {
        lines = fs.readFileSync(f, 'utf8').split('\n');
      } catch (error) {
        if (errno(error) !== 'ENOENT') throw error;
        continue;
      }
      for (let j = lines.length - 1; j >= 0 && out.length < limit; j--) {
        if (!lines[j]) continue;
        try {
          const e = JSON.parse(lines[j]) as JournalRecord;
          if (e.at > since && (!actor || e.actor === actor)) out.push(e);
        } catch {
          /* 半行（写到一半崩了）跳过 */
        }
      }
    }
    return out.reverse();
  }

  // ── 跨文件操作──

  /** 新建节点：先写 canvas。nodes 里没给 id 的自动补。 */
  function addNodes(
    nodes: CanvasNodeInput[],
    { actor = 'system' }: { actor?: string } = {},
  ): CanvasNode[] {
    const made = nodes.map(
      (n) =>
        ({
          role: 'reference',
          x: 0,
          y: 0,
          w: 240,
          h: 160,
          ...n,
          id: n.id || uid('n'),
        }) as CanvasNode,
    );
    for (const n of made)
      if (typeof n.asset !== 'string' || !n.asset.trim())
        throw err(400, '节点必须绑定文件（asset）');
    update(
      'canvas',
      (c) => {
        c.nodes.push(...made);
      },
      { actor, op: 'nodes.add', journal: false },
    );
    journal({ actor, op: 'nodes.add', target: made.map((n) => n.id), after: made });
    return made;
  }

  /** 删除节点：先删引用方，最后删 canvas 节点（中途崩溃最多留下「有节点没登记」，不会有悬空引用）。 */
  function removeNodes(ids: string[], { actor = 'system' }: { actor?: string } = {}): CanvasNode[] {
    const gone = new Set(ids);
    update(
      'refs',
      (r) => {
        r.refs = r.refs.filter((x) => !gone.has(x.node));
      },
      { actor, journal: false },
    );
    update(
      'groups',
      (g) => {
        for (const gr of g.groups)
          gr.members = (Array.isArray(gr.members) ? gr.members : []).filter((m) => !gone.has(m));
      },
      { actor, journal: false },
    );
    let before: CanvasNode[] = [];
    update(
      'canvas',
      (c) => {
        before = c.nodes.filter((n) => gone.has(n.id));
        c.nodes = c.nodes.filter((n) => !gone.has(n.id));
        // 删节点只断边、不级联删下游；批注摘掉指向它的那几处，一处不剩才删
        c.edges = c.edges.filter((e) => !gone.has(e.from) && !gone.has(e.to));
        c.comments = pruneComments(c.comments, gone);
      },
      { actor, journal: false },
    );
    journal({ actor, op: 'nodes.remove', target: ids, before });
    return before;
  }

  /**
   * 文件搬家后改绑定：from 是文件或文件夹（相对路径），它和它下面的所有 asset 换成 to 前缀。
   * 返回改了几个。
   */
  function rebind(from: string, to: string, { actor = 'system' }: { actor?: string } = {}) {
    const re = (p: unknown) =>
      typeof p === 'string' && p
        ? p === from
          ? to
          : p.startsWith(from + '/')
            ? to + p.slice(from.length)
            : null
        : null;
    let count = 0;
    update(
      'canvas',
      (c) => {
        for (const n of c.nodes) {
          const np = re(n.asset);
          if (np !== null) {
            n.asset = np;
            delete n.broken;
            count++;
          }
        }
      },
      { actor, journal: false },
    );
    if (count) journal({ actor, op: 'rebind', target: from, before: from, after: to, count });
    return count;
  }

  /** 把绑定在 rel（或它下面）的节点标成断链；fix = true 反过来清掉断链标记。 */
  function markBroken(
    rels: string[],
    {
      actor = 'system',
      reason = 'missing',
      fix = false,
    }: { actor?: string; reason?: string; fix?: boolean } = {},
  ) {
    if (!rels.length) return [];
    const hit = (p: unknown) =>
      typeof p === 'string' && !!p && rels.some((r) => p === r || p.startsWith(r + '/'));
    const ids: string[] = [];
    update(
      'canvas',
      (c) => {
        for (const n of c.nodes) {
          if (!hit(n.asset) || !!n.broken === !fix) continue; // 已经是目标状态
          if (fix) delete n.broken;
          else n.broken = true;
          ids.push(n.id);
        }
      },
      { actor, journal: false },
    );
    if (ids.length)
      journal({
        actor,
        op: fix ? 'unbroken' : 'broken',
        target: ids,
        after: { reason, paths: rels },
      });
    return ids;
  }

  /** 加载修复：清掉悬空引用、补齐数据（连线 id、参考字段）。返回修掉的数目（0 = 本来就一致）。 */
  function repair({ actor = 'repair', types }: RepairOptions = {}) {
    const c = read('canvas');
    const g = read('groups');
    const r = read('refs');
    const fixed = { refs: 0, members: 0, edges: 0, edgeIds: 0, comments: 0 };
    if (c.diagnostic || g.diagnostic || r.diagnostic) return { total: 0, fixed };
    const nodes = c.data.nodes;
    const nodeById = new Map<string, CanvasNode>(nodes.map((n) => [n.id, n]));
    const ids = new Set(nodeById.keys());

    // 连线补 id：M2 的数据没有 id，证据链（refs.evidence）要引用它
    let edgeIds = 0;
    const edges = c.data.edges
      .map((e) => {
        if (e.id) return e;
        edgeIds++;
        return { ...e, id: uid('e') };
      })
      .filter((e) => ids.has(e.from) && ids.has(e.to));
    fixed.edgeIds = edgeIds;
    fixed.edges = c.data.edges.length - edges.length;
    const edgeById = new Map(edges.map((e) => [e.id, e]));
    // 批注：单目标的 target 写法升级成 targets 数组；摘掉指向已不存在的节点 / 组的那些
    const groupIds = new Set((g.data.groups || []).map((g) => g.id));
    const targets = new Set([...ids, ...groupIds]);
    let upgraded = 0;
    const lifted = c.data.comments.map((x) => {
      const y = liftComment(x);
      if (y !== x) upgraded++;
      return y;
    });
    const gone = new Set(
      lifted.flatMap((x) => (x.targets || []).map((t) => t.id)).filter((id) => !targets.has(id)),
    );
    const prunedComments = pruneComments(
      lifted.filter((x) => Array.isArray(x.targets)),
      gone,
    );
    let repairedStatus = 0;
    const comments = prunedComments.map((cm) => {
      if ((cm.workerStatus as string) === 'running' || (cm.workerStatus as string) === 'starting') {
        repairedStatus++;
        return { ...cm, workerStatus: 'paused' as const };
      }
      return cm;
    });
    // 升级的 + 整条删掉的 + 摘掉了几处的 + 重启修复状态
    fixed.comments =
      upgraded +
      (lifted.length - prunedComments.length) +
      prunedComments.filter((x) => !lifted.includes(x)).length +
      repairedStatus;
    if (fixed.edges || fixed.edgeIds || fixed.comments)
      write(
        'canvas',
        { ...c.data, nodes, edges, comments },
        { baseRev: c.rev, actor, journal: false },
      );

    // 参考：只留画布上的参考角色节点；字段归到三态 / 四类；证据只留这个节点出发的真实连线。
    // 同一节点有多条记录时取「更确定」的状态（已确认 > 已排除 > 候选），缺的字段从另一条补；
    // 引用连线的上游没有登记就补候选——M2 工作区第一次打开、canvas / refs 写入中断都能自愈。
    const catIds = new Set(REF_CATEGORIES);
    const refEdgesOf = new Map<string, string[]>();
    for (const e of edges) {
      if (e.kind !== 'reference' || !e.id) continue;
      let list = refEdgesOf.get(e.from);
      if (!list) {
        list = [];
        refEdgesOf.set(e.from, list);
      }
      list.push(e.id);
    }
    const RANK: Record<string, number> = { candidate: 0, excluded: 1, confirmed: 2 };
    const seen = new Map<string, CanvasReference>();
    let refFix = 0;
    const norm = (raw: CanvasReference): CanvasReference => {
      const validCat = !!raw.category && catIds.has(raw.category);
      const status = raw.status && REF_STATUS.includes(raw.status) ? raw.status : 'candidate';
      const category = validCat && raw.category ? raw.category : 'other';
      const next: CanvasReference = { node: raw.node, status, category };
      const p = raw.purpose !== undefined ? String(raw.purpose).trim().slice(0, 160) : '';
      if (p) next.purpose = p;
      if (raw.provenance === 'ref-apply' || raw.provenance === 'manual')
        next.provenance = raw.provenance;
      const ev = [
        ...new Set([
          ...(Array.isArray(raw.evidence) ? raw.evidence : []),
          ...(refEdgesOf.get(raw.node) || []),
        ]),
      ].filter((id) => edgeById.get(id)?.from === raw.node);
      if (ev.length) next.evidence = ev;
      // 分类「其它」才谈得上待确认；原先分类无效被归到 other 的也算（来源不明）
      if (category === 'other' && (raw.categoryUncertain === true || !validCat))
        next.categoryUncertain = true;
      return next;
    };
    for (const raw of Array.isArray(r.data.refs) ? r.data.refs : []) {
      const n = nodeById.get(raw.node);
      if (!n || n.role === 'product') {
        refFix++;
        continue;
      }
      const next = norm(raw);
      if (JSON.stringify(next) !== JSON.stringify(raw)) {
        refFix++;
      }
      const prev = seen.get(next.node);
      if (!prev) {
        seen.set(next.node, next);
        continue;
      }
      const nextRank = next.status ? (RANK[next.status] ?? 0) : 0;
      const prevRank = prev.status ? (RANK[prev.status] ?? 0) : 0;
      const win = nextRank > prevRank ? next : prev;
      const lose = win === next ? prev : next;
      const merged: CanvasReference = {
        node: raw.node,
        status: win.status,
        category: win.category,
      };
      if (win.purpose !== undefined) merged.purpose = win.purpose;
      else if (lose.purpose !== undefined) merged.purpose = lose.purpose;
      if (win.evidence !== undefined) merged.evidence = win.evidence;
      else if (lose.evidence !== undefined) merged.evidence = lose.evidence;
      if (win.provenance !== undefined) merged.provenance = win.provenance;
      else if (lose.provenance !== undefined) merged.provenance = lose.provenance;
      if (merged.category === 'other' && (win.categoryUncertain || lose.categoryUncertain))
        merged.categoryUncertain = true;
      seen.set(merged.node, merged);
      refFix++;
    }
    // 规则 3 的加载版：引用连线的上游没有登记就提名候选（和 applyPatch 里的同步规则一致）
    for (const [node, ev] of refEdgesOf) {
      const n = nodeById.get(node);
      if (!n || n.role === 'product' || seen.has(node)) continue;
      const next: CanvasReference = {
        node,
        status: 'candidate',
        category: categoryOf(types, n.asset),
      };
      if (ev.length) next.evidence = [...new Set(ev)];
      seen.set(node, next);
      refFix++;
    }
    const refs = [...seen.values()];
    fixed.refs = refFix;
    if (refFix) write('refs', { ...r.data, refs }, { baseRev: r.rev, actor, journal: false });

    let m = 0;
    for (const gr of g.data.groups) {
      const curMembers = Array.isArray(gr.members) ? gr.members : [];
      const before = curMembers.length;
      gr.members = curMembers.filter((x) => ids.has(x));
      m += before - gr.members.length;
    }
    if ((fixed.members = m)) write('groups', g.data, { baseRev: g.rev, actor, journal: false });

    const total = Object.values(fixed).reduce((a, b) => a + b, 0);
    if (total) {
      journal({ actor, op: 'repair', after: fixed });
      log(`加载修复：${JSON.stringify(fixed)}`);
    }
    return { total, fixed };
  }

  /** 所有绑定了文件的节点（给 watcher 对账用）：相对路径 → 节点 id 列表。 */
  function bound() {
    const c = read('canvas').data;
    const map = new Map<string, string[]>();
    for (const n of c.nodes) {
      if (typeof n.asset !== 'string' || !n.asset) continue;
      let list = map.get(n.asset);
      if (!list) {
        list = [];
        map.set(n.asset, list);
      }
      list.push(n.id);
    }
    return map;
  }

  function invalidate(names?: StoreFileName[]) {
    if (!names) cache.clear();
    else for (const n of names) cache.delete(n);
  }

  function canvasMutation<A extends unknown[], R>(fn: (...args: A) => R) {
    return (...args: A): R => withCanvasTransaction(() => fn(...args));
  }
  const store = {
    dir,
    withPublication,
    get root() {
      return rootPath();
    },
    withCanvasTransaction,
    assertWriteOwnership,
    stageCanvasWrites,
    publishCanvasWrites,
    lookupRoot,
    read,
    write,
    update,
    journal,
    readJournal,
    addNodes: canvasMutation(addNodes),
    removeNodes: canvasMutation(removeNodes),
    rebind: canvasMutation(rebind),
    markBroken: canvasMutation(markBroken),
    repair: canvasMutation(repair),
    bound,
    invalidate,
  };
  return store;
}
export type ProjectStore = ReturnType<typeof openStore>;
