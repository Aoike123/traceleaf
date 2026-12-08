import { useSyncExternalStore, type SetStateAction } from 'react';

export function createToolLog() {
  let entries: string[] = [];
  const listeners = new Set<() => void>();
  return {
    snapshot: () => entries,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    update(action: SetStateAction<string[]>) {
      entries = typeof action === 'function' ? action(entries) : action;
      listeners.forEach(listener => listener());
    },
  };
}

export function useToolLog(log: ReturnType<typeof createToolLog>) {
  return useSyncExternalStore(log.subscribe, log.snapshot, log.snapshot);
}
