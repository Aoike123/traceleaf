// 组的显示名与状态迁移（host 状态机 + client 组管理共用，避免两边各写一份）。
// 状态机：idle 空闲 → queued 待调度 → running 进行中 → review 待验收 → passed 已通过 | returned 已退回 → queued …
// running / review 只由派活进出；running 可暂停 → paused（人打断 / 锁超时 / 宿主重启）。
export const GROUP_STATES = {
  idle: '空闲',
  queued: '待调度',
  running: '进行中',
  paused: '已暂停',
  review: '待验收',
  passed: '已通过',
  returned: '已退回',
};
export type GroupState = keyof typeof GROUP_STATES;
export const GROUP_STATE_KEYS = Object.keys(GROUP_STATES);

const NEXT: Record<GroupState, readonly GroupState[]> = {
  idle: ['queued'],
  queued: ['idle', 'running'],
  running: ['paused', 'review', 'queued'],
  paused: ['queued', 'running', 'idle'],
  review: ['passed', 'returned'],
  passed: ['queued', 'idle'],
  returned: ['queued', 'running', 'idle'],
};
const isGroupState = (value: string): value is GroupState => Object.hasOwn(NEXT, value);
export const canMove = (from: string, to: string): boolean =>
  isGroupState(from) && (NEXT[from] as readonly string[]).includes(to);
