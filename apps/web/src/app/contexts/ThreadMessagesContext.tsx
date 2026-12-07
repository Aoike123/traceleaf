import {
  createContext,
  useCallback,
  useContext,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type MutableRefObject,
  type ReactNode,
  type SetStateAction,
} from 'react';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import type { AssistantMessage } from '../../shell/right-rail/formatters.ts';
import { toAssistantMessages } from '../hooks/threadStreamingReducer.ts';

export interface ThreadMessagesActionsValue {
  messagesByThreadRef: MutableRefObject<Record<string, ThreadTurnMessage[]>>;
  setMessagesByThread: Dispatch<SetStateAction<Record<string, ThreadTurnMessage[]>>>;
  clearThreadMessages: (threadId: string | null | undefined) => void;
}

const ThreadMessagesActionsContext = createContext<ThreadMessagesActionsValue | null>(null);
const ThreadMessagesStateContext = createContext<Record<string, ThreadTurnMessage[]>>({});

export function ThreadMessagesProvider({ children }: { children: ReactNode }) {
  const [messagesByThread, setMessagesByThread] = useState<Record<string, ThreadTurnMessage[]>>({});
  const messagesByThreadRef = useRef<Record<string, ThreadTurnMessage[]>>(messagesByThread);
  messagesByThreadRef.current = messagesByThread;

  const clearThreadMessages = useCallback((threadId: string | null | undefined) => {
    if (!threadId) return;
    setMessagesByThread((prev) => ({ ...prev, [threadId]: [] }));
  }, []);

  const actions = useMemo<ThreadMessagesActionsValue>(
    () => ({
      messagesByThreadRef,
      setMessagesByThread,
      clearThreadMessages,
    }),
    [clearThreadMessages],
  );

  return (
    <ThreadMessagesActionsContext.Provider value={actions}>
      <ThreadMessagesStateContext.Provider value={messagesByThread}>
        {children}
      </ThreadMessagesStateContext.Provider>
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
  return useContext(ThreadMessagesStateContext);
}

export function useScopedCodeMessages(threadId: string | null | undefined): ThreadTurnMessage[] {
  const map = useThreadMessagesMap();
  return useMemo(() => (threadId ? map[threadId] ?? [] : []), [map, threadId]);
}

export function useScopedAssistantMessages(threadId: string | null | undefined): AssistantMessage[] {
  const map = useThreadMessagesMap();
  return useMemo(
    () => toAssistantMessages(threadId ? map[threadId] : undefined),
    [map, threadId],
  );
}
