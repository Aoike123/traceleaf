import { err } from '../storage/store.ts';
import { errorMessage } from '../../adapter/errors.ts';
import {
  MEMBERS_MAX,
  dirKey,
  entryKey,
  holderOfGroup,
  leaseConflictErr,
  lockedErr,
  move,
  normalizeGroup,
  say,
  stateLabel,
} from './types.ts';
import type {
  BeginInput,
  GroupMutateFn,
  GroupsCorePort,
  LockEntry,
  NodeLeaseHolder,
} from './types.ts';
import type { LockRegistry } from './locks.ts';
import type { LeaseOps } from './leases.ts';

export function createGroupDispatch({
  core,
  mutate,
  log,
  registry,
  leaseOps,
}: {
  core: GroupsCorePort;
  mutate: GroupMutateFn;
  log: (message: string) => void;
  registry: LockRegistry;
  leaseOps: LeaseOps;
}) {
  const {
    locks,
    nodeLeases,
    liveRuns,
    lockTtl,
    lockBeat,
    clearGroupTimers,
    clearLeaseTimers,
    lockOf,
    expire,
  } = registry;
  const { leases } = leaseOps;

  /** 持锁的子 agent 新建了节点：直接进组（不检查锁——锁就是它自己的）。 */
  function adopt(dirArg: string, id: string, nodeIds: string[]) {
    if (!Array.isArray(nodeIds) || nodeIds.some((n) => typeof n !== 'string'))
      throw err(400, 'nodeIds 必须是字符串数组');
    const cleanIds = nodeIds.filter(Boolean);
    const dir = core.spaceOf(dirArg).dir;
    const g = mutate(
      dir,
      (gs) => {
        const x = gs.find((item) => item.id === id);
        if (!x) return null;
        x.members = [...new Set([...x.members, ...cleanIds])].slice(0, MEMBERS_MAX);
        x.updatedAt = Date.now();
        return x;
      },
      { actor: 'subagent', op: 'groups:adopt' },
    );
    const l = lockOf(dir, id);
    if (g && l && cleanIds.length) {
      const holder = holderOfGroup(g, l);
      leases.acquireOrAssert(dir, cleanIds, holder, { alive: l.alive, onExpire: l.onExpire });
    }
    return g;
  }

  /**
   * 开始一次运行：组 → running、加锁、启动心跳。alive() 返回 false 时不再续期（锁随之超时）。
   * @returns {{ release: (outcome: 'review' | 'queued' | 'paused', note?: string) => void }}
   */
  function begin(dirArg: string, id: string, input: BeginInput = {}) {
    if (!input || typeof input !== 'object' || Array.isArray(input))
      throw err(400, '启动参数必须是对象');
    const { owner, run, alive = () => true, onExpire } = input;
    if (typeof alive !== 'function') throw err(400, 'alive 必须是函数');
    let dir = core.spaceOf(dirArg).dir;
    let k = entryKey(dir, id);
    const curLock = lockOf(dir, id);
    if (curLock) {
      const curGroup = (core.spaceOf(dir).store.read('groups').data.groups || [])
        .map(normalizeGroup)
        .find((x) => x.id === id);
      if (curGroup) throw lockedErr(curGroup, curLock);
      throw err(423, '该分组正在由协作任务修改中，请稍候');
    }
    const existingGroup = (core.spaceOf(dir).store.read('groups').data.groups || [])
      .map(normalizeGroup)
      .find((x) => x.id === id);
    if (!existingGroup) throw err(404, `没有这个组：${id}`);
    const workerId = run || owner || id;
    const holder: NodeLeaseHolder = {
      workerId,
      kind: 'dispatch-group',
      label: existingGroup.label,
      groupId: existingGroup.id,
      ...(owner ? { sessionId: owner } : {}),
    };
    const conflicts = leases.lockedBy(dir, existingGroup.members, workerId);
    if (conflicts.length) {
      const first = conflicts[0];
      if (first.holder)
        throw leaseConflictErr(first.holder, first.nodes, first.lease?.preemptable ?? true);
      throw lockedErr(first.group, first.group?.lock);
    }

    let fired = false;
    const onceOnExpire = onExpire
      ? () => {
          if (fired) return;
          fired = true;
          onExpire();
        }
      : undefined;

    mutate(
      dir,
      (gs) => {
        const g = gs.find((x) => x.id === id);
        if (!g) throw err(404, `没有这个组：${id}`);
        if (!['queued', 'paused', 'returned'].includes(g.state))
          throw err(
            409,
            `组「${g.label}」现在是「${stateLabel(g.state)}」，要先放进「待调度」才能派活`,
          );
        move(g, 'running', owner || 'subagent');
        g.round += 1;
        say(g, 'host', `第 ${g.round} 轮协作开始`, 'state');
      },
      { actor: 'host', op: 'groups:begin' },
    );

    const now = Date.now();
    const l: LockEntry = {
      rebind(nextDir) {
        dir = nextDir;
        k = entryKey(dir, id);
      },
      owner: owner || 'subagent',
      run: workerId,
      since: now,
      until: now + lockTtl,
      alive,
      onExpire: onceOnExpire,
    };
    const checkGroup = () => {
      if (locks.get(k) !== l) {
        clearGroupTimers(l);
        return;
      }
      const isAlive = alive ? !!alive() : true;
      const t = Date.now();
      if (isAlive) {
        l.until = t + lockTtl;
        if (l.ttlTimer) {
          clearTimeout(l.ttlTimer);
          l.ttlTimer = undefined;
        }
        return;
      }
      if (t >= l.until) {
        expire(dir, id, l);
        return;
      }
      const remaining = l.until - t;
      if (remaining <= lockBeat && !l.ttlTimer) {
        l.ttlTimer = setTimeout(
          () => {
            l.ttlTimer = undefined;
            if (locks.get(k) !== l) return;
            if (!(alive ? !!alive() : true) && Date.now() >= l.until) expire(dir, id, l);
          },
          Math.max(1, remaining),
        );
        l.ttlTimer.unref?.();
      }
    };
    l.timer = setInterval(checkGroup, lockBeat);
    l.timer.unref?.();
    locks.set(k, l);
    liveRuns.add(k);
    try {
      leases.acquireOrAssert(dir, existingGroup.members, holder, { alive, onExpire: onceOnExpire });
    } catch (e: unknown) {
      clearGroupTimers(l);
      locks.delete(k);
      liveRuns.delete(k);
      throw e;
    }
    let done = false;
    return {
      release(outcome = 'review', note = '') {
        return core.spaceOf(dir).store.withPublication(() => {
          if (done) return;
          const held = locks.get(k) === l && lockOf(dir, id) === l;
          done = true;
          clearGroupTimers(l);
          l.onExpire = undefined;
          if (!held) return;
          locks.delete(k);
          liveRuns.delete(k);
          leases.releaseByWorker(workerId, dir);
          const dk = dirKey(dir);
          for (const [lk, entry] of [...nodeLeases.entries()]) {
            if (dirKey(entry.dir) === dk && entry.holder.groupId === id) {
              nodeLeases.delete(lk);
              clearLeaseTimers(entry);
            }
          }
          try {
            mutate(
              dir,
              (gs) => {
                const g = gs.find((x) => x.id === id);
                if (!g || g.state !== 'running') return; // 已被强制解锁 / 超时处理过
                move(g, outcome, 'host', outcome === 'review' ? '' : note);
                if (note)
                  say(
                    g,
                    outcome === 'review' ? 'subagent' : 'host',
                    note,
                    outcome === 'review' ? 'report' : 'system',
                  );
              },
              { actor: 'host', op: `groups:end-${outcome}` },
            );
          } catch (e: unknown) {
            log(`组运行收尾失败：${errorMessage(e)}`);
          }
        });
      },
    };
  }

  /** 人确认后强制解锁 / 暂停：释放锁、组 → paused，回调 abort（中止子 agent）。 */
  function forceUnlock(dirArg: string, id: string, actor = 'human', why = '人强制解锁') {
    const dir = core.spaceOf(dirArg).dir;
    return core.spaceOf(dir).store.withPublication(() => {
      const { workerIds, callbacks } = registry.revokeClaims(dir, { groupId: id });
      const g = mutate(
        dir,
        (gs) => {
          const x = gs.find((y) => y.id === id);
          if (!x) throw err(404, `没有这个组：${id}`);
          if (x.state === 'running') move(x, 'paused', actor, why);
          say(x, actor, `${why}${workerIds.length ? '；协作任务已中止' : ''}`, 'system');
          return x;
        },
        { actor, op: 'groups:unlock' },
      );
      for (const cb of callbacks) {
        try {
          cb();
        } catch {
          /* 忽略 */
        }
      }
      return g;
    });
  }

  return {
    adopt,
    begin: (dir: string, id: string, input?: BeginInput) =>
      core.spaceOf(dir).store.withPublication(() => begin(dir, id, input)),
    forceUnlock,
  };
}
