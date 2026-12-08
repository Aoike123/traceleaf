import {
  QUEUE_STORAGE_KEY,
  restoreQueues,
  returnQueuedDraft,
  queueTerminalAction,
} from './turnQueueStorage.ts';
import { useCallback, useEffect, useRef, useState, type MutableRefObject } from 'react';
import type { StudioId, ThreadRecord } from '../../contracts/os.ts';
import type { TurnFinishStatus } from '../../lib/bridge.ts';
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
  type QueueItemPinMeta,
  type QueueMigrationOwnerMatch,
  type TurnQueueMap,
} from './threadStreamingReducer.ts';

export type { QueueItemPinMeta };

export interface CompletedTurnSignal {
  threadId: string;
  turnId: string;
  status: TurnFinishStatus;
  seq: number;
}

export interface QueuedDispatchTarget {
  focusJson?: Record<string, unknown>;
  onAccepted?: (info: {threadId: string; turnId: string}) => void;
  scopeKey: string;
  threadId: string | null;
  workspaceId: string | null;
  employeeId: string | null;
  studioId: StudioId;
  roleId: string | null;
  isolationRef: string | null;
  text: string;
}

export interface UseTurnQueueParams {
  threads: readonly ThreadRecord[];
  messagesByThreadRef: MutableRefObject<Record<string, ThreadTurnMessage[]>>;
  completedTurnSignals: readonly CompletedTurnSignal[];
  consumeTurnSignals: (sequences: Set<number>) => void;
  dispatchQueuedTurn: (target: QueuedDispatchTarget) => Promise<boolean>;
}

const EMPTY_QUEUE: ComposerQueueItem[] = [];

export function useTurnQueue({
  threads,
  messagesByThreadRef,
  completedTurnSignals,
  consumeTurnSignals,
  dispatchQueuedTurn,
}: UseTurnQueueParams) {
  const [turnQueuesByThread, setTurnQueuesByThread] = useState<TurnQueueMap>(() => {
    try { return restoreQueues(localStorage.getItem(QUEUE_STORAGE_KEY)); } catch { return {}; }
  });
  const queuesRef = useRef<TurnQueueMap>(turnQueuesByThread);
  const locks = useRef(new Set<string>());
  const setQueues = useCallback((update: (previous: TurnQueueMap) => TurnQueueMap) => {
    const next = update(queuesRef.current);
    queuesRef.current = next;
    try { localStorage.setItem(QUEUE_STORAGE_KEY, JSON.stringify(next)); } catch { /* Keep in memory. */ }
    setTurnQueuesByThread(next);
  }, []);
  const processedTurnsRef = useRef<Set<string>>(new Set());
  const dispatchRef = useRef(dispatchQueuedTurn);
  dispatchRef.current = dispatchQueuedTurn;
  const threadsRef = useRef(threads);
  threadsRef.current = threads;

  const getTurnQueue = useCallback(
    (scopeKey: string): ComposerQueueItem[] => turnQueuesByThread[scopeKey] ?? EMPTY_QUEUE,
    [turnQueuesByThread],
  );

  const enqueueTurn = useCallback((scopeKey: string, text: string, pinMeta?: QueueItemPinMeta) => {
    setQueues((prev) => enqueueThreadQueueItem(prev, scopeKey, text, pinMeta));
  }, []);

  const removeTurnQueueItem = useCallback((scopeKey: string, itemId: string) => {
    setQueues((prev) => removeThreadQueueItem(prev, scopeKey, itemId));
  }, []);

  const migrateQueueScope = useCallback(
    (fromScopeKey: string, toScopeKey: string, ownerMatch?: QueueMigrationOwnerMatch) => {
      setQueues((prev) =>
        migrateThreadQueueScope(prev, fromScopeKey, toScopeKey, ownerMatch),
      );
    },
    [],
  );

  const dispatchQueueHead = useCallback(
    async (scopeKey: string, fallbackStudio: StudioId): Promise<boolean> => {
      const head = queuesRef.current[scopeKey]?.[0];
      if (!head || locks.current.has(scopeKey) || head.status === 'dispatching') return false;
      const pinnedThread =
        (head.threadId ? threadsRef.current.find((t) => t.id === head.threadId) : undefined) ??
        threadsRef.current.find((t) => t.id === scopeKey);
      if (
        pinnedThread &&
        ((head.employeeId && pinnedThread.employee_id && head.employeeId !== pinnedThread.employee_id) ||
          (head.workspaceId && pinnedThread.workspace_id && head.workspaceId !== pinnedThread.workspace_id))
      ) {
        setQueues((prev) =>
          failQueueHeadDispatch(prev, scopeKey, head.id, '队列项归属与目标线程不匹配，已拦截派发'),
        );
        return false;
      }
      if (pinnedThread?.status === 'running' || pinnedThread?.status === 'blocked') {
        return false;
      }
      locks.current.add(scopeKey);
      setQueues((prev) => markQueueHeadDispatching(prev, scopeKey, head.id));
      try {
        const acked = await dispatchRef.current({
          scopeKey,
          onAccepted: ({ threadId, turnId }) => setQueues(previous => {
            const queue = previous[scopeKey] ?? [];
            if (queue[0]?.id !== head.id) return previous;
            const next = { ...previous };
            const rest = queue.slice(1);
            delete next[scopeKey];
            next[threadId] = [{ ...head, status: 'dispatching', threadId, turnId }, ...rest,
              ...(threadId === scopeKey ? [] : previous[threadId] ?? [])];
            return next;
          }),
          threadId: head.threadId ?? (pinnedThread?.id ?? null),
          workspaceId: head.workspaceId ?? pinnedThread?.workspace_id ?? null,
          employeeId: head.employeeId ?? pinnedThread?.employee_id ?? null,
          studioId: head.studioId ?? pinnedThread?.studio_id ?? fallbackStudio,
          roleId: head.roleId ?? pinnedThread?.role_id ?? null,
          isolationRef: head.isolationRef ?? pinnedThread?.isolation_ref ?? null,
          text: head.text,
        });
        if (acked) {
          return true;
        }
        setQueues((prev) =>
          failQueueHeadDispatch(prev, scopeKey, head.id, '派发未能获得内核确认，保留在队首等待重试'),
        );
        return false;
      } catch (err) {
        const errorMsg = err instanceof Error ? err.message : String(err);
        setQueues((prev) => failQueueHeadDispatch(prev, scopeKey, head.id, errorMsg));
        return false;
      } finally {
        locks.current.delete(scopeKey);
      }
    },
    [setQueues],
  );

  const retryTurnQueueHead = useCallback(
    async (scopeKey: string, fallbackStudio: StudioId): Promise<boolean> => {
      const thread = threadsRef.current.find((t) => t.id === scopeKey);
      if (thread?.status === 'running') return false;
      return dispatchQueueHead(scopeKey, thread?.studio_id ?? fallbackStudio);
    },
    [dispatchQueueHead],
  );

  // Advance queue strictly on explicit `turnId` completion events (never on foreground switching).
  useEffect(() => {
    const consumed = new Set<number>();
    for (const signal of completedTurnSignals) {
      const { threadId, turnId, seq, status } = signal;
      const dedupeKey = JSON.stringify([threadId, turnId]);
      const head = queuesRef.current[threadId]?.[0];
      if (!head || processedTurnsRef.current.has(dedupeKey) || (head.turnId && head.turnId !== turnId)) {
        consumed.add(seq);
        continue;
      }
      // The terminal event can arrive before sendStudioTurn returns its receipt.
      if (head.status === 'dispatching' && !head.turnId) continue;
      if (queueTerminalAction(status) === 'restore-draft') {
        try {
          returnQueuedDraft(head, threadId);
          setQueues(prev => ackQueueHeadDispatch(prev, threadId, head.id));
        } catch {
          setQueues(prev => failQueueHeadDispatch(prev, threadId, head.id, status));
        }
      } else {
        const th = threadsRef.current.find(t => t.id === threadId);
        const streaming = messagesByThreadRef.current[threadId]?.some(m => m.streaming);
        if (th && (th.status === 'running' || th.status === 'blocked' || streaming)) continue;
        if (head.turnId === turnId) setQueues(prev => ackQueueHeadDispatch(prev, threadId, head.id));
        if (th && getNextAutoDispatchItem(queuesRef.current[threadId], false)) {
          void dispatchQueueHead(threadId, th.studio_id);
        }
      }
      processedTurnsRef.current.add(dedupeKey);
      consumed.add(seq);
    }
    if (consumed.size) consumeTurnSignals(consumed);
  }, [completedTurnSignals, consumeTurnSignals, dispatchQueueHead, messagesByThreadRef, threads, turnQueuesByThread, setQueues]);

  return {
    turnQueuesByThread,
    getTurnQueue,
    enqueueTurn,
    removeTurnQueueItem,
    migrateQueueScope,
    dispatchQueueHead,
    retryTurnQueueHead,
  };
}
