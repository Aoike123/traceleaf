import path from 'node:path';
import { GROUP_STATES, GROUP_STATE_KEYS, canMove } from '../../shared/groups.ts';
import { err, uid } from '../storage/store.ts';
import type { ProjectStore } from '../storage/store.ts';
import type { ProjectFs } from '../storage/fsops.ts';
import type {
  CanvasData,
  CanvasPatch,
  GroupLockView,
  GroupThreadEntry,
  ProjectGroup,
} from '../storage/types.ts';

// 状态表在 shared/groups.mjs（客户端组管理也读这一份）；这里原样导出，group-tools 继续从 groups.mjs 取
export { GROUP_STATES, GROUP_STATE_KEYS, canMove };

export const LOCK_BEAT = 10 * 1000;
export const LOCK_TTL = 30 * 1000;
export const LABEL_MAX = 80;
export const TEXT_MAX = 2000;
export const THREAD_KEEP = 200;
export const CRITERIA_MAX = 20;
export const MEMBERS_MAX = 200;
export const SKIP = /^(\.|node_modules$|__pycache__$)/;

export interface NodeLeaseHolder {
  workerId: string;
  kind: 'dispatch-group' | 'dispatch-node' | 'comment';
  label: string;
  groupId?: string;
  commentId?: string;
  sessionId?: string;
}

export interface NodeLease {
  dir: string;
  nodeId: string;
  holder: NodeLeaseHolder;
  since: number;
  until: number;
  preemptable: boolean;
}

export interface LeaseConflictPayload {
  code: 'LEASE_CONFLICT';
  error: string;
  holder: NodeLeaseHolder;
  nodeIds: string[];
  preemptable: boolean;
}

export interface GroupsCorePort {
  lookupStateDir?(dir: string): string | null;
  readGroups?(dir: string): { dir: string; groups: ProjectGroup[] };
  spaceOf(dirArg?: unknown): { dir: string; store: ProjectStore; fs?: ProjectFs };
  canvasOf(dirArg?: unknown): { dir?: string; canvas: CanvasData };
  withRequestBinding<T>(query: Record<string, string>, run: () => T): T;
  applyCanvasPatch(
    dirArg: unknown,
    patch: CanvasPatch,
    opts?: { actor?: string; guard?: boolean },
  ): { created?: string[]; [key: string]: unknown };
  push(event: string, data: unknown): void;
  onCommentsRemoved?(dir: string, commentIds: string[]): void;
  setGuards?(guards: {
    data?: (dir: string, name: string, nextData: unknown, curData: unknown) => void;
    fsOp?: (dir: string, item: unknown) => void;
  }): void;
}

export interface LockEntry extends GroupLockView {
  rebind?: (dir: string) => void;
  timer?: NodeJS.Timeout;
  ttlTimer?: NodeJS.Timeout;
  alive?: () => boolean;
  onExpire?: () => void;
}

export interface InternalLease extends NodeLease {
  alive?: () => boolean;
  onExpire?: () => void;
  beatTimer?: NodeJS.Timeout;
  ttlTimer?: NodeJS.Timeout;
}

export interface GroupCreateInput {
  label?: unknown;
  members?: string[];
  criteria?: unknown[];
}

export interface GroupUpdateInput {
  addMembers?: string[];
  members?: string[];
  removeMembers?: string[];
  label?: string;
  criteria?: unknown[];
}

export interface GroupReviewInput {
  verdict?: 'pass' | 'return';
  items?: Array<{ criterion?: string; ok?: unknown; note?: unknown }>;
  reason?: string;
}

export interface BeginInput {
  owner?: string;
  run?: string;
  alive?: () => boolean;
  onExpire?: () => void;
}

export interface AcquireNodeLeaseOptions {
  owner?: string;
  workerId?: string;
  kind?: NodeLeaseHolder['kind'];
  label?: string;
  groupId?: string;
  commentId?: string;
  sessionId?: string;
  holder?: NodeLeaseHolder;
  alive?: () => boolean;
  onExpire?: () => void;
}

export interface LockedByEntry {
  group: ProjectGroup;
  nodes: string[];
  holder?: NodeLeaseHolder;
  lease?: NodeLease;
}

export type GroupMutateFn = <T>(
  dir: string,
  fn: (groups: ProjectGroup[], now: number) => T,
  opts?: { actor?: string; op?: string },
) => T;

export const stateLabel = (s: string) => (GROUP_STATES as Record<string, string>)[s] ?? s;

export const text = (v: unknown, max: number) =>
  String(v ?? '')
    .replace(/\r\n/g, '\n')
    .trim()
    .slice(0, max);

export const assetKey = (rel: string) => (process.platform === 'win32' ? rel.toLowerCase() : rel);

export const dirKey = (dir: string) => {
  const resolved = path.resolve(String(dir || ''));
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
};

export const entryKey = (dir: string, id: string) => `${dirKey(dir)}\u0000${id}`;

export function leaseConflictErr(
  holder: NodeLeaseHolder,
  nodeIds: string[],
  preemptable = true,
  message?: string,
) {
  const msg =
    message ||
    `节点（${nodeIds.join('、')}）正在由「${holder.label || holder.workerId}」修改（写租约锁定），请等待完成或强制解锁`;
  return err(423, msg, { code: 'LEASE_CONFLICT', holder, nodeIds, preemptable });
}

export const holderOfGroup = (g: ProjectGroup, l?: GroupLockView | null): NodeLeaseHolder => ({
  workerId: String(l?.run || l?.owner || g.id),
  kind: 'dispatch-group',
  label: g.label,
  groupId: g.id,
  ...(l?.owner && l.owner !== 'subagent' ? { sessionId: l.owner } : {}),
});

export const lockedErr = (g: ProjectGroup, l?: GroupLockView | null) =>
  leaseConflictErr(
    holderOfGroup(g, l),
    g.members?.length ? g.members : [g.id],
    true,
    `组「${g.label}」正在由协作任务修改（已锁定）。请先在组管理里暂停或强制解锁，再改。`,
  );

export const toPublicLease = (l: InternalLease): NodeLease => ({
  dir: l.dir,
  nodeId: l.nodeId,
  holder: { ...l.holder },
  since: l.since,
  until: l.until,
  preemptable: l.preemptable,
});

export const lockView = (l: LockEntry | null): GroupLockView | null =>
  l ? { owner: l.owner, run: l.run, since: l.since, until: l.until } : null;

export function normalizeGroup(raw: unknown): ProjectGroup {
  const g: Record<string, unknown> =
    raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {};
  const rawState = String(g.state || '');
  const state = Object.hasOwn(GROUP_STATES, rawState) ? rawState : 'idle';
  const criteria = (Array.isArray(g.criteria) ? g.criteria : [])
    .map((criteria: unknown, i: number) => {
      if (typeof criteria === 'string') return { id: `c${i + 1}`, text: criteria };
      const item =
        criteria && typeof criteria === 'object' ? (criteria as Record<string, unknown>) : {};
      return { id: String(item.id || `c${i + 1}`), text: text(item.text, 300) };
    })
    .filter((criterion) => criterion.text)
    .slice(0, CRITERIA_MAX);
  return {
    id: String(g.id || uid('g')),
    label: text(g.label, LABEL_MAX) || '未命名组',
    members: [
      ...new Set((Array.isArray(g.members) ? g.members : []).map(String).filter(Boolean)),
    ].slice(0, MEMBERS_MAX),
    state,
    actor: text(g.actor, 80),
    ...(g.reason ? { reason: text(g.reason, TEXT_MAX) } : {}),
    criteria,
    ...(g.review && typeof g.review === 'object' ? { review: g.review } : {}),
    thread: (Array.isArray(g.thread) ? g.thread : []).slice(-THREAD_KEEP) as GroupThreadEntry[],
    round: Math.max(0, Math.floor(Number(g.round) || 0)),
    createdAt: Number(g.createdAt) || 0,
    updatedAt: Number(g.updatedAt) || 0,
  } as ProjectGroup;
}

export const say = (g: ProjectGroup, actor: string, t: unknown, kind?: string) => {
  g.thread.push({ at: Date.now(), actor, text: text(t, TEXT_MAX), ...(kind ? { kind } : {}) });
  if (g.thread.length > THREAD_KEEP) g.thread.splice(0, g.thread.length - THREAD_KEEP);
};

export function move(g: ProjectGroup, to: string, actor: string, reason?: string) {
  if (g.state === to) return;
  if (!canMove(g.state, to))
    throw err(
      409,
      `组「${g.label}」现在是「${stateLabel(g.state)}」，不能直接变成「${stateLabel(to)}」`,
    );
  g.state = to;
  g.actor = actor;
  if (reason) g.reason = text(reason, TEXT_MAX);
  else delete g.reason;
  g.updatedAt = Date.now();
}

export function createGroupMutator(core: GroupsCorePort): GroupMutateFn {
  function notify(dir: string) {
    core.push('changed', { dir, files: ['groups.json'] });
  }

  /** 读-改-写 groups.json；fn(groups, now) 原地改并返回结果。 */
  return function mutate<T>(
    dir: string,
    fn: (groups: ProjectGroup[], now: number) => T,
    { actor = 'human', op = 'groups' }: { actor?: string; op?: string } = {},
  ): T {
    const space = core.spaceOf(dir);
    const now = Date.now();
    const { result } = space.store.update(
      'groups',
      (d) => {
        d.groups = (Array.isArray(d.groups) ? d.groups : []).map(normalizeGroup);
        return fn(d.groups, now);
      },
      { actor, op },
    );
    notify(space.dir);
    return result;
  };
}
