import type { SetStateAction } from 'react';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';

const EMPTY_THREAD_MESSAGES: ThreadTurnMessage[] = [];

export interface ThreadMessagesStore {
  getMap: () => Record<string, ThreadTurnMessage[]>;
  getThreadMessages: (threadId: string | null | undefined) => ThreadTurnMessage[];
  setMap: (next: SetStateAction<Record<string, ThreadTurnMessage[]>>) => void;
  subscribeAll: (listener: () => void) => () => void;
  subscribeThread: (threadId: string | null | undefined, listener: () => void) => () => void;
}

export function createThreadMessagesStore(
  initial: Record<string, ThreadTurnMessage[]> = {},
): ThreadMessagesStore {
  let map: Record<string, ThreadTurnMessage[]> = initial;
  const globalListeners = new Set<() => void>();
  const threadListeners = new Map<string, Set<() => void>>();

  const notifyThread = (threadId: string) => {
    const subs = threadListeners.get(threadId);
    if (!subs) return;
    for (const listener of Array.from(subs)) listener();
  };

  return {
    getMap: () => map,
    getThreadMessages: (threadId) =>
      threadId ? map[threadId] ?? EMPTY_THREAD_MESSAGES : EMPTY_THREAD_MESSAGES,
    setMap: (updater) => {
      const prev = map;
      const next = typeof updater === 'function' ? updater(prev) : updater;
      if (next === prev) return;
      map = next;
      const changedKeys = new Set<string>();
      for (const key of Object.keys(prev)) {
        if (prev[key] !== next[key]) changedKeys.add(key);
      }
      for (const key of Object.keys(next)) {
        if (prev[key] !== next[key]) changedKeys.add(key);
      }
      for (const key of changedKeys) {
        notifyThread(key);
      }
      for (const listener of Array.from(globalListeners)) listener();
    },
    subscribeAll: (listener) => {
      globalListeners.add(listener);
      return () => {
        globalListeners.delete(listener);
      };
    },
    subscribeThread: (threadId, listener) => {
      if (!threadId) return () => {};
      let subs = threadListeners.get(threadId);
      if (!subs) {
        subs = new Set<() => void>();
        threadListeners.set(threadId, subs);
      }
      subs.add(listener);
      return () => {
        const current = threadListeners.get(threadId);
        if (!current) return;
        current.delete(listener);
        if (current.size === 0) threadListeners.delete(threadId);
      };
    },
  };
}
