import fs from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { atomicWrite, err } from '../storage/store.ts';
import type { ProjectGroup } from '../storage/types.ts';
import { errorMessage } from '../../adapter/errors.ts';
import {
  dirKey,
  entryKey,
  holderOfGroup,
  leaseConflictErr,
  lockedErr,
  lockView,
  move,
  normalizeGroup,
  say,
  toPublicLease,
} from './types.ts';
import type {
  GroupMutateFn,
  GroupsCorePort,
  InternalLease,
  LockEntry,
  LockedByEntry,
  NodeLease,
  NodeLeaseHolder,
} from './types.ts';

type LeaseRows = {
  locks: Array<LockEntry & { id: string; pid: number; token: string }>;
  nodeLeases: Array<NodeLease & { pid: number; token: string }>;
};

function liveOwner(row: { until: number; pid: number }) {
  if (
    !Number.isFinite(row.until) ||
    row.until <= Date.now() ||
    !Number.isSafeInteger(row.pid) ||
    row.pid <= 0
  )
    return false;
  if (row.pid === process.pid) return true;
  try {
    process.kill(row.pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'EPERM';
  }
}

function readLiveLeaseRows(core: GroupsCorePort, dir: string): LeaseRows {
  const root = core.lookupStateDir ? core.lookupStateDir(dir) : core.spaceOf(dir).store.root;
  if (root) {
    try {
      const rows = JSON.parse(fs.readFileSync(path.join(root, 'leases.json'), 'utf8')) as LeaseRows;
      return { locks: rows.locks.filter(liveOwner), nodeLeases: rows.nodeLeases.filter(liveOwner) };
    } catch (error) {
      if (!(error instanceof SyntaxError) && (error as NodeJS.ErrnoException).code !== 'ENOENT')
        throw error;
    }
  }
  return { locks: [], nodeLeases: [] };
}

// ProjectStore.withPublication serializes the complete read/check/write sequence across hosts.
function withLeaseRows<T>(core: GroupsCorePort, dir: string, run: (rows: LeaseRows) => T) {
  const { store } = core.spaceOf(dir);
  return store.withPublication(() => {
    const file = path.join(store.root, 'leases.json');
    let rows: LeaseRows = { locks: [], nodeLeases: [] };
    let previous = JSON.stringify(rows);
    try {
      previous = fs.readFileSync(file, 'utf8');
      rows = JSON.parse(previous) as LeaseRows;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
    rows.locks = rows.locks.filter(liveOwner);
    rows.nodeLeases = rows.nodeLeases.filter(liveOwner);
    const result = run(rows);
    const next = JSON.stringify(rows);
    if (next !== previous) atomicWrite(file, next, store.assertWriteOwnership);
    return result;
  });
}

// Keep multi-node acquisition and group startup atomic, including their preflight checks.
export function coordinateGroupLeases(
  core: GroupsCorePort,
  groups: ReturnType<typeof import('../groups.ts').createGroups>,
) {
  function published<A extends unknown[], R>(fn: (dir: string, ...args: A) => R) {
    return (dir: string, ...args: A) =>
      core.spaceOf(dir).store.withPublication(() => fn(dir, ...args));
  }
  function assertAvailable(dir: string, ids: string[], owner?: string) {
    const conflict = groups.lockedBy(dir, ids, owner)[0];
    if (conflict?.holder) throw leaseConflictErr(conflict.holder, conflict.nodes);
  }
  return {
    ...groups,
    begin: published(groups.begin),
    adopt: published(groups.adopt),
    acquireNodeLease: published(
      (dir, ids: string[], opts?: Parameters<typeof groups.acquireNodeLease>[2]) => {
        assertAvailable(dir, ids, opts?.holder?.workerId || opts?.workerId || opts?.owner);
        return groups.acquireNodeLease(dir, ids, opts);
      },
    ),
    leases: {
      ...groups.leases,
      acquireOrAssert: published(
        (
          dir,
          ids: string[],
          holder: NodeLeaseHolder,
          opts?: Parameters<typeof groups.leases.acquireOrAssert>[3],
        ) => {
          assertAvailable(dir, ids, holder.workerId);
          return groups.leases.acquireOrAssert(dir, ids, holder, opts);
        },
      ),
      list: (dir?: string) =>
        dir
          ? readLiveLeaseRows(core, dir).nodeLeases.map((row) => ({ ...toPublicLease(row), dir }))
          : groups.leases.list(),
    },
  };
}

// Timers and release handles keep the original entry's identity. Persist only its public fields.
class OwnedEntries<T extends { until: number }> extends Map<string, T> {
  private readonly publish: (
    key: string,
    entry: T,
    token: string,
    op: 'add' | 'renew' | 'delete',
  ) => boolean;
  private readonly lost: (key: string, entry: T) => void;
  private readonly onRenewError?: (error: unknown) => void;
  private readonly claims = new WeakMap<T, { key: string; token: string; until: number }>();

  constructor(
    publish: OwnedEntries<T>['publish'],
    lost: OwnedEntries<T>['lost'],
    onRenewError?: (error: unknown) => void,
  ) {
    super();
    this.publish = publish;
    this.lost = lost;
    this.onRenewError = onRenewError;
  }

  override set(key: string, entry: T) {
    const token = randomUUID();
    this.publish(key, entry, token, 'add');
    const claim = { key, token, until: entry.until };
    this.claims.set(entry, claim);
    Object.defineProperty(entry, 'until', {
      configurable: true,
      enumerable: true,
      get: () => claim.until,
      set: (value: number) => {
        const previous = claim.until;
        claim.until = value;
        try {
          if (
            this.get(claim.key) === entry &&
            this.publish(claim.key, entry, token, 'renew') === false
          ) {
            claim.until = previous;
            this.lost(claim.key, entry);
          }
        } catch (error) {
          claim.until = previous;
          if (!this.onRenewError) throw error;
          this.onRenewError(error);
        }
      },
    });
    return super.set(key, entry);
  }

  tokenOf(entry: T | undefined) {
    return entry && this.claims.get(entry)?.token;
  }

  acceptRenewal(entry: T, until: number) {
    this.claims.get(entry)!.until = until;
  }

  forgetRevoked(key: string, tokens: Set<string>) {
    const entry = this.get(key);
    return !!entry && tokens.has(this.claims.get(entry)!.token) && super.delete(key);
  }

  rekey(key: string, next: string) {
    const entry = this.get(key)!;
    this.claims.get(entry)!.key = next;
    super.delete(key);
    super.set(next, entry);
  }

  override delete(key: string) {
    const entry = this.get(key);
    if (entry) this.publish(key, entry, this.claims.get(entry)!.token, 'delete');
    return super.delete(key);
  }
}

export function createLockRegistry({
  core,
  mutate,
  log,
  lockTtl,
  lockBeat,
}: {
  core: GroupsCorePort;
  mutate: GroupMutateFn;
  log: (message: string) => void;
  lockTtl: number;
  lockBeat: number;
}) {
  const warnHeartbeat = (error: unknown) =>
    log(`租约心跳失败，将在下次心跳重试：${errorMessage(error)}`);
  function guardTimer<A extends unknown[]>(check: (...args: A) => void) {
    return (...args: A) => {
      try {
        check(...args);
      } catch (error) {
        warnHeartbeat(error);
      }
    };
  }
  const locks = new OwnedEntries<LockEntry>(
    (key, entry, token, op) => {
      const [dir, id] = key.split('\u0000');
      return withLeaseRows(core, dir, (rows) => {
        const old = rows.locks.find((row) => row.id === id);
        if (op === 'add') {
          if (old) throw lockedErr(normalizeGroup({ id }), old);
          rows.locks.push({ ...lockView(entry)!, pid: process.pid, token, id });
        } else if (old?.token === token) {
          if (op === 'delete') rows.locks = rows.locks.filter((row) => row !== old);
          else old.until = entry.until;
        } else return false;
        return true;
      });
    },
    (key, entry) => {
      const [dir, id] = key.split('\u0000');
      expire(dir, id, entry);
    },
    // Group expiry extensions come from the dispatch heartbeat; node leases also have synchronous callers.
    warnHeartbeat,
  );
  const nodeLeases = new OwnedEntries<InternalLease>(
    (_key, entry, token, op) => {
      return withLeaseRows(core, entry.dir, (rows) => {
        const old = rows.nodeLeases.find((row) => row.nodeId === entry.nodeId);
        if (op === 'add') {
          if (old) throw leaseConflictErr(old.holder, [old.nodeId], old.preemptable);
          rows.nodeLeases.push({ ...toPublicLease(entry), pid: process.pid, token });
        } else if (old?.token === token) {
          if (op === 'delete') rows.nodeLeases = rows.nodeLeases.filter((row) => row !== old);
          else Object.assign(old, toPublicLease(entry));
        } else return false;
        return true;
      });
    },
    (_key, entry) => expireLease(entry.dir, entry.nodeId, entry),
  );
  // 本进程里起过的运行（宿主重启后清空）：用来判断落盘里的 running 还是不是真的
  const liveRuns = new Set<string>();

  const clearGroupTimers = (l: LockEntry) => {
    if (l.timer) clearInterval(l.timer);
    if (l.ttlTimer) clearTimeout(l.ttlTimer);
    l.timer = undefined;
    l.ttlTimer = undefined;
  };

  const beats = new Map<string, { entries: Set<InternalLease>; timer: NodeJS.Timeout }>();
  const clearLeaseTimers = (l: InternalLease) => {
    const key = dirKey(l.dir);
    const beat = beats.get(key);
    if (beat?.entries.delete(l) && !beat.entries.size) {
      clearInterval(beat.timer);
      beats.delete(key);
    }
    if (l.ttlTimer) clearTimeout(l.ttlTimer);
    l.ttlTimer = undefined;
  };

  const safeDir = (dirArg: string) => {
    try {
      return core.spaceOf(dirArg).dir;
    } catch {
      return dirArg;
    }
  };

  const lockOf = (dir: string, id: string): LockEntry | null => {
    const l = locks.get(entryKey(dir, id));
    const persisted = withLeaseRows(core, dir, (rows) => rows.locks.find((row) => row.id === id));
    if (!l) return persisted ?? null;
    if (persisted?.token !== locks.tokenOf(l)) {
      expire(dir, id, l);
      return persisted ?? null;
    }
    return l;
  };

  const leaseOf = (dir: string, nodeId: string): InternalLease | null => {
    const l = nodeLeases.get(entryKey(dir, nodeId));
    const row = withLeaseRows(core, dir, (rows) =>
      rows.nodeLeases.find((r) => r.nodeId === nodeId),
    );
    if (!l) return row ?? null;
    if (row?.token !== nodeLeases.tokenOf(l)) {
      expireLease(dir, nodeId, l);
      return row ?? null;
    }
    return l;
  };

  function expire(dir: string, id: string, l: LockEntry) {
    const k = entryKey(dir, id);
    if (locks.get(k) !== l) return;
    locks.delete(k);
    liveRuns.delete(k);
    clearGroupTimers(l);
    const workerId = l.run || l.owner || id;
    const dk = dirKey(dir);
    for (const [lk, entry] of [...nodeLeases.entries()]) {
      if (
        dirKey(entry.dir) === dk &&
        (entry.holder.groupId === id || entry.holder.workerId === workerId)
      ) {
        nodeLeases.delete(lk);
        clearLeaseTimers(entry);
      }
    }
    try {
      mutate(
        dir,
        (gs) => {
          const g = gs.find((x) => x.id === id);
          if (g && g.state === 'running' && !lockOf(dir, id)) {
            move(
              g,
              'paused',
              'host',
              `执行超时（协作任务 ${Math.round(lockTtl / 1000)} 秒未响应），已自动释放锁定`,
            );
            say(g, 'host', '执行超时，已自动释放锁定并停止当前协作任务。', 'system');
          }
        },
        { actor: 'host', op: 'groups:lock-expire' },
      );
    } catch (e: unknown) {
      log(`组锁超时处理失败：${errorMessage(e)}`);
    }
    const cb = l.onExpire;
    l.onExpire = undefined;
    try {
      cb?.();
    } catch {
      /* 忽略 */
    }
  }

  function expireLease(dir: string, nodeId: string, entry: InternalLease) {
    const k = entryKey(dir, nodeId);
    if (nodeLeases.get(k) !== entry) return;
    nodeLeases.delete(k);
    finishLeaseExpiry(dir, entry);
  }

  function finishLeaseExpiry(dir: string, entry: InternalLease) {
    clearLeaseTimers(entry);
    const wid = entry.holder.workerId;
    const gid = entry.holder.groupId;
    const dk = dirKey(dir);
    const remainingForWorker = [...nodeLeases.values()].filter(
      (e) =>
        dirKey(e.dir) === dk && (e.holder.workerId === wid || (gid && e.holder.groupId === gid)),
    );
    const stillHeld = remainingForWorker.length > 0;
    const cb = entry.onExpire;
    entry.onExpire = undefined;
    if (stillHeld) {
      if (cb) {
        const carrier = remainingForWorker.find((e) => !e.onExpire);
        if (carrier) carrier.onExpire = cb;
      }
      return;
    }
    if (gid) {
      const gk = entryKey(dir, gid);
      const gl = locks.get(gk);
      if (gl) {
        clearGroupTimers(gl);
        locks.delete(gk);
        gl.onExpire = undefined;
      }
      liveRuns.delete(gk);
      try {
        mutate(
          dir,
          (gs) => {
            const g = gs.find((x) => x.id === gid);
            if (g && g.state === 'running' && !lockOf(dir, gid)) {
              move(
                g,
                'paused',
                'host',
                `执行超时（协作任务 ${Math.round(lockTtl / 1000)} 秒未响应），已自动释放锁定`,
              );
              say(g, 'host', '执行超时，已自动释放锁定并停止当前协作任务。', 'system');
            }
          },
          { actor: 'host', op: 'groups:lock-expire' },
        );
      } catch (e: unknown) {
        log(`节点租约关联组超时处理失败：${errorMessage(e)}`);
      }
    }
    try {
      cb?.();
    } catch {
      /* 忽略 */
    }
  }

  function armLeaseExpiry(dir: string, nodeId: string, entry: InternalLease) {
    const remaining = entry.until - Date.now();
    if (remaining > lockBeat || entry.ttlTimer) return;
    entry.ttlTimer = setTimeout(
      guardTimer(() => {
        entry.ttlTimer = undefined;
        if (
          nodeLeases.get(entryKey(dir, nodeId)) === entry &&
          !entry.alive?.() &&
          Date.now() >= entry.until
        )
          expireLease(dir, nodeId, entry);
      }),
      Math.max(1, remaining),
    );
    entry.ttlTimer.unref?.();
  }

  function renewWorkspace(dir: string, entries: Set<InternalLease>) {
    const live = new Set<InternalLease>();
    for (const entry of entries) {
      try {
        if (entry.alive?.()) live.add(entry);
        else armLeaseExpiry(dir, entry.nodeId, entry);
      } catch (error) {
        warnHeartbeat(error);
      }
    }
    const until = Date.now() + lockTtl;
    const lost = new Set<string>();
    withLeaseRows(core, dir, (rows) => {
      const byToken = new Map(rows.nodeLeases.map((row) => [row.token, row]));
      for (const entry of entries) {
        const token = nodeLeases.tokenOf(entry)!;
        const row = byToken.get(token);
        if (!row) lost.add(token);
        else if (live.has(entry)) Object.assign(row, toPublicLease(entry), { until });
      }
    });
    // Update local deadlines and run expiry callbacks only after the batch is published.
    for (const entry of [...entries]) {
      if (nodeLeases.forgetRevoked(entryKey(dir, entry.nodeId), lost)) {
        finishLeaseExpiry(dir, entry);
      } else if (live.has(entry)) {
        nodeLeases.acceptRenewal(entry, until);
        if (entry.ttlTimer) clearTimeout(entry.ttlTimer);
        entry.ttlTimer = undefined;
      }
    }
  }

  function scheduleLeaseTimers(dir: string, nodeId: string, entry: InternalLease) {
    const key = dirKey(dir);
    let beat = beats.get(key);
    if (!beat) {
      const entries = new Set<InternalLease>();
      const timer = setInterval(
        guardTimer(() => renewWorkspace(dir, entries)),
        lockBeat,
      );
      timer.unref?.();
      beat = { entries, timer };
      beats.set(key, beat);
    }
    beat.entries.add(entry);
    armLeaseExpiry(dir, nodeId, entry);
  }

  /** 列出组（带锁）。落盘里 running 但本进程没有这次运行的，改成 paused（宿主重启过）。 */
  function reconcileGroups(dirArg: string): { dir: string; groups: ProjectGroup[] } {
    if (dirArg && core.lookupStateDir && !core.lookupStateDir(dirArg)) {
      return { dir: dirArg, groups: [] };
    }
    const space = core.spaceOf(dirArg);
    const dir = space.dir;
    const groups = (space.store.read('groups').data.groups || []).map(normalizeGroup);
    const stale = groups.filter(
      (g) => g.state === 'running' && !lockOf(dir, g.id) && !liveRuns.has(entryKey(dir, g.id)),
    );
    if (stale.length) {
      try {
        mutate(
          dir,
          (gs) => {
            for (const g of gs)
              if (stale.some((s) => s.id === g.id) && g.state === 'running') {
                move(g, 'paused', 'host', '工作台重启过，上一轮协作任务已结束');
                say(g, 'host', '工作台重启过，上一轮运行已中断。', 'system');
              }
          },
          { actor: 'host', op: 'groups:repair' },
        );
      } catch (e: unknown) {
        log(`组状态修复失败：${errorMessage(e)}`);
        throw e;
      }
      return reconcileGroups(dir);
    }
    // lockOf 有副作用：碰到过期的锁会释放并改写组状态。若这次读取刚好触发了超时，
    // 重新读一遍再返回，避免把释放前的「进行中」发给界面。
    let expired = false;
    const out = groups.map((g) => {
      const had = locks.has(entryKey(dir, g.id));
      const lock = lockView(lockOf(dir, g.id));
      if (had && !lock) expired = true;
      return { ...g, lock };
    });
    return expired ? reconcileGroups(dir) : { dir, groups: out };
  }

  function list(dirArg: string): { dir: string; groups: ProjectGroup[] } {
    const { dir, groups } = core.readGroups
      ? core.readGroups(dirArg)
      : (() => {
          const space = core.spaceOf(dirArg);
          return { dir: space.dir, groups: space.store.read('groups').data.groups };
        })();
    if (!groups.length) return { dir, groups };
    const byGroup = new Map(readLiveLeaseRows(core, dir).locks.map((row) => [row.id, row]));
    return {
      dir,
      groups: groups.map((raw) => {
        const group = normalizeGroup(raw);
        const key = entryKey(dir, group.id);
        const entry = byGroup.get(group.id);
        const lock = entry && entry.until > Date.now() ? lockView(entry) : null;
        if (group.state === 'running' && !lock && (!liveRuns.has(key) || entry))
          group.state = 'paused';
        return { ...group, lock };
      }),
    };
  }

  function get(dirArg: string, id: string) {
    const { dir, groups } = reconcileGroups(dirArg);
    const g = groups.find((x) => x.id === id || x.label === id);
    if (!g) throw err(404, `没有这个组：${id}（先 list 看 id）`);
    return { dir, group: g };
  }

  function lockedMembers(dir: string, rows = withLeaseRows(core, dir, (rows) => rows.locks)) {
    const out = new Map<string, ProjectGroup>();
    if (!rows.length) return out;
    const ids = new Set(rows.map((row) => row.id));
    for (const raw of core.spaceOf(dir).store.read('groups').data.groups) {
      if (!ids.has(raw.id)) continue;
      const group = normalizeGroup(raw);
      for (const member of group.members) out.set(member, group);
    }
    return out;
  }

  function leaseMapForDir(dir: string, excludeWorkerId?: string) {
    return withLeaseRows(core, dir, (rows) => {
      const map = new Map<string, { holder: NodeLeaseHolder; preemptable: boolean }>();
      const byGroup = new Map(rows.locks.map((row) => [row.id, row]));
      for (const [id, group] of lockedMembers(dir, rows.locks)) {
        const holder = holderOfGroup(group, byGroup.get(group.id));
        if (
          holder.workerId !== excludeWorkerId ||
          byGroup.get(group.id)?.token !== locks.tokenOf(locks.get(entryKey(dir, group.id)))
        )
          map.set(id, { holder, preemptable: true });
      }
      for (const entry of rows.nodeLeases) {
        if (
          entry.holder.workerId !== excludeWorkerId ||
          entry.token !== nodeLeases.tokenOf(nodeLeases.get(entryKey(dir, entry.nodeId)))
        )
          map.set(entry.nodeId, { holder: entry.holder, preemptable: entry.preemptable });
      }
      return map;
    });
  }

  /** 这些节点里哪些正被持租约 / 锁住的组占着。 */
  function lockedBy(dirArg: string, nodeIds: string[], excludeWorkerId?: string): LockedByEntry[] {
    const dir = core.spaceOf(dirArg).dir;
    const ids = new Set((nodeIds || []).filter(Boolean).map(String));
    if (!ids.size) return [];
    const active = withLeaseRows(core, dir, (rows) => rows);
    if (!active.locks.length && !active.nodeLeases.length) return [];
    const allGroups = core.spaceOf(dir).store.read('groups').data.groups.map(normalizeGroup);
    const groupById = new Map(allGroups.map((g) => [g.id, g]));
    const byWorker = new Map<
      string,
      { group: ProjectGroup; nodes: string[]; holder: NodeLeaseHolder; lease: NodeLease }
    >();
    const coveredGroups = new Set<string>();
    for (const entry of active.nodeLeases) {
      const id = entry.nodeId;
      if (!ids.has(id)) continue;
      if (
        entry.holder.workerId === excludeWorkerId &&
        entry.token === nodeLeases.tokenOf(nodeLeases.get(entryKey(dir, id)))
      )
        continue;
      if (entry.holder.groupId) coveredGroups.add(entry.holder.groupId);
      let row = byWorker.get(entry.holder.workerId);
      if (!row) {
        const grp =
          (entry.holder.groupId && groupById.get(entry.holder.groupId)) ||
          ({ id: entry.holder.workerId, label: entry.holder.label } as ProjectGroup);
        row = { group: grp, nodes: [], holder: { ...entry.holder }, lease: toPublicLease(entry) };
        byWorker.set(entry.holder.workerId, row);
      }
      row.nodes.push(id);
    }
    const out: LockedByEntry[] = [...byWorker.values()];
    for (const lock of active.locks) {
      const g = groupById.get(lock.id);
      if (!g || coveredGroups.has(g.id)) continue;
      const holder = holderOfGroup(g, lock);
      if (
        holder.workerId === excludeWorkerId &&
        lock.token === locks.tokenOf(locks.get(entryKey(dir, g.id)))
      )
        continue;
      const hit = g.members.filter((m) => ids.has(m));
      if (hit.length) out.push({ group: { ...g, lock: lockView(lock) }, nodes: hit, holder });
    }
    return out;
  }

  const assertUnlocked = (dir: string, g: ProjectGroup, extraNodeIds: string[] = []) => {
    const l = lockOf(dir, g.id);
    if (l) throw lockedErr(g, l);
    const checkIds = extraNodeIds.length
      ? [...new Set([...g.members, ...extraNodeIds])]
      : g.members;
    const conflicts = lockedBy(dir, checkIds);
    if (conflicts.length) {
      const first = conflicts[0];
      if (first.holder)
        throw leaseConflictErr(first.holder, first.nodes, first.lease?.preemptable ?? true);
      throw lockedErr(first.group, first.group?.lock);
    }
  };

  // Read and revoke one generation under the same workspace publication lock.
  function revokeClaims(
    dir: string,
    target: { nodeIds?: string[]; workerId?: string; groupId?: string },
  ) {
    const nodes = new Set(target.nodeIds);
    const groupIds = new Set<string>();
    const workerIds = new Set<string>();
    if (target.groupId) groupIds.add(target.groupId);
    const revoked = withLeaseRows(core, dir, (rows) => {
      const owners = new Set<string>();
      const ownerKey = (pid: number, worker: string) => pid + '\u0000' + worker;
      const selectWorker = (pid: number, worker: string) => {
        owners.add(ownerKey(pid, worker));
        workerIds.add(worker);
      };
      if (nodes.size) {
        for (const [nodeId, group] of lockedMembers(dir, rows.locks))
          if (nodes.has(nodeId)) groupIds.add(group.id);
      }
      for (const { pid, nodeId, holder } of rows.nodeLeases) {
        if (
          nodes.has(nodeId) ||
          holder.workerId === target.workerId ||
          (holder.groupId && groupIds.has(holder.groupId))
        ) {
          selectWorker(pid, holder.workerId);
          if (holder.groupId) groupIds.add(holder.groupId);
        }
      }
      const groupTokens = new Set<string>();
      for (const row of rows.locks) {
        const worker = row.run || row.owner || row.id;
        if (
          groupIds.has(row.id) ||
          owners.has(ownerKey(row.pid, worker)) ||
          (target.workerId && (worker === target.workerId || row.owner === target.workerId))
        ) {
          groupTokens.add(row.token);
          groupIds.add(row.id);
          selectWorker(row.pid, worker);
        }
      }
      const released = rows.nodeLeases.filter(
        ({ pid, holder }) =>
          owners.has(ownerKey(pid, holder.workerId)) ||
          (holder.groupId && groupIds.has(holder.groupId)),
      );
      const nodeTokens = new Set(released.map((row) => row.token));
      rows.locks = rows.locks.filter((row) => !groupTokens.has(row.token));
      rows.nodeLeases = rows.nodeLeases.filter((row) => !nodeTokens.has(row.token));
      return { groupTokens, released, nodeTokens };
    });
    const callbacks = new Set<() => void>();
    for (const [key, entry] of locks) {
      if (!locks.forgetRevoked(key, revoked.groupTokens)) continue;
      clearGroupTimers(entry);
      liveRuns.delete(key);
      if (entry.onExpire) callbacks.add(entry.onExpire);
    }
    for (const [key, entry] of nodeLeases) {
      if (!nodeLeases.forgetRevoked(key, revoked.nodeTokens)) continue;
      clearLeaseTimers(entry);
      if (entry.onExpire) callbacks.add(entry.onExpire);
    }
    return {
      groupIds,
      workerIds: [...workerIds],
      released: revoked.released.map((r) => r.nodeId),
      callbacks,
    };
  }

  function assertWorkerClaims(dir: string, workerId: string) {
    const dk = dirKey(dir);
    const active = withLeaseRows(
      core,
      dir,
      (rows) => new Set([...rows.locks, ...rows.nodeLeases].map((row) => row.token)),
    );
    let conflict: Error | undefined;
    for (const [key, lock] of locks) {
      const [root, id] = key.split('\u0000');
      if (
        root !== dk ||
        (lock.run || lock.owner || id) !== workerId ||
        active.has(locks.tokenOf(lock)!)
      )
        continue;
      expire(dir, id, lock);
      conflict = lockedErr(normalizeGroup({ id }), lock);
    }
    for (const lease of nodeLeases.values()) {
      if (
        dirKey(lease.dir) !== dk ||
        lease.holder.workerId !== workerId ||
        active.has(nodeLeases.tokenOf(lease)!)
      )
        continue;
      expireLease(dir, lease.nodeId, lease);
      conflict = leaseConflictErr(
        lease.holder,
        [lease.nodeId],
        lease.preemptable,
        '本轮写租约已失效',
      );
    }
    if (conflict) throw conflict;
  }

  function rebindDir(oldDir: string, newDir: string) {
    const prefix = entryKey(oldDir, '');
    for (const [key, lock] of [...locks]) {
      if (!key.startsWith(prefix)) continue;
      const next = entryKey(newDir, key.slice(prefix.length));
      locks.rekey(key, next);
      if (liveRuns.delete(key)) liveRuns.add(next);
      lock.rebind?.(newDir);
    }
    for (const [key, lease] of [...nodeLeases]) {
      if (!key.startsWith(prefix)) continue;
      clearLeaseTimers(lease);
      lease.dir = newDir;
      nodeLeases.rekey(key, entryKey(newDir, lease.nodeId));
      scheduleLeaseTimers(newDir, lease.nodeId, lease);
    }
  }

  function dropDir(dirArg: string) {
    let dk: string;
    try {
      dk = dirKey(core.spaceOf(dirArg).dir);
    } catch {
      dk = dirKey(dirArg);
    }
    for (const [k, l] of [...locks.entries()]) {
      if (l && k.startsWith(`${dk}\u0000`)) {
        clearGroupTimers(l);
        locks.delete(k);
        liveRuns.delete(k);
      }
    }
    for (const [k, entry] of [...nodeLeases.entries()]) {
      if (dirKey(entry.dir) === dk) {
        clearLeaseTimers(entry);
        nodeLeases.delete(k);
      }
    }
  }

  return {
    locks,
    nodeLeases,
    liveRuns,
    lockTtl,
    lockBeat,
    clearGroupTimers,
    clearLeaseTimers,
    safeDir,
    lockOf,
    revokeClaims,
    assertWorkerClaims,
    leaseOf,
    expire: guardTimer(expire),
    expireLease,
    scheduleLeaseTimers,
    list,
    get,
    lockedMembers,
    leaseMapForDir,
    lockedBy,
    assertUnlocked,
    dropDir,
    rebindDir,
  };
}

export type LockRegistry = ReturnType<typeof createLockRegistry>;
