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
  completedTurnSignal?: CompletedTurnSignal | null;
  dispatchQueuedTurn: (target: QueuedDispatchTarget) => Promise<boolean>;
}

const EMPTY_QUEUE: ComposerQueueItem[] = [];

export function useTurnQueue({
  threads,
  messagesByThreadRef,
  completedTurnSignal,
  dispatchQueuedTurn,
}: UseTurnQueueParams) {
  const [turnQueuesByThread, setTurnQueuesByThread] = useState<TurnQueueMap>({});
  const queuesRef = useRef<TurnQueueMap>(turnQueuesByThread);
  queuesRef.current = turnQueuesByThread;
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
    setTurnQueuesByThread((prev) => enqueueThreadQueueItem(prev, scopeKey, text, pinMeta));
  }, []);

  const removeTurnQueueItem = useCallback((scopeKey: string, itemId: string) => {
    setTurnQueuesByThread((prev) => removeThreadQueueItem(prev, scopeKey, itemId));
  }, []);

  const migrateQueueScope = useCallback(
    (fromScopeKey: string, toScopeKey: string, ownerMatch?: QueueMigrationOwnerMatch) => {
      setTurnQueuesByThread((prev) =>
        migrateThreadQueueScope(prev, fromScopeKey, toScopeKey, ownerMatch),
      );
    },
    [],
  );

  const dispatchQueueHead = useCallback(
    async (scopeKey: string, fallbackStudio: StudioId): Promise<boolean> => {
      const head = queuesRef.current[scopeKey]?.[0];
      if (!head || head.status === 'dispatching') return false;
      const pinnedThread =
        (head.threadId ? threadsRef.current.find((t) => t.id === head.threadId) : undefined) ??
        threadsRef.current.find((t) => t.id === scopeKey);
      if (
        pinnedThread &&
        ((head.employeeId && pinnedThread.employee_id && head.employeeId !== pinnedThread.employee_id) ||
          (head.workspaceId && pinnedThread.workspace_id && head.workspaceId !== pinnedThread.workspace_id))
      ) {
        setTurnQueuesByThread((prev) =>
          failQueueHeadDispatch(prev, scopeKey, head.id, '队列项归属与目标线程不匹配，已拦截派发'),
        );
        return false;
      }
      if (pinnedThread?.status === 'running' || pinnedThread?.status === 'blocked') {
        return false;
      }
      setTurnQueuesByThread((prev) => markQueueHeadDispatching(prev, scopeKey, head.id));
      try {
        const acked = await dispatchRef.current({
          scopeKey,
          threadId: head.threadId ?? (pinnedThread?.id ?? null),
          workspaceId: head.workspaceId ?? pinnedThread?.workspace_id ?? null,
          employeeId: head.employeeId ?? pinnedThread?.employee_id ?? null,
          studioId: head.studioId ?? pinnedThread?.studio_id ?? fallbackStudio,
          roleId: head.roleId ?? pinnedThread?.role_id ?? null,
          isolationRef: head.isolationRef ?? pinnedThread?.isolation_ref ?? null,
          text: head.text,
        });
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

  // Advance queue strictly on explicit `turnId` completion events (never on foreground switching).
  useEffect(() => {
    if (!completedTurnSignal) return;
    const { threadId, turnId } = completedTurnSignal;
    const dedupeKey = `${threadId}:${turnId}`;
    if (processedTurnsRef.current.has(dedupeKey)) return;
    processedTurnsRef.current.add(dedupeKey);

    const th = threadsRef.current.find((t) => t.id === threadId);
    const hasStreaming = (messagesByThreadRef.current[threadId] ?? []).some((m) => m.streaming);
    if (!th || th.status === 'running' || th.status === 'blocked' || hasStreaming) {
      return;
    }
    const nextItem = getNextAutoDispatchItem(queuesRef.current[th.id], false);
    if (nextItem) {
      void dispatchQueueHead(th.id, th.studio_id);
    }
  }, [completedTurnSignal, dispatchQueueHead, messagesByThreadRef]);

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
