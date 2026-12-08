import {
  createContext,
  useCallback,
  useContext,
  useMemo,
  useRef,
  useSyncExternalStore,
  type Dispatch,
  type MutableRefObject,
  type ReactNode,
  type SetStateAction,
} from 'react';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import type { AssistantMessage } from '../../shell/right-rail/formatters.ts';
import { toAssistantMessages } from '../hooks/threadStreamingReducer.ts';
import { createThreadMessagesStore, type ThreadMessagesStore } from './threadMessagesStore.ts';

export { createThreadMessagesStore, type ThreadMessagesStore };

export interface ThreadMessagesActionsValue {
  messagesByThreadRef: MutableRefObject<Record<string, ThreadTurnMessage[]>>;
  setMessagesByThread: Dispatch<SetStateAction<Record<string, ThreadTurnMessage[]>>>;
  clearThreadMessages: (threadId: string | null | undefined) => void;
}

const EMPTY_THREAD_MESSAGES: ThreadTurnMessage[] = [];

const ThreadMessagesActionsContext = createContext<ThreadMessagesActionsValue | null>(null);
const ThreadMessagesStoreContext = createContext<ThreadMessagesStore | null>(null);

export function ThreadMessagesProvider({ children }: { children: ReactNode }) {
  const storeRef = useRef<ThreadMessagesStore | null>(null);
  if (!storeRef.current) {
    storeRef.current = createThreadMessagesStore();
  }
  const store = storeRef.current;

  const messagesByThreadRef = useRef<Record<string, ThreadTurnMessage[]>>(store.getMap());
  messagesByThreadRef.current = store.getMap();

  const setMessagesByThread = useCallback<Dispatch<SetStateAction<Record<string, ThreadTurnMessage[]>>>>(
    (updater) => {
      store.setMap(updater);
      messagesByThreadRef.current = store.getMap();
    },
    [store],
  );

  const clearThreadMessages = useCallback(
    (threadId: string | null | undefined) => {
      if (!threadId) return;
      setMessagesByThread((prev) => ({ ...prev, [threadId]: [] }));
    },
    [setMessagesByThread],
  );

  const actions = useMemo<ThreadMessagesActionsValue>(
    () => ({
      messagesByThreadRef,
      setMessagesByThread,
      clearThreadMessages,
    }),
    [clearThreadMessages, setMessagesByThread],
  );

  return (
    <ThreadMessagesActionsContext.Provider value={actions}>
      <ThreadMessagesStoreContext.Provider value={store}>
        {children}
      </ThreadMessagesStoreContext.Provider>
    </ThreadMessagesActionsContext.Provider>
  );
}

export function useThreadMessagesActions(): ThreadMessagesActionsValue {
  const ctx = useContext(ThreadMessagesActionsContext);
  if (!ctx) {
    throw new Error('useThreadMessagesActions must be used inside ThreadMessagesProvider');
  }
  return ctx;
}

export function useThreadMessagesMap(): Record<string, ThreadTurnMessage[]> {
  const store = useContext(ThreadMessagesStoreContext);
  if (!store) return {};
  return useSyncExternalStore(store.subscribeAll, store.getMap, store.getMap);
}

export function useScopedCodeMessages(threadId: string | null | undefined): ThreadTurnMessage[] {
  const store = useContext(ThreadMessagesStoreContext);
  const subscribe = useCallback(
    (onStoreChange: () => void) => (store ? store.subscribeThread(threadId, onStoreChange) : () => {}),
    [store, threadId],
  );
  const getSnapshot = useCallback(
    () => (store ? store.getThreadMessages(threadId) : EMPTY_THREAD_MESSAGES),
    [store, threadId],
  );
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}

export function useScopedAssistantMessages(threadId: string | null | undefined): AssistantMessage[] {
  const raw = useScopedCodeMessages(threadId);
  return useMemo(() => toAssistantMessages(raw), [raw]);
}
