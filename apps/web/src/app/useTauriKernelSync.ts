/**
 * Tauri kernel bootstrap hydration and live event subscriptions
 * (`os://attention-updated`, `os://telemetry-updated`, `os://runtime-event`).
 */
import { useEffect, useRef } from 'react';
import type { Dispatch, MutableRefObject, SetStateAction } from 'react';
import type { AttentionItem, ContextBreakdown, LlmCallTelemetry } from '../contracts/os.ts';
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
import type { PreviewAppState } from '../lib/preview-data.ts';

export interface UseTauriKernelSyncParams {
  bridge: RuntimeBridgeInfo;
  activeThreadIdRef: MutableRefObject<string | null>;
  tauriThreadsRef: MutableRefObject<ThreadSummary[] | null>;
  setActiveThreadId: Dispatch<SetStateAction<string | null>>;
  setTauriTelemetry: Dispatch<SetStateAction<TelemetryOverview | null>>;
  setTauriThreads: Dispatch<SetStateAction<ThreadSummary[] | null>>;
  setTauriWorkspaces: Dispatch<SetStateAction<WorkspaceSummary[]>>;
  setTauriRuntimeCalls: Dispatch<SetStateAction<LlmCallTelemetry[]>>;
  setTauriContextByThread: Dispatch<SetStateAction<Record<string, ContextBreakdown>>>;
  setState: Dispatch<SetStateAction<PreviewAppState>>;
  setResolvedApprovals: Dispatch<SetStateAction<Record<string, string>>>;
  setOperationsRevision: Dispatch<SetStateAction<number>>;
  setCeoLog: Dispatch<SetStateAction<string[]>>;
  setCodeLog: Dispatch<SetStateAction<string[]>>;
}

export function useTauriKernelSync({
  bridge,
  activeThreadIdRef,
  tauriThreadsRef,
  setActiveThreadId,
  setTauriTelemetry,
  setTauriThreads,
  setTauriWorkspaces,
  setTauriRuntimeCalls,
  setTauriContextByThread,
  setState,
  setResolvedApprovals,
  setOperationsRevision,
  setCeoLog,
  setCodeLog,
}: UseTauriKernelSyncParams) {
  // O(1) deduplication across incoming `usage_recorded` runtime events.
  const seenDedupeKeysRef = useRef(new Set<string>());

  useEffect(() => {
    if (bridge.mode !== 'tauri') return;

    let cancelled = false;

    void fetchBootstrapState()
      .then((boot) => {
        if (cancelled) return;
        setTauriTelemetry(boot.telemetry);
        setTauriThreads(boot.threads);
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
        setState((prev) => ({
          ...prev,
          endpoints: boot.pool_endpoints,
          roleRoutes: boot.role_routes.map((r) => ({
            role_id: r.role_id,
            studio_id: r.studio_id === 'code' ? 'code' : 'video',
            primary_pool_id: r.primary_pool_id,
            fallback_pool_ids: r.fallback_pool_ids,
          })),
          quotaCycles: boot.telemetry.quota_cycles,
        }));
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
        } else {
          void getTelemetryOverview(currentThreadId)
            .then((next) => {
              if (!cancelled) setTauriTelemetry(next);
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
          setTauriThreads((prev) =>
            prev
              ? prev.map((t) =>
                  t.id === evt.thread_id
                    ? { ...t, status: 'running', updated_at_ms: Date.now() }
                    : t,
                )
              : prev,
          );
          break;
        case 'context_snapshot':
          setTauriContextByThread((prev) => ({ ...prev, [evt.thread_id]: evt.breakdown }));
          return;
        case 'stream_delta':
          return;
        case 'tool_call_started':
          appendLog(`工具执行中 · ${evt.tool}`);
          break;
        case 'tool_call_finished':
          appendLog(`工具${evt.ok ? '完成' : '失败'} · ${evt.tool} (${evt.duration_ms}ms)`);
          break;
        case 'approval_requested':
          appendLog(`等待人工审批 · ${evt.tool} (${evt.attention_id})`);
          break;
        case 'ask_user_requested':
          appendLog(`等待人工确认 · ${evt.attention_id}`);
          break;
        case 'pool_failover':
          appendLog(`算力池切换 · ${evt.from_endpoint} → ${evt.to_endpoint} (${evt.reason})`);
          break;
        case 'usage_recorded':
          if (!seenDedupeKeysRef.current.has(evt.call.dedupe_key)) {
            seenDedupeKeysRef.current.add(evt.call.dedupe_key);
            setTauriRuntimeCalls((prev) => [...prev, evt.call]);
          }
          appendLog(
            `用量记账 · ${evt.call.model} · 输出 ${evt.call.output_tokens} / 思考 ${evt.call.reasoning_tokens}`,
          );
          break;
        case 'turn_completed':
          appendLog(`Turn 已结束 · ${evt.turn_id} (${evt.status})`);
          setTauriThreads((prev) =>
            prev
              ? prev.map((t) =>
                  t.id === evt.thread_id
                    ? {
                        ...t,
                        status:
                          evt.status === 'completed'
                            ? 'done'
                            : evt.status === 'failed'
                              ? 'error'
                              : 'idle',
                        active_leaf_id: evt.node_id || t.active_leaf_id,
                        updated_at_ms: Date.now(),
                      }
                    : t,
                )
              : prev,
          );
          break;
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
    setState,
    setResolvedApprovals,
    setOperationsRevision,
    setCeoLog,
    setCodeLog,
  ]);
}
