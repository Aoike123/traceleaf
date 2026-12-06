import { uid } from '../storage/store.ts';
import { errorMessage } from '../../adapter/errors.ts';
import {
  dirKey,
  entryKey,
  holderOfGroup,
  leaseConflictErr,
  move,
  say,
  toPublicLease,
} from './types.ts';
import type {
  AcquireNodeLeaseOptions,
  GroupMutateFn,
  GroupsCorePort,
  InternalLease,
  NodeLease,
  NodeLeaseHolder,
} from './types.ts';
import type { LockRegistry } from './locks.ts';

export function createLeaseOps({
  core,
  mutate,
  log,
  registry,
}: {
  core: GroupsCorePort;
  mutate: GroupMutateFn;
  log: (message: string) => void;
  registry: LockRegistry;
}) {
  const {
    locks,
    nodeLeases,
    lockTtl,
    clearLeaseTimers,
    safeDir,
    lockOf,
    leaseOf,
    expireLease,
    scheduleLeaseTimers,
    lockedMembers,
    lockedBy,
  } = registry;

  const leases = {
    assertWorkerClaims: registry.assertWorkerClaims,
    acquireOrAssert(
      dirArg: string,
      nodeIds: string[],
      holder: NodeLeaseHolder,
      opts: { alive?: () => boolean; onExpire?: () => void } = {},
    ): NodeLease[] {
      const dir = core.spaceOf(dirArg).dir;
      return core.spaceOf(dir).store.withPublication(() => {
        registry.assertWorkerClaims(dir, holder.workerId);
        const dk = dirKey(dir);
        const ids = [...new Set((nodeIds || []).map(String).filter(Boolean))];
        if (!ids.length) return [];
        // Pass 1: 原子检查全部目标节点（含 NodeLease 与遗留组锁），任一冲突立即抛 423（不修改任何状态）
        const conflicts: Array<{ id: string; holder: NodeLeaseHolder; preemptable: boolean }> = [];
        for (const id of ids) {
          const cur = leaseOf(dir, id);
          if (
            cur &&
            (cur.holder.workerId !== holder.workerId || nodeLeases.get(entryKey(dir, id)) !== cur)
          ) {
            conflicts.push({ id, holder: cur.holder, preemptable: cur.preemptable });
          }
        }
        if (!conflicts.length) {
          const lm = lockedMembers(dir);
          for (const id of ids) {
            const g = lm.get(id);
            if (!g) continue;
            const gl = lockOf(dir, g.id);
            if (!gl) continue;
            const gh = holderOfGroup(g, gl);
            if (gh.workerId === holder.workerId && locks.get(entryKey(dir, g.id)) === gl) continue;
            conflicts.push({ id, holder: gh, preemptable: true });
          }
        }
        if (conflicts.length) {
          const firstHolder = conflicts[0].holder;
          const conflictIds = conflicts
            .filter((c) => c.holder.workerId === firstHolder.workerId)
            .map((c) => c.id);
          throw leaseConflictErr(firstHolder, conflictIds, conflicts[0].preemptable);
        }
        // Pass 2: 全部无冲突，原子写入或续期（同一 workerId 可重入）
        // 若调用方（如节点工具）未传 alive / onExpire，则从同一 workerId 在该目录已持有的活跃租约或组锁继承，
        // 避免后续懒获取的节点脱离原有 alive 心跳或吞掉 onExpire。
        let inheritedAlive = opts.alive;
        let inheritedOnExpire = opts.onExpire;
        if (inheritedAlive === undefined || inheritedOnExpire === undefined) {
          for (const e of [...nodeLeases.values()]) {
            if (dirKey(e.dir) !== dk || e.holder.workerId !== holder.workerId) continue;
            const active = leaseOf(dir, e.nodeId);
            if (!active) continue;
            if (inheritedAlive === undefined && active.alive !== undefined)
              inheritedAlive = active.alive;
            if (inheritedOnExpire === undefined && active.onExpire !== undefined)
              inheritedOnExpire = active.onExpire;
            if (inheritedAlive !== undefined && inheritedOnExpire !== undefined) break;
          }
        }
        if (inheritedAlive === undefined || inheritedOnExpire === undefined) {
          for (const [lk, gl] of [...locks.entries()]) {
            const [d, gid] = lk.split('\u0000');
            if (d !== dk) continue;
            const gw = gl.run || gl.owner || gid;
            if (gw !== holder.workerId && !(holder.groupId && gid === holder.groupId)) continue;
            const activeLock = lockOf(dir, gid);
            if (!activeLock) continue;
            if (inheritedAlive === undefined && activeLock.alive !== undefined)
              inheritedAlive = activeLock.alive;
            if (inheritedOnExpire === undefined && activeLock.onExpire !== undefined)
              inheritedOnExpire = activeLock.onExpire;
            if (inheritedAlive !== undefined && inheritedOnExpire !== undefined) break;
          }
        }
        const now = Date.now();
        const out: NodeLease[] = [];
        for (const id of ids) {
          const k = entryKey(dir, id);
          const cur = leaseOf(dir, id);
          if (cur && cur.holder.workerId === holder.workerId) {
            cur.until = now + lockTtl;
            if (nodeLeases.get(k) !== cur)
              throw leaseConflictErr(cur.holder, [id], cur.preemptable, '本轮写租约已失效');
            cur.holder = { ...cur.holder, ...holder };
            if (opts.alive !== undefined) cur.alive = opts.alive;
            else if (cur.alive === undefined && inheritedAlive !== undefined)
              cur.alive = inheritedAlive;
            if (opts.onExpire !== undefined) cur.onExpire = opts.onExpire;
            else if (cur.onExpire === undefined && inheritedOnExpire !== undefined)
              cur.onExpire = inheritedOnExpire;
            scheduleLeaseTimers(dir, id, cur);
            out.push(toPublicLease(cur));
          } else {
            const entry: InternalLease = {
              dir,
              nodeId: id,
              holder: { ...holder },
              since: now,
              until: now + lockTtl,
              preemptable: true,
              alive: inheritedAlive,
              onExpire: inheritedOnExpire,
            };
            nodeLeases.set(k, entry);
            scheduleLeaseTimers(dir, id, entry);
            out.push(toPublicLease(entry));
          }
        }
        return out;
      });
    },

    heartbeat(dirArg: string, workerId: string) {
      const dk = dirArg ? dirKey(safeDir(dirArg)) : '';
      const now = Date.now();
      for (const entry of [...nodeLeases.values()]) {
        if ((!dk || dirKey(entry.dir) === dk) && entry.holder.workerId === workerId) {
          if (entry.until <= now) expireLease(entry.dir, entry.nodeId, entry);
          else {
            entry.until = now + lockTtl;
            if (entry.ttlTimer) {
              clearTimeout(entry.ttlTimer);
              entry.ttlTimer = undefined;
            }
          }
        }
      }
    },

    releaseByWorker(workerId: string, dirArg?: string) {
      const dk = dirArg ? dirKey(safeDir(dirArg)) : '';
      const released: Array<{ dir: string; nodeId: string }> = [];
      for (const [k, entry] of [...nodeLeases.entries()]) {
        if (entry.holder.workerId === workerId && (!dk || dirKey(entry.dir) === dk)) {
          nodeLeases.delete(k);
          clearLeaseTimers(entry);
          released.push({ dir: entry.dir, nodeId: entry.nodeId });
        }
      }
      return released;
    },

    forceUnlock(
      dirArg: string,
      target: { nodeIds?: string[]; workerId?: string } = {},
      actor = 'human',
      why = '人强制解锁',
    ) {
      const dir = core.spaceOf(dirArg).dir;
      return core.spaceOf(dir).store.withPublication(() => {
        const { groupIds, workerIds, released, callbacks } = registry.revokeClaims(dir, target);
        if (groupIds.size) {
          try {
            mutate(
              dir,
              (gs) => {
                for (const x of gs) {
                  if (!groupIds.has(x.id)) continue;
                  if (x.state === 'running') move(x, 'paused', actor, why);
                  say(x, actor, `${why}；协作任务已中止`, 'system');
                }
              },
              { actor, op: 'groups:unlock' },
            );
          } catch (e: unknown) {
            log(`强制解锁更新组状态失败：${errorMessage(e)}`);
          }
        }
        for (const cb of callbacks) {
          try {
            cb();
          } catch {
            /* 忽略 */
          }
        }
        return { released, workerIds };
      });
    },

    list(dirArg?: string): NodeLease[] {
      let dk = '';
      if (dirArg) {
        try {
          dk = dirKey(core.spaceOf(dirArg).dir);
        } catch {
          dk = dirKey(dirArg);
        }
      }
      const out: NodeLease[] = [];
      for (const entry of [...nodeLeases.values()]) {
        if (dk && dirKey(entry.dir) !== dk) continue;
        const live = leaseOf(entry.dir, entry.nodeId);
        if (live) out.push(toPublicLease(live));
      }
      return out;
    },

    lockedBy(dirArg: string, nodeIds: string[], excludeWorkerId?: string) {
      return lockedBy(dirArg, nodeIds, excludeWorkerId);
    },
  };

  function acquireNodeLease(dirArg: string, nodeIds: string[], opts: AcquireNodeLeaseOptions = {}) {
    const holder: NodeLeaseHolder = opts.holder || {
      workerId: String(opts.workerId || opts.owner || uid('w')),
      kind:
        opts.kind ||
        (opts.groupId ? 'dispatch-group' : opts.commentId ? 'comment' : 'dispatch-node'),
      label: String(opts.label || opts.owner || opts.workerId || 'worker'),
      ...(opts.groupId ? { groupId: opts.groupId } : {}),
      ...(opts.commentId ? { commentId: opts.commentId } : {}),
      ...(opts.sessionId ? { sessionId: opts.sessionId } : {}),
    };
    const acquired = leases.acquireOrAssert(dirArg, nodeIds, holder, {
      alive: opts.alive,
      onExpire: opts.onExpire,
    });
    const dir = core.spaceOf(dirArg).dir;
    const acquiredEntries = acquired.map((l) => nodeLeases.get(entryKey(dir, l.nodeId)));
    return {
      until: acquired[0]?.until ?? Date.now() + lockTtl,
      leases: acquired,
      release() {
        for (const lease of acquiredEntries) {
          if (!lease) continue;
          const k = entryKey(lease.dir, lease.nodeId);
          const cur = nodeLeases.get(k);
          if (cur === lease && cur.holder.workerId === holder.workerId) {
            nodeLeases.delete(k);
            clearLeaseTimers(cur);
          }
        }
      },
    };
  }

  return { leases, acquireNodeLease };
}

export type LeaseOps = ReturnType<typeof createLeaseOps>;
