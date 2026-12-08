import type { TurnQueueMap } from './threadQueueState.ts';
import type { ComposerQueueItem } from '../../shell/composerTypes.ts';
import { buildComposerDraftKey } from '../../shell/composerMeta.ts';

export const QUEUE_STORAGE_KEY = 'meridian:turn-queues:v1';

export function restoreQueues(raw: string | null): TurnQueueMap {
  if (!raw) return {};
  const result: TurnQueueMap = Object.create(null);
  try {
    for (const [scope, items] of Object.entries(JSON.parse(raw))) {
      if (!Array.isArray(items) || !scope) continue;
      const queue = items.filter(item => item && typeof item.id === 'string' &&
        typeof item.text === 'string' && item.text.trim() &&
        ['threadId','workspaceId','employeeId','studioId','roleId','isolationRef','turnId'].every(
          field => item[field] == null || typeof item[field] === 'string'));
      if (queue.length) result[scope] = queue.map(item =>
        item.status === 'queued' || item.status === 'failed' ? item :
          { ...item, status: 'failed', error: 'Check the previous dispatch before retrying.' });
    }
  } catch { return {}; }
  return result;
}

export function returnQueuedDraft(item: ComposerQueueItem, threadId: string) {
  const key = buildComposerDraftKey({ ...item, threadId, worktreeId: item.isolationRef });
  const current = sessionStorage.getItem(key);
  const text = current && current !== item.text ? current + '\n\n' + item.text : item.text;
  sessionStorage.setItem(key, text);
  window.dispatchEvent(new CustomEvent('meridian:draft-restored', { detail: { key, text } }));
}

export function queueTerminalAction(status: import('../../lib/bridge.ts').TurnFinishStatus) {
  return status === 'completed' ? 'advance' : 'restore-draft';
}
