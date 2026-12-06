// 组与调度（M5）：工作区状态 groups.json
//
//   group = { id, label, members: [节点 id], state, actor, reason?, criteria: [{ id, text }],
//             review?: { verdict: 'pass' | 'return', items: [{ criterion, ok, note }], reason, actor, at },
//             thread: [{ at, actor, text, kind? }], round, createdAt, updatedAt }
//
// - 组就是一组节点：members 是完整成员，不跟任何文件夹同步。从文件树拖一个文件夹到画布 = 用当时的第一层文件建一个组
//   （一次性快照，见 createFromFolder）；之后增删改文件不影响成员。
// - 组是子 agent 的工作单元：可写 = 成员；可读 = 成员 + 从每个成员按节点类型的 trace 规则上溯（shared/trace.mjs）。
// - 状态机只存当前状态 + actor：
//     idle 空闲 → queued 待调度 → running 进行中(actor) → review 待验收 → passed 已通过 | returned 已退回(原因) → queued …
//     running 可暂停 → paused（人打断 / 锁超时 / 宿主重启），之后重新派活继续。
// - 排他锁只在宿主进程内存里：持锁的是一次子 agent 运行；运行活着 host 每 10s 续期，超时 30s 自动释放并把组标成「已暂停」。
//   宿主重启 = 运行都没了，落盘里还是 running 的组在下次读取时改成 paused（不靠落盘的锁判断）。
// - 锁住期间人不能改成员、不能对成员加批注；人可以确认后强制解锁（子 agent 被中止）。

import type { ProjectGroup } from './storage/types.ts';
import {
  GROUP_STATES,
  GROUP_STATE_KEYS,
  LOCK_BEAT,
  LOCK_TTL,
  canMove,
  createGroupMutator,
  leaseConflictErr,
  lockView,
} from './groups/types.ts';
import type {
  GroupReviewInput,
  GroupsCorePort,
  LeaseConflictPayload,
  NodeLease,
  NodeLeaseHolder,
} from './groups/types.ts';
import { groupScope, subagentPatchError } from './groups/scope.ts';
import { createLockRegistry } from './groups/locks.ts';
import { createLeaseOps } from './groups/leases.ts';
import { createGroupDispatch } from './groups/dispatch.ts';
import { createGroupStore } from './groups/store.ts';
import { createHumanGuards } from './groups/guards.ts';

export {
  GROUP_STATES,
  GROUP_STATE_KEYS,
  canMove,
  LOCK_BEAT,
  LOCK_TTL,
  leaseConflictErr,
  groupScope,
  subagentPatchError,
};
export type { NodeLeaseHolder, NodeLease, LeaseConflictPayload, GroupsCorePort };

/**
 * @param {{ core: any, log?: Function, lockTtl?: number, lockBeat?: number }} deps
 *   lockTtl / lockBeat 只给测试缩短时间用；默认 30s / 10s。
 *   core.spaceOf(dir) → { dir, store }；core.canvasOf(dir)；core.typesOf()；core.push(ev, data)
 */
export function createGroups({
  core,
  log = (_message: string) => {},
  lockTtl = LOCK_TTL,
  lockBeat = LOCK_BEAT,
}: {
  core: GroupsCorePort;
  log?: (message: string) => void;
  lockTtl?: number;
  lockBeat?: number;
}) {
  const mutate = createGroupMutator(core);
  const registry = createLockRegistry({ core, mutate, log, lockTtl, lockBeat });
  const leaseOps = createLeaseOps({ core, mutate, log, registry });
  const dispatch = createGroupDispatch({ core, mutate, log, registry, leaseOps });
  const store = createGroupStore({ core, mutate, log, registry });
  const guards = createHumanGuards({ core, registry });

  core?.setGuards?.({ data: guards.guardHumanData, fsOp: guards.guardHumanFsOp });

  // 对外给的组就是落盘里的组：成员全量，没有文件夹推导
  const fresh = (dirArg: string, g: ProjectGroup | null | undefined) =>
    g ? registry.get(dirArg, g.id).group : g;

  return {
    list: registry.list,
    get: registry.get,
    create: store.create,
    withRequestBinding: core.withRequestBinding,
    createFromFolderSync: store.createFromFolder,
    createFromFolder: async (...args: Parameters<typeof store.createFromFolder>) =>
      store.createFromFolder(...args),
    update: store.update,
    remove: store.remove,
    adopt: dispatch.adopt,
    begin: dispatch.begin,
    setState: (d: string, ...args: [id: string, to: string, actor?: string, reason?: string]) =>
      fresh(d, store.setState(d, ...args)),
    review: (d: string, ...args: [id: string, input?: GroupReviewInput, actor?: string]) =>
      fresh(d, store.review(d, ...args)),
    forceUnlock: (d: string, ...args: [id: string, actor?: string, why?: string]) =>
      fresh(d, dispatch.forceUnlock(d, ...args)),
    guardHumanPatch: guards.guardHumanPatch,
    guardHumanAsset: guards.guardHumanAsset,
    guardHumanData: guards.guardHumanData,
    guardHumanFsOp: guards.guardHumanFsOp,
    lockedBy: registry.lockedBy,
    leases: leaseOps.leases,
    acquireNodeLease: leaseOps.acquireNodeLease,
    dropDir: registry.dropDir,
    rebindDir: registry.rebindDir,
    lockOf: (dir: string, id: string) => lockView(registry.lockOf(core.spaceOf(dir).dir, id)),
  };
}
