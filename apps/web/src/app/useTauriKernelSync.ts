/**
 * Tauri kernel bootstrap hydration and live event subscriptions
 * (`os://attention-updated`, `os://telemetry-updated`, `os://runtime-event`).
 * Accumulates live `stream_delta` (reasoning vs output strictly separated) and
 * `tool_call_started` / `tool_call_finished` into active thread message buffers.
 */
import { useEffect, useRef } from 'react';
import type { Dispatch, MutableRefObject, SetStateAction } from 'react';
import type {
  AttentionItem,
  ContextBreakdown,
  LlmCallTelemetry,
  PoolEndpoint,
  QuotaCycleSnapshot,
  RoleRoute,
  ThreadNode,
  ThreadRecord,
  WorkedStep,
} from '../contracts/os.ts';
import {
  fetchBootstrapState,
  getTelemetryOverview,
  subscribeKernelEvent,
  type RuntimeBridgeInfo,
  type RuntimeEvent,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../lib/bridge.ts';
import type { ThreadTurnMessage } from '../lib/telemetry-models.ts';
import {
  fetchThreadHistory,
  historyViewToTurnMessages,
} from '../lib/thread-actions.ts';

export interface UseTauriKernelSyncParams {
  bridge: RuntimeBridgeInfo;
  activeThreadId: string | null;
  activeThreadIdRef: MutableRefObject<string | null>;
  tauriThreadsRef: MutableRefObject<ThreadSummary[] | null>;
  setActiveThreadId: Dispatch<SetStateAction<string | null>>;
  setTauriTelemetry: Dispatch<SetStateAction<TelemetryOverview | null>>;
  setTauriThreads: Dispatch<SetStateAction<ThreadSummary[] | null>>;
  setTauriWorkspaces: Dispatch<SetStateAction<WorkspaceSummary[]>>;
  setTauriRuntimeCalls: Dispatch<SetStateAction<LlmCallTelemetry[]>>;
  setTauriContextByThread: Dispatch<SetStateAction<Record<string, ContextBreakdown>>>;
  setThreads: Dispatch<SetStateAction<ThreadRecord[]>>;
  setThreadNodes: Dispatch<SetStateAction<ThreadNode[]>>;
  setBranchLeavesByThread: Dispatch<SetStateAction<Record<string, string[]>>>;
  setMessagesByThread: Dispatch<SetStateAction<Record<string, ThreadTurnMessage[]>>>;
  setEndpoints: Dispatch<SetStateAction<PoolEndpoint[]>>;
  setRoleRoutes: Dispatch<SetStateAction<RoleRoute[]>>;
  setQuotaCycles: Dispatch<SetStateAction<QuotaCycleSnapshot[]>>;
  setResolvedApprovals: Dispatch<SetStateAction<Record<string, string>>>;
  setOperationsRevision: Dispatch<SetStateAction<number>>;
  setCeoLog: Dispatch<SetStateAction<string[]>>;
  setCodeLog: Dispatch<SetStateAction<string[]>>;
}

function toThreadRecord(summary: ThreadSummary): ThreadRecord {
  const status: ThreadRecord['status'] =
    summary.status === 'running' ||
    summary.status === 'blocked' ||
    summary.status === 'done' ||
    summary.status === 'error'
      ? summary.status
      : 'idle';
  return {
    id: summary.id,
    workspace_id: summary.workspace_id,
    studio_id: summary.studio_id === 'code' ? 'code' : 'video',
    parent_thread_id: summary.parent_thread_id,
    role_id: summary.role_id,
    title: summary.title,
    active_leaf_id: summary.active_leaf_id,
    track: summary.track,
    ext_session_id: summary.ext_session_id,
    isolation_ref: summary.isolation_ref,
    status,
    archived: summary.archived,
    created_at_ms: summary.created_at_ms,
    updated_at_ms: summary.updated_at_ms,
  };
}

function formatTrackLabel(track: ThreadRecord['track']): string {
  if (track.track === 'external_cli') {
    return `Track B · ${track.backend} (${track.model ?? track.pool_id})`;
  }
  return `Track A · NativeLoop (${track.model})`;
}

function mutateTurnMessage(
  prev: Record<string, ThreadTurnMessage[]>,
  threadId: string,
  turnId: string,
  trackLabel: string | undefined,
  updater: (existing: ThreadTurnMessage) => ThreadTurnMessage,
): Record<string, ThreadTurnMessage[]> {
  const list = prev[threadId] ?? [];
  const idx = list.findIndex((m) => m.turnId === turnId && m.role === 'assistant');
  if (idx >= 0) {
    const nextList = [...list];
    nextList[idx] = updater(list[idx]!);
    return { ...prev, [threadId]: nextList };
  }
  const created = updater({
    id: `turn_${turnId}`,
    threadId,
    turnId,
    nodeId: turnId,
    role: 'assistant',
    text: '',
    reasoningText: '',
    workedSteps: [],
    trackLabel,
    streaming: true,
    status: 'streaming',
    createdAtMs: Date.now(),
  });
  return { ...prev, [threadId]: [...list, created] };
}

export function useTauriKernelSync({
  bridge,
  activeThreadId,
  activeThreadIdRef,
  tauriThreadsRef,
  setActiveThreadId,
  setTauriTelemetry,
  setTauriThreads,
  setTauriWorkspaces,
  setTauriRuntimeCalls,
  setTauriContextByThread,
  setThreads,
  setThreadNodes,
  setBranchLeavesByThread,
  setMessagesByThread,
  setEndpoints,
  setRoleRoutes,
  setQuotaCycles,
  setResolvedApprovals,
  setOperationsRevision,
  setCeoLog,
  setCodeLog,
}: UseTauriKernelSyncParams) {
  const seenDedupeKeysRef = useRef(new Set<string>());

  // Hydrate persisted thread nodes & branch leaves whenever activeThreadId changes in Tauri mode.
  useEffect(() => {
    if (bridge.mode !== 'tauri' || !activeThreadId) return;
    let cancelled = false;
    void fetchThreadHistory(activeThreadId)
      .then((view) => {
        if (cancelled) return;
        const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
        setBranchLeavesByThread((prev) => ({
          ...prev,
          [activeThreadId]: branchLeaves,
        }));
        setThreadNodes((prev) => [
          ...prev.filter((n) => n.thread_id !== activeThreadId),
          ...nodes,
        ]);
        setMessagesByThread((prev) => {
          const existing = prev[activeThreadId] ?? [];
          const activeStreaming = existing.filter((m) => m.streaming);
          const merged = [...activeMessages];
          for (const s of activeStreaming) {
            if (!merged.some((m) => m.turnId && m.turnId === s.turnId)) {
              merged.push(s);
            }
          }
          return {
            ...prev,
            [activeThreadId]: merged,
          };
        });
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [
    activeThreadId,
    bridge.mode,
    setBranchLeavesByThread,
    setMessagesByThread,
    setThreadNodes,
  ]);

  useEffect(() => {
    if (bridge.mode !== 'tauri') return;

    let cancelled = false;

    void fetchBootstrapState()
      .then((boot) => {
        if (cancelled) return;
        setTauriTelemetry(boot.telemetry);
        setTauriThreads(boot.threads);
        setThreads(boot.threads.map(toThreadRecord));
        setTauriWorkspaces(boot.workspaces);
        const initialThreadId =
          activeThreadIdRef.current ??
          boot.threads.find((t) => !t.archived)?.id ??
          boot.threads[0]?.id ??
          null;
        if (initialThreadId && !activeThreadIdRef.current) {
          activeThreadIdRef.current = initialThreadId;
          setActiveThreadId(initialThreadId);
        }
        if (initialThreadId) {
          void getTelemetryOverview(initialThreadId)
            .then((scoped) => {
              if (!cancelled) setTauriTelemetry(scoped);
            })
            .catch(() => {});
        }
        setEndpoints(boot.pool_endpoints);
        setRoleRoutes(
          boot.role_routes.map((r) => ({
            role_id: r.role_id,
            studio_id: r.studio_id === 'code' ? 'code' : 'video',
            primary_pool_id: r.primary_pool_id,
            fallback_pool_ids: r.fallback_pool_ids,
          })),
        );
        setQuotaCycles(boot.telemetry.quota_cycles);
      })
      .catch((err) => {
        if (!cancelled) {
          const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
          setCeoLog((prev) => [
            ...prev,
            `${stamp} · Tauri 初始化拉取失败: ${err instanceof Error ? err.message : String(err)}`,
          ]);
        }
      });

    const unsubAttention = subscribeKernelEvent<AttentionItem | Record<string, unknown> | null>(
      'os://attention-updated',
      (payload) => {
        if (cancelled) return;
        const maybeItem =
          payload && typeof payload === 'object' ? (payload as Partial<AttentionItem>) : null;
        if (maybeItem?.id && maybeItem.status === 'pending') {
          const pendingId = maybeItem.id;
          setResolvedApprovals((prev) => {
            if (!(pendingId in prev)) return prev;
            const next = { ...prev };
            delete next[pendingId];
            return next;
          });
        }
        setOperationsRevision((n) => n + 1);
      },
    );

    const unsubTelemetry = subscribeKernelEvent<Partial<TelemetryOverview> | null>(
      'os://telemetry-updated',
      (payload) => {
        if (cancelled) return;
        const currentThreadId = activeThreadIdRef.current;
        const hasSessionMetrics =
          payload &&
          typeof payload === 'object' &&
          (payload.session_cost_usd !== undefined ||
            payload.session_output_tokens !== undefined ||
            payload.session_llm_call_count !== undefined);
        if (
          payload &&
          typeof payload === 'object' &&
          typeof payload.total_cost_usd === 'number' &&
          typeof payload.total_output_tokens === 'number' &&
          typeof payload.total_reasoning_tokens === 'number' &&
          (!currentThreadId || hasSessionMetrics)
        ) {
          setTauriTelemetry(payload as TelemetryOverview);
          if (Array.isArray(payload.quota_cycles)) {
            setQuotaCycles(payload.quota_cycles);
          }
        } else {
          void getTelemetryOverview(currentThreadId)
            .then((next) => {
              if (!cancelled) {
                setTauriTelemetry(next);
                setQuotaCycles(next.quota_cycles);
              }
            })
            .catch(() => {});
        }
      },
    );

    const unsubRuntime = subscribeKernelEvent<RuntimeEvent>('os://runtime-event', (evt) => {
      if (cancelled || !evt || typeof evt !== 'object' || typeof evt.type !== 'string') return;
      const evtThreadId = evt.type === 'usage_recorded' ? evt.call.thread_id : evt.thread_id;
      const threadMatch = (tauriThreadsRef.current ?? []).find((t) => t.id === evtThreadId);
      const logTarget: 'ceo' | 'code' = threadMatch?.studio_id === 'code' ? 'code' : 'ceo';
      const appendLog = (msg: string) => {
        const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
        const entry = `${stamp} · ${msg}`;
        if (logTarget === 'code') setCodeLog((prev) => [...prev, entry]);
        else setCeoLog((prev) => [...prev, entry]);
      };

      switch (evt.type) {
        case 'turn_started':
          appendLog(`Turn 已启动 · ${evt.thread_id} (${evt.turn_id})`);
          setMessagesByThread((prev) =>
            mutateTurnMessage(
              prev,
              evt.thread_id,
              evt.turn_id,
              formatTrackLabel(evt.track),
              (msg) => ({
                ...msg,
                trackLabel: formatTrackLabel(evt.track),
                streaming: true,
                status: 'streaming',
              }),
            ),
          );
          setTauriThreads((prev) =>
            prev
              ? prev.map((t) =>
                  t.id === evt.thread_id
                    ? { ...t, status: 'running', updated_at_ms: Date.now() }
                    : t,
                )
              : prev,
          );
          setThreads((prev) =>
            prev.map((t) =>
              t.id === evt.thread_id
                ? { ...t, status: 'running', updated_at_ms: Date.now() }
                : t,
            ),
          );
          break;

        case 'context_snapshot':
          setTauriContextByThread((prev) => ({ ...prev, [evt.thread_id]: evt.breakdown }));
          return;

        case 'stream_delta':
          setMessagesByThread((prev) =>
            mutateTurnMessage(prev, evt.thread_id, evt.turn_id, undefined, (msg) => {
              if (evt.channel === 'reasoning') {
                return {
                  ...msg,
                  reasoningText: `${msg.reasoningText ?? ''}${evt.text}`,
                  streaming: true,
                };
              }
              return {
                ...msg,
                text: `${msg.text}${evt.text}`,
                streaming: true,
              };
            }),
          );
          return;

        case 'tool_call_started': {
          appendLog(`工具执行中 · ${evt.tool}`);
          const nextStep: WorkedStep = {
            id: evt.call_id,
            kind: 'tool_call',
            title: evt.tool,
            detail: evt.args_preview,
          };
          setMessagesByThread((prev) =>
            mutateTurnMessage(prev, evt.thread_id, evt.turn_id, undefined, (msg) => {
              const exists = msg.workedSteps.some((s) => s.id === evt.call_id);
              return {
                ...msg,
                workedSteps: exists
                  ? msg.workedSteps.map((s) => (s.id === evt.call_id ? nextStep : s))
                  : [...msg.workedSteps, nextStep],
              };
            }),
          );
          break;
        }

        case 'tool_call_finished': {
          appendLog(`工具${evt.ok ? '完成' : '失败'} · ${evt.tool} (${evt.duration_ms}ms)`);
          setMessagesByThread((prev) =>
            mutateTurnMessage(prev, evt.thread_id, evt.turn_id, undefined, (msg) => {
              const exists = msg.workedSteps.some((s) => s.id === evt.call_id);
              const updatedStep: WorkedStep = {
                id: evt.call_id,
                kind: 'tool_call',
                title: evt.tool,
                detail:
                  evt.wrote_targets.length > 0
                    ? `写入 ${evt.wrote_targets.join(', ')}`
                    : '已完成',
                duration_ms: evt.duration_ms,
                wrote_targets: evt.wrote_targets,
                ok: evt.ok,
              };
              return {
                ...msg,
                workedSteps: exists
                  ? msg.workedSteps.map((s) =>
                      s.id === evt.call_id
                        ? {
                            ...s,
                            ok: evt.ok,
                            duration_ms: evt.duration_ms,
                            wrote_targets: evt.wrote_targets,
                          }
                        : s,
                    )
                  : [...msg.workedSteps, updatedStep],
              };
            }),
          );
          break;
        }

        case 'approval_requested':
          appendLog(`等待人工审批 · ${evt.tool} (${evt.attention_id})`);
          break;

        case 'ask_user_requested':
          appendLog(`等待人工确认 · ${evt.attention_id}`);
          break;

        case 'pool_failover':
          appendLog(`算力池切换 · ${evt.from_endpoint} → ${evt.to_endpoint} (${evt.reason})`);
          break;

        case 'usage_recorded': {
          if (!seenDedupeKeysRef.current.has(evt.call.dedupe_key)) {
            seenDedupeKeysRef.current.add(evt.call.dedupe_key);
            setTauriRuntimeCalls((prev) => [...prev, evt.call]);
          }
          const summary = `in ${evt.call.input_tokens} · out ${evt.call.output_tokens} · reason ${evt.call.reasoning_tokens}`;
          setMessagesByThread((prev) => {
            const list = prev[evt.call.thread_id];
            if (!list || list.length === 0) return prev;
            const revIdx = [...list].reverse().findIndex((m) => m.role === 'assistant');
            if (revIdx < 0) return prev;
            const idx = list.length - 1 - revIdx;
            const nextList = [...list];
            nextList[idx] = {
              ...nextList[idx]!,
              costUsd: evt.call.cost_usd ?? nextList[idx]!.costUsd,
              tokensSummary: summary,
            };
            return { ...prev, [evt.call.thread_id]: nextList };
          });
          appendLog(
            `用量记账 · ${evt.call.model} · 输出 ${evt.call.output_tokens} / 思考 ${evt.call.reasoning_tokens}`,
          );
          break;
        }

        case 'turn_completed': {
          appendLog(`Turn 已结束 · ${evt.turn_id} (${evt.status})`);
          const nextStatus: ThreadRecord['status'] =
            evt.status === 'completed'
              ? 'done'
              : evt.status === 'failed'
                ? 'error'
                : 'idle';
          setMessagesByThread((prev) =>
            mutateTurnMessage(prev, evt.thread_id, evt.turn_id, undefined, (msg) => ({
              ...msg,
              nodeId: evt.node_id || msg.nodeId,
              streaming: false,
              status: evt.status,
            })),
          );
          if (evt.node_id) {
            setBranchLeavesByThread((prev) => {
              const existing = prev[evt.thread_id] ?? [];
              if (existing.includes(evt.node_id)) return prev;
              return { ...prev, [evt.thread_id]: [evt.node_id, ...existing] };
            });
          }
          setTauriThreads((prev) =>
            prev
              ? prev.map((t) =>
                  t.id === evt.thread_id
                    ? {
                        ...t,
                        status: nextStatus,
                        active_leaf_id: evt.node_id || t.active_leaf_id,
                        updated_at_ms: Date.now(),
                      }
                    : t,
                )
              : prev,
          );
          setThreads((prev) =>
            prev.map((t) =>
              t.id === evt.thread_id
                ? {
                    ...t,
                    status: nextStatus,
                    active_leaf_id: evt.node_id || t.active_leaf_id,
                    updated_at_ms: Date.now(),
                  }
                : t,
            ),
          );
          break;
        }
      }

      const refreshThreadId = activeThreadIdRef.current ?? evtThreadId;
      void getTelemetryOverview(refreshThreadId)
        .then((next) => {
          if (!cancelled) setTauriTelemetry(next);
        })
        .catch(() => {});
    });

    return () => {
      cancelled = true;
      unsubAttention();
      unsubTelemetry();
      unsubRuntime();
    };
  }, [
    bridge.mode,
    activeThreadIdRef,
    tauriThreadsRef,
    setActiveThreadId,
    setTauriTelemetry,
    setTauriThreads,
    setTauriWorkspaces,
    setTauriRuntimeCalls,
    setTauriContextByThread,
    setThreads,
    setMessagesByThread,
    setEndpoints,
    setRoleRoutes,
    setQuotaCycles,
    setResolvedApprovals,
    setOperationsRevision,
    setCeoLog,
    setCodeLog,
  ]);
}
