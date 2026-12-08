import type { RunningTaskSeed } from '../contracts/os.ts';
import type { BridgeStatus } from '../lib/bridge.ts';
import type { BrowserSessionSnapshot } from '../lib/bridge/platform.ts';

export const DARKROOM_PORTAL_ROOT_ID = 'vw-overlay-portal-root';

export function getOrCreateDarkroomPortalRoot(doc?: Document | null): HTMLElement | null {
  const targetDoc = doc ?? (typeof document !== 'undefined' ? document : null);
  if (!targetDoc || !targetDoc.body) return null;
  let root =
    targetDoc.getElementById(DARKROOM_PORTAL_ROOT_ID) ??
    targetDoc.getElementById('vw-portal-root');
  if (!root) {
    root = targetDoc.createElement('div');
    root.id = DARKROOM_PORTAL_ROOT_ID;
    root.className = 'vw-overlay-root';
    targetDoc.body.appendChild(root);
  } else if (!root.classList.contains('vw-overlay-root')) {
    root.classList.add('vw-overlay-root');
  }
  return root;
}

export function resolveSelectOpenMode(input: {
  detail?: number;
  isKeyboardKey?: boolean;
}): 'keyboard' | 'pointer' {
  if (input.isKeyboardKey || input.detail === 0) return 'keyboard';
  return 'pointer';
}

export interface ClampedMenuPosition {
  x: number;
  y: number;
}

export interface ContextMenuViewportBounds extends ClampedMenuPosition {
  maxWidth: number;
  maxHeight: number;
}

export function computeContextMenuMaxSize(
  viewportWidth: number,
  viewportHeight: number,
  margin = 8,
): { maxWidth: number; maxHeight: number } {
  const vw = Number.isFinite(viewportWidth) ? Math.max(0, viewportWidth) : 0;
  const vh = Number.isFinite(viewportHeight) ? Math.max(0, viewportHeight) : 0;
  const effectiveMarginX = vw > 0 ? Math.min(margin, vw / 2) : 0;
  const effectiveMarginY = vh > 0 ? Math.min(margin, vh / 2) : 0;
  return {
    maxWidth: Math.max(0, Math.round(vw - effectiveMarginX * 2)),
    maxHeight: Math.max(0, Math.round(vh - effectiveMarginY * 2)),
  };
}

export function clampContextMenuPosition(params: {
  x: number;
  y: number;
  menuWidth: number;
  menuHeight: number;
  viewportWidth: number;
  viewportHeight: number;
  margin?: number;
}): ClampedMenuPosition {
  const margin = params.margin ?? 8;
  const vw = Number.isFinite(params.viewportWidth) ? Math.max(0, params.viewportWidth) : 0;
  const vh = Number.isFinite(params.viewportHeight) ? Math.max(0, params.viewportHeight) : 0;
  const mw = Number.isFinite(params.menuWidth) ? Math.max(0, params.menuWidth) : 0;
  const mh = Number.isFinite(params.menuHeight) ? Math.max(0, params.menuHeight) : 0;
  const effectiveMarginX = vw > 0 ? Math.min(margin, vw / 2) : 0;
  const effectiveMarginY = vh > 0 ? Math.min(margin, vh / 2) : 0;
  const { maxWidth, maxHeight } = computeContextMenuMaxSize(vw, vh, margin);
  const clampedW = Math.min(mw, maxWidth);
  const clampedH = Math.min(mh, maxHeight);
  const maxX = Math.max(effectiveMarginX, vw - clampedW - effectiveMarginX);
  const maxY = Math.max(effectiveMarginY, vh - clampedH - effectiveMarginY);
  const safeX = Number.isFinite(params.x) ? params.x : effectiveMarginX;
  const safeY = Number.isFinite(params.y) ? params.y : effectiveMarginY;
  return {
    x: Math.max(effectiveMarginX, Math.min(maxX, Math.round(safeX))),
    y: Math.max(effectiveMarginY, Math.min(maxY, Math.round(safeY))),
  };
}

export function computeContextMenuViewportBounds(params: {
  x: number;
  y: number;
  menuWidth: number;
  menuHeight: number;
  viewportWidth: number;
  viewportHeight: number;
  margin?: number;
}): ContextMenuViewportBounds {
  const pos = clampContextMenuPosition(params);
  const size = computeContextMenuMaxSize(params.viewportWidth, params.viewportHeight, params.margin);
  return {
    x: pos.x,
    y: pos.y,
    maxWidth: size.maxWidth,
    maxHeight: size.maxHeight,
  };
}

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
  workspaceId?: string | null;
  actionLabel?: string;
  onAction?: () => void;
}

export interface ActivitySummaryInput {
  workspaceId?: string | null;
  subagentsCount?: number;
  reviewStats?: { additions: number; deletions: number } | null;
  filesCount?: number;
  terminalCount?: number;
  tasksCount?: number;
  activeTaskIds?: readonly string[];
  artifactsCount?: number;
  items?: readonly ActivitySummaryItem[];
}

export interface ScopedRunningTaskInput
  extends Pick<RunningTaskSeed, 'id' | 'title' | 'subtitle'> {
  workspaceId?: string | null;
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
  crossWorkspaceTaskCount: number;
  crossWorkspaceTasks: ScopedRunningTaskInput[];
}

function lookupThreadWorkspace(
  taskId: string,
  mapOrRecord?:
    | ReadonlyMap<string, string | null | undefined>
    | Readonly<Record<string, string | null | undefined>>,
): string | null {
  if (!mapOrRecord) return null;
  const raw =
    mapOrRecord instanceof Map
      ? mapOrRecord.get(taskId)
      : (mapOrRecord as Record<string, string | null | undefined>)[taskId];
  return typeof raw === 'string' && raw.trim() ? raw.trim() : null;
}

export function deduplicateWorkspaceActivity(params: {
  summary?: ActivitySummaryInput | null;
  runningTasks?: ReadonlyArray<ScopedRunningTaskInput>;
  runningTaskIds?: readonly string[];
  activeWorkspaceId?: string | null;
  threadWorkspaceById?:
    | ReadonlyMap<string, string | null | undefined>
    | Readonly<Record<string, string | null | undefined>>;
}): DeduplicatedWorkspaceActivity {
  const {
    summary,
    runningTasks = [],
    runningTaskIds = [],
    activeWorkspaceId,
    threadWorkspaceById,
  } = params;
  const scopedWorkspace = activeWorkspaceId?.trim() || null;
  const summaryTaskIds = new Set<string>();
  for (const id of summary?.activeTaskIds ?? []) {
    if (id.trim()) summaryTaskIds.add(id.trim());
  }

  const belongsToActiveWorkspace = (
    taskId: string,
    explicitWorkspaceId?: string | null,
  ): 'current' | 'other' => {
    if (!scopedWorkspace) return 'current';
    const explicit = explicitWorkspaceId?.trim() || null;
    if (explicit) {
      return explicit === scopedWorkspace ? 'current' : 'other';
    }
    const mapped = lookupThreadWorkspace(taskId, threadWorkspaceById);
    if (mapped) {
      return mapped === scopedWorkspace ? 'current' : 'other';
    }
    if (summaryTaskIds.has(taskId)) {
      return !summary?.workspaceId || summary.workspaceId === scopedWorkspace ? 'current' : 'other';
    }
    return threadWorkspaceById ? 'other' : 'current';
  };

  const taskIdSet = new Set<string>();
  const crossWorkspaceIdSet = new Set<string>();
  const crossWorkspaceTasks: ScopedRunningTaskInput[] = [];

  for (const id of summaryTaskIds) {
    if (!scopedWorkspace || !summary?.workspaceId || summary.workspaceId === scopedWorkspace) {
      taskIdSet.add(id);
    }
  }
  for (const task of runningTasks) {
    const tid = task.id.trim();
    if (!tid) continue;
    if (belongsToActiveWorkspace(tid, task.workspaceId) === 'current') {
      taskIdSet.add(tid);
    } else if (!crossWorkspaceIdSet.has(tid)) {
      crossWorkspaceIdSet.add(tid);
      crossWorkspaceTasks.push({
        ...task,
        workspaceId: task.workspaceId ?? lookupThreadWorkspace(tid, threadWorkspaceById),
      });
    }
  }
  for (const id of runningTaskIds) {
    const tid = id.trim();
    if (!tid) continue;
    if (belongsToActiveWorkspace(tid) === 'current') {
      taskIdSet.add(tid);
    } else if (!crossWorkspaceIdSet.has(tid)) {
      crossWorkspaceIdSet.add(tid);
      crossWorkspaceTasks.push({
        id: tid,
        title: tid,
        subtitle: '其他工作区运行中',
        workspaceId: lookupThreadWorkspace(tid, threadWorkspaceById),
      });
    }
  }

  const dedupedItems = new Map<string, ActivitySummaryItem>();
  for (const item of summary?.items ?? []) {
    if (!item.id) continue;
    if (
      scopedWorkspace &&
      item.workspaceId &&
      item.workspaceId !== scopedWorkspace
    ) {
      continue;
    }
    if (item.category === 'task') {
      const normalizedTaskId = item.id.replace(/^task:/, '').trim();
      if (normalizedTaskId) {
        if (belongsToActiveWorkspace(normalizedTaskId, item.workspaceId) === 'current') {
          taskIdSet.add(normalizedTaskId);
        } else {
          continue;
        }
      }
    }
    if (!dedupedItems.has(item.id)) {
      dedupedItems.set(item.id, item);
    }
  }

  for (const task of runningTasks) {
    const tid = task.id.trim();
    if (!tid || belongsToActiveWorkspace(tid, task.workspaceId) !== 'current') continue;
    const taskItemId = `task:${tid}`;
    if (!dedupedItems.has(taskItemId) && !dedupedItems.has(tid)) {
      dedupedItems.set(taskItemId, {
        id: taskItemId,
        category: 'task',
        title: task.title,
        meta: task.subtitle,
        workspaceId: task.workspaceId ?? scopedWorkspace,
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
    crossWorkspaceTaskCount: crossWorkspaceTasks.length,
    crossWorkspaceTasks,
  };
}

export function describeBridgeStatus(
  status: BridgeStatus,
  bridgeError?: string,
  lang: 'zh' | 'en' = 'zh',
): { dotClass: string; label: string; title?: string } {
  const isEn = lang === 'en';
  switch (status) {
    case 'connected':
      return { dotClass: 'is-ok', label: isEn ? 'Kernel connected' : '内核已连接' };
    case 'connecting':
      return { dotClass: 'is-warn', label: isEn ? 'Connecting kernel…' : '正在连接内核…' };
    case 'error':
      return {
        dotClass: 'is-crit',
        label: isEn ? 'Kernel error' : '内核连接失败',
        title: bridgeError || (isEn ? 'Desktop kernel failed to initialize' : '桌面内核初始化失败'),
      };
    case 'disconnected':
    default:
      return {
        dotClass: 'is-idle',
        label: isEn ? 'Disconnected' : '未连接',
        title: isEn ? 'Meridian desktop Tauri kernel required' : '需要 Meridian 桌面端（Tauri 内核）运行',
      };
  }
}

export type BrowserOpenDecision = 'collapse' | 'inspect_session';

export function resolveBrowserTriggerAction(expanded: boolean): BrowserOpenDecision {
  return expanded ? 'collapse' : 'inspect_session';
}

export function resolveNextAttentionFocusId(
  cardsBefore: readonly { id: string }[],
  resolvedId: string,
  cardsAfter: readonly { id: string }[],
): string | null {
  if (cardsAfter.length === 0) return null;
  const oldIdx = cardsBefore.findIndex((c) => c.id === resolvedId);
  if (oldIdx < 0) return cardsAfter[0]!.id;
  const afterSet = new Set(cardsAfter.map((c) => c.id));
  for (let i = oldIdx + 1; i < cardsBefore.length; i++) {
    if (afterSet.has(cardsBefore[i]!.id)) return cardsBefore[i]!.id;
  }
  for (let i = oldIdx - 1; i >= 0; i--) {
    if (afterSet.has(cardsBefore[i]!.id)) return cardsBefore[i]!.id;
  }
  return cardsAfter[0]!.id;
}

export function handleMenuKeyboardNav(
  e: {
    key: string;
    preventDefault: () => void;
    stopPropagation?: () => void;
    currentTarget: HTMLElement;
  },
  onClose?: () => void,
): void {
  const items = Array.from(
    e.currentTarget.querySelectorAll<HTMLElement>('[role="menuitem"]:not([disabled])'),
  );
  if (items.length === 0) return;
  const active = typeof document !== 'undefined' ? (document.activeElement as HTMLElement | null) : null;
  const currentIdx = active ? items.indexOf(active) : -1;
  if (e.key === 'ArrowDown') {
    e.preventDefault();
    e.stopPropagation?.();
    const nextIdx = currentIdx < 0 ? 0 : (currentIdx + 1) % items.length;
    items[nextIdx]?.focus({ preventScroll: true });
  } else if (e.key === 'ArrowUp') {
    e.preventDefault();
    e.stopPropagation?.();
    const prevIdx = currentIdx <= 0 ? items.length - 1 : currentIdx - 1;
    items[prevIdx]?.focus({ preventScroll: true });
  } else if (e.key === 'Home') {
    e.preventDefault();
    e.stopPropagation?.();
    items[0]?.focus({ preventScroll: true });
  } else if (e.key === 'End') {
    e.preventDefault();
    e.stopPropagation?.();
    items[items.length - 1]?.focus({ preventScroll: true });
  } else if (e.key === 'Tab') {
    onClose?.();
  }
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
