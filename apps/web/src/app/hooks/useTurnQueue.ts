import { useCallback, useEffect, useRef, useState, type MutableRefObject } from 'react';
import type { StudioId, ThreadRecord } from '../../contracts/os.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import type { ComposerQueueItem } from '../../shell/Composer.tsx';
import {
  ackQueueHeadDispatch,
  enqueueThreadQueueItem,
  failQueueHeadDispatch,
  getNextAutoDispatchItem,
  markQueueHeadDispatching,
  migrateThreadQueueScope,
  removeThreadQueueItem,
  type TurnQueueMap,
} from './threadStreamingReducer.ts';

export interface UseTurnQueueParams {
  threads: readonly ThreadRecord[];
  messagesByThreadRef: MutableRefObject<Record<string, ThreadTurnMessage[]>>;
  dispatchQueuedTurn: (threadId: string, studioId: StudioId, text: string) => Promise<boolean>;
}

const EMPTY_QUEUE: ComposerQueueItem[] = [];

export function useTurnQueue({
  threads,
  messagesByThreadRef,
  dispatchQueuedTurn,
}: UseTurnQueueParams) {
  const [turnQueuesByThread, setTurnQueuesByThread] = useState<TurnQueueMap>({});
  const queuesRef = useRef<TurnQueueMap>(turnQueuesByThread);
  queuesRef.current = turnQueuesByThread;
  const prevRunningRef = useRef<Set<string>>(new Set());
  const dispatchRef = useRef(dispatchQueuedTurn);
  dispatchRef.current = dispatchQueuedTurn;
  const threadsRef = useRef(threads);
  threadsRef.current = threads;

  const getTurnQueue = useCallback(
    (scopeKey: string): ComposerQueueItem[] => turnQueuesByThread[scopeKey] ?? EMPTY_QUEUE,
    [turnQueuesByThread],
  );

  const enqueueTurn = useCallback((scopeKey: string, text: string) => {
    setTurnQueuesByThread((prev) => enqueueThreadQueueItem(prev, scopeKey, text));
  }, []);

  const removeTurnQueueItem = useCallback((scopeKey: string, itemId: string) => {
    setTurnQueuesByThread((prev) => removeThreadQueueItem(prev, scopeKey, itemId));
  }, []);

  const migrateQueueScope = useCallback((fromScopeKey: string, toScopeKey: string) => {
    setTurnQueuesByThread((prev) => migrateThreadQueueScope(prev, fromScopeKey, toScopeKey));
  }, []);

  const dispatchQueueHead = useCallback(
    async (scopeKey: string, studioId: StudioId): Promise<boolean> => {
      const head = queuesRef.current[scopeKey]?.[0];
      if (!head || head.status === 'dispatching') return false;
      setTurnQueuesByThread((prev) => markQueueHeadDispatching(prev, scopeKey, head.id));
      try {
        const acked = await dispatchRef.current(scopeKey, studioId, head.text);
        if (acked) {
          setTurnQueuesByThread((prev) => ackQueueHeadDispatch(prev, scopeKey, head.id));
          return true;
        }
        setTurnQueuesByThread((prev) =>
          failQueueHeadDispatch(prev, scopeKey, head.id, '派发未能获得内核确认，保留在队首等待重试'),
        );
        return false;
      } catch (err) {
        const errorMsg = err instanceof Error ? err.message : String(err);
        setTurnQueuesByThread((prev) => failQueueHeadDispatch(prev, scopeKey, head.id, errorMsg));
        return false;
      }
    },
    [],
  );

  const retryTurnQueueHead = useCallback(
    async (scopeKey: string, fallbackStudio: StudioId): Promise<boolean> => {
      const thread = threadsRef.current.find((t) => t.id === scopeKey);
      if (thread?.status === 'running') return false;
      return dispatchQueueHead(scopeKey, thread?.studio_id ?? fallbackStudio);
    },
    [dispatchQueueHead],
  );

  useEffect(() => {
    const runningNow = new Set<string>();
    for (const t of threads) {
      if (t.status === 'running') {
        runningNow.add(t.id);
      }
    }

    const finishedThreads: ThreadRecord[] = [];
    for (const prevId of prevRunningRef.current) {
      if (!runningNow.has(prevId)) {
        const th = threads.find((t) => t.id === prevId);
        const hasStreaming = (messagesByThreadRef.current[prevId] ?? []).some((m) => m.streaming);
        if (th && th.status !== 'blocked' && !hasStreaming) {
          finishedThreads.push(th);
        }
      }
    }
    prevRunningRef.current = runningNow;

    for (const th of finishedThreads) {
      const nextItem = getNextAutoDispatchItem(queuesRef.current[th.id], false);
      if (nextItem) {
        void dispatchQueueHead(th.id, th.studio_id);
      }
    }
  }, [dispatchQueueHead, messagesByThreadRef, threads]);

  return {
    turnQueuesByThread,
    getTurnQueue,
    enqueueTurn,
    removeTurnQueueItem,
    migrateQueueScope,
    retryTurnQueueHead,
  };
}
