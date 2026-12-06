// 源码与编排共用修订。先持久保存前后字节，再写内容，最后保存提交回执。
// 普通文件系统没有多文件原子 rename：读取先恢复未提交事务；外部编辑器仍可能短暂看到写入过程。
import { workspaceStorage, type WorkspaceStoragePort } from './workspace.ts';
import fs from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { parseComposition, compositionPath } from '../../shared/document.ts';
import {
  contentHash,
  compositionError as fail,
  checkedPath,
  contentPath,
  readBytes,
  durableFile,
} from './files.ts';
import type { CompositionAccess } from './files.ts';
import { applyProvenanceForChanges, normalizePosix } from '../compile/provenance.ts';

export interface PersistedAgentOp {
  version: 1;
  patchId: string;
  digest: string;
  entry: string;
  txId: string | null;
  resultText: string;
  targets?: string[];
}

export interface CompositionCommitOptions {
  entry?: string;
  observed?: Record<string, string>;
  agentOp?: PersistedAgentOp;
}

export interface CompositionChange {
  path: string;
  expected: string | null;
  text: string | null;
}
interface SavedChange {
  path: string;
  before: string | null;
  after: string | null;
}
interface Transaction {
  version: 1;
  id: string;
  digest: string;
  entry?: string;
  changes: SavedChange[];
}
export interface CompositionReceipt {
  id: string;
  digest: string;
  state: 'committed' | 'rolled-back';
  hashes: Record<string, string | null>;
}
const hashBytes = (v: Buffer | null) => (v === null ? null : contentHash(v));
const decode = (v: string | null) => (v === null ? null : Buffer.from(v, 'base64'));
const encode = (v: Buffer | null) => v?.toString('base64') ?? null;
const idValid = (v: unknown): v is string =>
  typeof v === 'string' && /^[a-zA-Z0-9][\w-]{0,95}$/.test(v);
const MAX_TOTAL = 16 * 1024 * 1024;
export const MAX_HISTORY_RECORD_BYTES = MAX_TOTAL * 3;
const recoveryAccess: CompositionAccess = () => {};

export function createCompositionTransactions(
  project: string,
  authorize: CompositionAccess,
  {
    fault = () => {},
    storage,
  }: { fault?: (stage: string, index: number) => void; storage?: WorkspaceStoragePort } = {},
) {
  const root = fs.realpathSync(project);
  const locator = workspaceStorage(storage);
  const folder = 'composition-history';
  let activeRoot: string | null = null;
  const internal = (p: string) => {
    const state = activeRoot ?? locator.lookupStateDir(root);
    if (!state) return fail('recovery_invalid', '修订记录不存在');
    return checkedPath(state, folder + '/' + p);
  };
  const current = (p: string, action: 'read' | 'write' = 'read') =>
    readBytes(contentPath(root, p, action, authorize));
  const record = (id: string) => internal('tx-' + contentHash(id) + '.json');
  const receiptFile = (id: string) => internal('receipt-' + contentHash(id) + '.json');
  const json = (abs: string) => {
    const b = readBytes(abs, MAX_HISTORY_RECORD_BYTES);
    return b && b.length ? JSON.parse(b.toString('utf8')) : null;
  };
  function validateSaved(raw: unknown): Transaction {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw))
      return fail('recovery_invalid', '事务记录损坏');
    const v = raw as Record<string, unknown>;
    if (
      v.version !== 1 ||
      !idValid(v.id) ||
      typeof v.digest !== 'string' ||
      !/^[a-f0-9]{64}$/.test(v.digest) ||
      !Array.isArray(v.changes) ||
      !v.changes.length ||
      v.changes.length > 200
    )
      return fail('recovery_invalid', '事务记录损坏');
    if (v.entry !== undefined && (typeof v.entry !== 'string' || !compositionPath(v.entry)))
      return fail('recovery_invalid', '事务入口路径损坏');
    let total = 0;
    const seen = new Set<string>();
    for (const rawChange of v.changes) {
      if (!rawChange || typeof rawChange !== 'object' || Array.isArray(rawChange))
        return fail('recovery_invalid', '事务文件路径损坏');
      const c = rawChange as Record<string, unknown>;
      if (typeof c.path !== 'string') return fail('recovery_invalid', '事务文件路径损坏');
      contentPath(root, c.path, 'write', recoveryAccess);
      if (seen.has(c.path.toLowerCase())) fail('recovery_invalid', '事务包含重复路径');
      seen.add(c.path.toLowerCase());
      for (const k of ['before', 'after'] as const) {
        const side = c[k];
        if (
          side !== null &&
          (typeof side !== 'string' || Buffer.from(side, 'base64').toString('base64') !== side)
        )
          return fail('recovery_invalid', '事务内容编码损坏');
        total += decode(side === null ? null : String(side))?.length ?? 0;
      }
    }
    if (total > MAX_TOTAL * 2) fail('recovery_invalid', '事务内容超限');
    return raw as Transaction;
  }
  function receipt(tx: Transaction, state: CompositionReceipt['state']): CompositionReceipt {
    return {
      id: tx.id,
      digest: tx.digest,
      state,
      hashes: Object.fromEntries(
        tx.changes.map((c) => [
          c.path,
          hashBytes(decode(state === 'committed' ? c.after : c.before)),
        ]),
      ),
    };
  }
  function put(c: SavedChange, side: 'before' | 'after', access = authorize) {
    const abs = contentPath(root, c.path, 'write', access),
      bytes = decode(c[side]);
    if (bytes === null) {
      for (let i = 0; ; i++) {
        if (!fs.existsSync(abs)) return;
        try {
          fs.unlinkSync(abs);
          return;
        } catch (e) {
          if (!isTransientFsErr((e as NodeJS.ErrnoException | null | undefined)?.code) || i >= 3)
            throw e;
          sleepSync([5, 10, 20][i]);
        }
      }
    }
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    contentPath(root, c.path, 'write', access);
    durableFile(abs, bytes);
  }
  function recoverLocked() {
    const pending = json(internal('pending.json'));
    if (!pending) return;
    if (!idValid(pending.id)) fail('recovery_invalid', '事务 ID 损坏');
    const saved = json(receiptFile(pending.id));
    if (saved?.state === 'committed' && saved.digest === pending.digest) {
      const tx = validateSaved(pending);
      applyProvenanceForChanges(root, tx.entry, tx.changes, storage);
      locator.refreshWorkspaceAnchors(root);
      fs.unlinkSync(internal('pending.json'));
      pruneHistory();
      return;
    }
    const tx = validateSaved(pending);
    const recoveryHash = (rel: string) =>
      hashBytes(readBytes(contentPath(root, rel, 'read', recoveryAccess)));
    // 先核对全部文件，遇到第三方修改时一个也不覆盖，保留日志供解决冲突后恢复。
    for (const c of tx.changes) {
      const actual = recoveryHash(c.path);
      if (actual !== hashBytes(decode(c.before)) && actual !== hashBytes(decode(c.after)))
        fail('recovery_conflict', '恢复遇到后续修改：' + c.path);
    }
    for (const c of [...tx.changes].reverse())
      if (recoveryHash(c.path) !== hashBytes(decode(c.before))) put(c, 'before', recoveryAccess);
    durableFile(receiptFile(tx.id), JSON.stringify(receipt(tx, 'rolled-back')));
    fs.unlinkSync(internal('pending.json'));
    pruneHistory();
  }
  const sleepSync = (ms: number) => {
    try {
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
    } catch {
      /* ignore */
    }
  };
  const isPidAlive = (pid: number) => {
    try {
      process.kill(pid, 0);
      return true;
    } catch (e) {
      return (e as NodeJS.ErrnoException).code !== 'ESRCH';
    }
  };
  type LockState =
    | { status: 'missing' }
    | { status: 'contended' }
    | { status: 'corrupt'; mtimeMs: number }
    | { status: 'held'; pid: number; token: string; mtimeMs: number };
  const isTransientFsErr = (code: string | undefined) =>
    code === 'EPERM' || code === 'EBUSY' || code === 'EACCES';
  const inspectLock = (lockFile: string): LockState => {
    let st: fs.Stats | undefined;
    try {
      st = fs.lstatSync(lockFile, { throwIfNoEntry: false });
    } catch (e) {
      const code = (e as NodeJS.ErrnoException).code;
      if (code === 'ENOENT') return { status: 'missing' };
      if (isTransientFsErr(code)) return { status: 'contended' };
      throw e;
    }
    if (!st) return { status: 'missing' };
    if (st.isSymbolicLink() || !st.isFile()) return fail('invalid_path', '写锁路径不安全');
    if (st.size === 0 || st.size > 64 * 1024) return { status: 'corrupt', mtimeMs: st.mtimeMs };
    let raw: string;
    try {
      raw = fs.readFileSync(lockFile, 'utf8');
    } catch (e) {
      const code = (e as NodeJS.ErrnoException).code;
      if (code === 'ENOENT') return { status: 'missing' };
      if (isTransientFsErr(code)) return { status: 'contended' };
      throw e;
    }
    if (!raw.trim()) return { status: 'corrupt', mtimeMs: st.mtimeMs };
    try {
      const parsed = JSON.parse(raw) as { pid?: unknown; token?: unknown };
      if (
        !parsed ||
        typeof parsed !== 'object' ||
        Array.isArray(parsed) ||
        !Number.isSafeInteger(parsed.pid) ||
        (parsed.pid as number) <= 0 ||
        typeof parsed.token !== 'string' ||
        !parsed.token
      ) {
        return { status: 'corrupt', mtimeMs: st.mtimeMs };
      }
      return {
        status: 'held',
        pid: parsed.pid as number,
        token: parsed.token,
        mtimeMs: st.mtimeMs,
      };
    } catch {
      return { status: 'corrupt', mtimeMs: st.mtimeMs };
    }
  };
  const acquireLockFile = (lockFile: string, token: string) => {
    const payload = Buffer.from(JSON.stringify({ pid: process.pid, token }), 'utf8');
    const fd = fs.openSync(lockFile, 'wx');
    try {
      fs.writeSync(fd, payload, 0, payload.length);
      fs.fsyncSync(fd);
    } finally {
      fs.closeSync(fd);
    }
  };
  function lock<T>(run: () => T): T {
    const state = locator.resolveStateDir(root);
    return locator.withVoicePublication(root, state, () => {
      locator.recoverVoiceRevision(root, state);
      return withHistoryLock(state, run);
    });
  }
  function withHistoryLock<T>(state: string, run: () => T): T {
    const dir = checkedPath(state, folder);
    fs.mkdirSync(dir, { recursive: true });
    checkedPath(state, folder);
    const lockFile = path.join(dir, 'write.lock'),
      token = randomUUID();
    const waitMs = [15, 30, 50, 80];
    let acquired = false;
    for (let attempt = 0; attempt <= waitMs.length; attempt++) {
      try {
        acquireLockFile(lockFile, token);
        acquired = true;
        break;
      } catch (error) {
        const code = (error as NodeJS.ErrnoException).code;
        if (isTransientFsErr(code)) {
          if (attempt < waitMs.length) {
            sleepSync(waitMs[attempt]);
            continue;
          }
          return fail('composition_busy', '合成正在修改');
        }
        if (code !== 'EEXIST') throw error;
        const info = inspectLock(lockFile);
        if (info.status === 'missing') {
          try {
            acquireLockFile(lockFile, token);
            acquired = true;
            break;
          } catch (e2) {
            const c2 = (e2 as NodeJS.ErrnoException).code;
            if (c2 === 'EEXIST' || isTransientFsErr(c2)) {
              if (attempt < waitMs.length) {
                sleepSync(waitMs[attempt]);
                continue;
              }
              return fail('composition_busy', '合成正在修改');
            }
            throw e2;
          }
        }
        if (info.status === 'contended') {
          if (attempt < waitMs.length) {
            sleepSync(waitMs[attempt]);
            continue;
          }
          return fail('composition_busy', '合成正在修改');
        }
        if (info.status === 'corrupt') {
          if (Date.now() - info.mtimeMs > 1500) {
            try {
              fs.unlinkSync(lockFile);
            } catch {}
            try {
              acquireLockFile(lockFile, token);
              acquired = true;
              break;
            } catch (e2) {
              const c2 = (e2 as NodeJS.ErrnoException).code;
              if (c2 === 'EEXIST' || isTransientFsErr(c2)) {
                if (attempt < waitMs.length) {
                  sleepSync(waitMs[attempt]);
                  continue;
                }
                return fail('composition_busy', '写锁缺少有效进程记录，请检查恢复状态');
              }
              throw e2;
            }
          }
          if (attempt < waitMs.length) {
            sleepSync(waitMs[attempt]);
            continue;
          }
          return fail('composition_busy', '写锁缺少有效进程记录，请检查恢复状态');
        }
        if (isPidAlive(info.pid)) {
          if (attempt < waitMs.length) {
            sleepSync(waitMs[attempt]);
            continue;
          }
          return fail('composition_busy', '合成正在修改');
        }
        // 仅清除已确认退出进程的锁，再用排他创建争抢，避免覆盖并发恢复者。
        const recheck = inspectLock(lockFile);
        if (recheck.status !== 'held' || recheck.token !== info.token) {
          if (attempt < waitMs.length) {
            sleepSync(waitMs[attempt]);
            continue;
          }
          return fail('composition_busy', '写锁已变化');
        }
        try {
          fs.unlinkSync(lockFile);
        } catch {}
        try {
          acquireLockFile(lockFile, token);
          acquired = true;
          break;
        } catch (e2) {
          const c2 = (e2 as NodeJS.ErrnoException).code;
          if (c2 === 'EEXIST' || isTransientFsErr(c2)) {
            if (attempt < waitMs.length) {
              sleepSync(waitMs[attempt]);
              continue;
            }
            return fail('composition_busy', '合成正在恢复');
          }
          throw e2;
        }
      }
    }
    if (!acquired) return fail('composition_busy', '合成正在修改');
    activeRoot = state;
    try {
      recoverLocked();
      return run();
    } catch (error) {
      if (isTransientFsErr((error as NodeJS.ErrnoException | null | undefined)?.code)) {
        return fail('composition_busy', '合成正在修改');
      }
      throw error;
    } finally {
      activeRoot = null;
      try {
        const cur = inspectLock(lockFile);
        if (cur.status === 'held' && cur.token === token) fs.unlinkSync(lockFile);
      } catch {}
    }
  }
  function pruneHistory() {
    const dir = checkedPath(activeRoot!, folder);
    const groups = new Map<string, { files: string[]; bytes: number; lastUsed: number }>();
    for (const name of fs.readdirSync(dir)) {
      const match = /^(tx|receipt|agent-op)-([a-f0-9]{64})\.json$/.exec(name);
      if (!match) continue;
      const file = internal(name);
      const stat = fs.statSync(file);
      // agent-op 文件名包含 patchId 的哈希，可直接关联同一事务。
      const key = match[1] === 'agent-op' ? contentHash('ag_' + match[2].slice(0, 32)) : match[2];
      const group = groups.get(key) ?? { files: [], bytes: 0, lastUsed: 0 };
      group.files.push(file);
      group.bytes += stat.size;
      group.lastUsed = Math.max(group.lastUsed, stat.mtimeMs);
      groups.set(key, group);
    }
    const recent = [...groups.values()].sort((a, b) => b.lastUsed - a.lastUsed);
    let bytes = fs.statSync(internal('provenance.json'), { throwIfNoEntry: false })?.size ?? 0;
    bytes += fs.statSync(internal('generation'), { throwIfNoEntry: false })?.size ?? 0;
    for (const [index, group] of recent.entries()) {
      bytes += group.bytes;
      if (index >= 100 || bytes > 128 * 1024 * 1024)
        for (const file of group.files) fs.unlinkSync(file);
    }
  }

  const operationFile = (patchId: string) => internal('agent-op-' + contentHash(patchId) + '.json');
  function saveAgentOp(record: PersistedAgentOp) {
    return lock(() => {
      if (record.txId && json(receiptFile(record.txId))?.state !== 'committed') return;
      const file = operationFile(record.patchId);
      const existing = json(file);
      if (existing && existing.digest !== record.digest)
        fail('idempotency_conflict', '相同 patch_id 对应不同请求');
      durableFile(file, JSON.stringify(record));
      pruneHistory();
    });
  }

  function commit(
    id: string,
    changes: CompositionChange[],
    options?: CompositionCommitOptions,
  ): CompositionReceipt {
    if (!idValid(id) || !Array.isArray(changes) || !changes.length || changes.length > 200)
      return fail('invalid_transaction', '需要事务 ID 和 1–200 个文件变更');
    const entry = options?.entry ? normalizePosix(options.entry) : undefined;
    if (
      entry !== undefined &&
      (!compositionPath(entry) ||
        entry
          .split('/')
          .some((part) => part.startsWith('.') || part.toLowerCase() === 'node_modules'))
    )
      return fail('invalid_transaction', '事务入口路径无效');
    const seen = new Set();
    let total = 0;
    for (const c of changes) {
      if (
        !c ||
        typeof c.path !== 'string' ||
        (c.expected !== null && !/^[a-f0-9]{64}$/.test(c.expected)) ||
        (c.text !== null && typeof c.text !== 'string')
      )
        fail('invalid_transaction', '文件变更缺少路径、预期哈希或文本');
      contentPath(root, c.path, 'write', authorize);
      contentPath(root, c.path, 'read', authorize);
      if (!/\.(?:composition\.json|tsx?|jsx?|mjs|json|css|glsl|vert|frag|wgsl)$/i.test(c.path))
        fail('invalid_transaction', '此事务只保存编排、源码和文本依赖');
      if (seen.has(c.path.toLowerCase())) fail('invalid_transaction', '文件路径重复');
      seen.add(c.path.toLowerCase());
      if (c.text !== null) {
        const size = Buffer.byteLength(c.text);
        if (size > 4 * 1024 * 1024) fail('transaction_budget', '单文件超过 4 MiB');
        total += size;
        if (/\.composition\.json$/i.test(c.path)) parseComposition(JSON.parse(c.text));
      }
    }
    if (total > MAX_TOTAL) fail('transaction_budget', '事务正文超过 16 MiB');
    const digest = contentHash(JSON.stringify(changes));
    return lock(() => {
      const saved = json(receiptFile(id)) as CompositionReceipt | null;
      if (saved) {
        if (saved.digest !== digest) fail('idempotency_conflict', '相同事务 ID 对应不同修改');
        if (saved.state !== 'committed')
          fail('transaction_rolled_back', '事务已回滚，请重新读取并使用新 ID');
        if (
          options?.agentOp &&
          json(operationFile(options.agentOp.patchId))?.digest !== options.agentOp.digest
        )
          fail('idempotency_conflict', '相同 patch_id 对应不同请求');
        const used = new Date();
        fs.utimesSync(receiptFile(id), used, used);
        return saved;
      }
      for (const [rel, expected] of Object.entries(options?.observed ?? {})) {
        if (hashBytes(current(rel)) !== expected) fail('stale_base', '实例链已变化：' + rel);
      }
      const tx: Transaction = {
        version: 1,
        id,
        digest,
        ...(entry ? { entry } : {}),
        changes: changes.map((c) => {
          const before = current(c.path);
          if (hashBytes(before) !== c.expected) fail('revision_conflict', '文件已变化：' + c.path);
          if (before && !Buffer.from(before.toString('utf8')).equals(before))
            fail('invalid_source', '源码不是有效 UTF-8 文本：' + c.path);
          return {
            path: c.path,
            before: encode(before),
            after: c.text === null ? null : Buffer.from(c.text).toString('base64'),
          };
        }),
      };
      validateSaved(tx);
      if (options?.agentOp)
        durableFile(operationFile(options.agentOp.patchId), JSON.stringify(options.agentOp));
      durableFile(internal('generation'), randomUUID());
      durableFile(record(id), JSON.stringify(tx));
      durableFile(internal('pending.json'), JSON.stringify(tx));
      try {
        fault('prepared', -1);
        tx.changes.forEach((c, index) => {
          if (hashBytes(current(c.path)) !== hashBytes(decode(c.before)))
            fail('revision_conflict', '写入前文件已变化：' + c.path);
          put(c, 'after');
          fault('written', index);
        });
        const result = receipt(tx, 'committed');
        durableFile(receiptFile(id), JSON.stringify(result));
        applyProvenanceForChanges(root, tx.entry, tx.changes, storage);
        locator.refreshWorkspaceAnchors(root);
        fault('committed', -1);
        fs.unlinkSync(internal('pending.json'));
        pruneHistory();
        return result;
      } catch (error) {
        recoverLocked();
        throw error;
      }
    });
  }
  function undo(id: string, undoId: string) {
    // commit 再次核对当前哈希，读取历史与写入之间发生的新编辑不会被覆盖。
    const { changes, entry } = lock(() => {
      const tx = validateSaved(json(record(id))),
        saved = json(receiptFile(id));
      if (saved?.state !== 'committed' || saved.digest !== tx.digest)
        return fail('invalid_undo', '只能撤销已提交修订');
      const used = new Date();
      fs.utimesSync(receiptFile(id), used, used);
      return {
        entry: tx.entry,
        changes: tx.changes.map((c) => ({
          path: c.path,
          expected: hashBytes(decode(c.after)),
          text: decode(c.before)?.toString('utf8') ?? null,
        })),
      };
    });
    return commit(undoId, changes, entry ? { entry } : undefined);
  }
  function recover() {
    const state = locator.lookupStateDir(root);
    locator.recoverVoiceRevision(root, state);
    if (!state || !fs.existsSync(checkedPath(state, folder))) return;
    return lock(() => {});
  }
  function consistent<T>(read: () => T): T {
    if (activeRoot) return read();
    const tryRead = (): T => {
      const readWait = [10, 20, 40];
      for (let i = 0; ; i++) {
        try {
          return read();
        } catch (e) {
          if (!isTransientFsErr((e as NodeJS.ErrnoException | null | undefined)?.code)) throw e;
          if (i >= readWait.length) return fail('composition_busy', '合成正在修改');
          sleepSync(readWait[i]);
        }
      }
    };
    const generation = () => {
      const state = locator.lookupStateDir(root);
      if (!state) return '';
      const dir = checkedPath(state, folder);
      const token = readBytes(checkedPath(state, folder + '/generation'), 128)?.toString() ?? '';
      const voice = readBytes(checkedPath(state, locator.voiceEpochFile), 128)?.toString() ?? '';
      if (
        fs.existsSync(path.join(dir, 'write.lock')) ||
        fs.existsSync(path.join(dir, 'pending.json')) ||
        locator.hasPendingVoiceRevision(state)
      )
        return null;
      return token + ':' + voice;
    };
    locator.recoverVoiceRevision(root, locator.lookupStateDir(root));
    let before = generation();
    for (const ms of [10, 20, 40, 60]) {
      if (before !== null) break;
      sleepSync(ms);
      before = generation();
    }
    if (before !== null) {
      try {
        const result = tryRead();
        if (before === generation()) return result;
      } catch (error) {
        if (before === generation()) throw error;
      }
    }
    return lock(read);
  }
  return { commit, undo, recover, consistent, saveAgentOp };
}
