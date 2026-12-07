import type { RunningTaskSeed } from '../contracts/os.ts';
import type { BridgeStatus } from '../lib/bridge.ts';
import type { BrowserSessionSnapshot } from '../lib/bridge/platform.ts';

export type ActivityCategory =
  | 'subagent'
  | 'review'
  | 'file'
  | 'terminal'
  | 'task'
  | 'artifact';

export interface ActivitySummaryItem {
  id: string;
  category: ActivityCategory;
  title: string;
  meta?: string;
  actionLabel?: string;
  onAction?: () => void;
}

export interface ActivitySummaryInput {
  subagentsCount?: number;
  reviewStats?: { additions: number; deletions: number } | null;
  filesCount?: number;
  terminalCount?: number;
  tasksCount?: number;
  activeTaskIds?: readonly string[];
  artifactsCount?: number;
  items?: readonly ActivitySummaryItem[];
}

export interface DeduplicatedWorkspaceActivity {
  activeTaskIds: string[];
  taskCount: number;
  subagentsCount: number;
  filesCount: number;
  terminalCount: number;
  artifactsCount: number;
  reviewAdditions: number;
  reviewDeletions: number;
  reviewTotal: number;
  items: ActivitySummaryItem[];
  hasContent: boolean;
}

export function deduplicateWorkspaceActivity(params: {
  summary?: ActivitySummaryInput | null;
  runningTasks?: ReadonlyArray<Pick<RunningTaskSeed, 'id' | 'title' | 'subtitle'>>;
  runningTaskIds?: readonly string[];
}): DeduplicatedWorkspaceActivity {
  const { summary, runningTasks = [], runningTaskIds = [] } = params;
  const taskIdSet = new Set<string>();
  for (const id of summary?.activeTaskIds ?? []) {
    if (id.trim()) taskIdSet.add(id.trim());
  }
  for (const task of runningTasks) {
    if (task.id.trim()) taskIdSet.add(task.id.trim());
  }
  for (const id of runningTaskIds) {
    if (id.trim()) taskIdSet.add(id.trim());
  }

  const dedupedItems = new Map<string, ActivitySummaryItem>();
  for (const item of summary?.items ?? []) {
    if (!item.id) continue;
    if (item.category === 'task') {
      const normalizedTaskId = item.id.replace(/^task:/, '').trim();
      if (normalizedTaskId) taskIdSet.add(normalizedTaskId);
    }
    if (!dedupedItems.has(item.id)) {
      dedupedItems.set(item.id, item);
    }
  }

  for (const task of runningTasks) {
    const taskItemId = `task:${task.id}`;
    if (!dedupedItems.has(taskItemId) && !dedupedItems.has(task.id)) {
      dedupedItems.set(taskItemId, {
        id: taskItemId,
        category: 'task',
        title: task.title,
        meta: task.subtitle,
      });
    }
  }

  const taskCount =
    taskIdSet.size > 0
      ? taskIdSet.size
      : Math.max(0, summary?.tasksCount ?? 0);
  const subagentsCount = Math.max(0, summary?.subagentsCount ?? 0);
  const filesCount = Math.max(0, summary?.filesCount ?? 0);
  const terminalCount = Math.max(0, summary?.terminalCount ?? 0);
  const artifactsCount = Math.max(0, summary?.artifactsCount ?? 0);
  const reviewAdditions = Math.max(0, summary?.reviewStats?.additions ?? 0);
  const reviewDeletions = Math.max(0, summary?.reviewStats?.deletions ?? 0);
  const reviewTotal = reviewAdditions + reviewDeletions;
  const items = Array.from(dedupedItems.values());

  const hasContent =
    taskCount > 0 ||
    subagentsCount > 0 ||
    reviewTotal > 0 ||
    filesCount > 0 ||
    terminalCount > 0 ||
    artifactsCount > 0 ||
    items.length > 0;

  return {
    activeTaskIds: Array.from(taskIdSet),
    taskCount,
    subagentsCount,
    filesCount,
    terminalCount,
    artifactsCount,
    reviewAdditions,
    reviewDeletions,
    reviewTotal,
    items,
    hasContent,
  };
}

export function describeBridgeStatus(
  status: BridgeStatus,
  bridgeError?: string,
): { dotClass: string; label: string; title?: string } {
  switch (status) {
    case 'connected':
      return { dotClass: 'is-ok', label: '内核已连接' };
    case 'connecting':
      return { dotClass: 'is-warn', label: '正在连接内核…' };
    case 'error':
      return {
        dotClass: 'is-crit',
        label: '内核连接失败',
        title: bridgeError || '桌面内核初始化失败',
      };
    case 'preview':
    default:
      return {
        dotClass: 'is-idle',
        label: '预览模式',
        title: '浏览器预览模式（未连接桌面内核）',
      };
  }
}

export type BrowserOpenDecision = 'collapse' | 'inspect_session';

export function resolveBrowserTriggerAction(expanded: boolean): BrowserOpenDecision {
  return expanded ? 'collapse' : 'inspect_session';
}

export function isLiveBrowserSessionVisible(
  session: BrowserSessionSnapshot | null,
  running = false,
): session is BrowserSessionSnapshot {
  return Boolean(
    session?.visible &&
      (running || session.mode !== 'agent' || session.loading || session.pending_approval ||
        (session.url && session.url !== 'about:blank')),
  );
}
