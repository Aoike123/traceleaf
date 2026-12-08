/**
 * Tauri kernel bootstrap hydration and live event subscriptions
 * (`os://attention-updated`, `os://telemetry-updated`, `os://runtime-event`, `os://runtime-lagged`).
 * Accumulates live `stream_delta` (reasoning vs output strictly separated) and
 * `tool_call_started` / `tool_call_finished` idempotently by `(threadId, turnId)`.
 */
import { useEffect, useRef } from 'react';
import type { Dispatch, MutableRefObject, SetStateAction } from 'react';
import type {
  AttentionItem,
  CliDriverPreset,
  CliProtocolDescriptor,
  ComboHubRecord,
  ContextBreakdown,
  DepartmentRecord,
  DriverDescriptor,
  EmployeeRecord,
  LlmCallTelemetry,
  LlmProtocolDescriptor,
  MediaJobTelemetry,
  MethodComboBinding,
  PoolEndpoint,
  QuotaCycleSnapshot,
  RoleRoute,
  RoutingStrategy,
  StudioDescriptor,
  ThreadNode,
  ThreadRecord,
  WorkedStep,
} from '../contracts/os.ts';
import {
  fetchBootstrapState,
  formatBridgeError,
  getTelemetryOverview,
  listPoolStrategies,
  listRecentMediaJobs,
  subscribeKernelEvent,
  type BridgeStatus,
  type RuntimeBridgeInfo,
  type RuntimeEvent,
  type TelemetryOverview,
  type ThreadSummary,
  type TurnFinishStatus,
  type WorkspaceSummary,
} from '../lib/bridge.ts';
import type { ThreadTurnMessage } from '../lib/telemetry-models.ts';
import {
  fetchThreadHistory,
  historyViewToTurnMessages,
} from '../lib/thread-actions.ts';
import {
  formatTrackLabel,
  isTerminalTurnStatus,
  mergeScopedTelemetryOverview,
  reconcileTurnAckMessages,
  reconcileTurnMessage,
  toThreadRecord,
} from './kernelMessageMapper.ts';

export {
  formatTrackLabel,
  isTerminalTurnStatus,
  mergeScopedTelemetryOverview,
  reconcileTurnAckMessages,
  reconcileTurnMessage,
  toThreadRecord,
};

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
  setPoolStrategies: Dispatch<SetStateAction<Record<string, RoutingStrategy>>>;
  setQuotaCycles: Dispatch<SetStateAction<QuotaCycleSnapshot[]>>;
  setDepartments: Dispatch<SetStateAction<DepartmentRecord[]>>;
  setEmployees: Dispatch<SetStateAction<EmployeeRecord[]>>;
  setComboHubs: Dispatch<SetStateAction<ComboHubRecord[]>>;
  setMethodComboBindings: Dispatch<SetStateAction<MethodComboBinding[]>>;
  setRecentMediaJobs: Dispatch<SetStateAction<MediaJobTelemetry[]>>;
  setStudioDescriptors?: Dispatch<SetStateAction<StudioDescriptor[]>>;
  setMediaDriverDescriptors?: Dispatch<SetStateAction<DriverDescriptor[]>>;
  setLlmProtocolDescriptors?: Dispatch<SetStateAction<LlmProtocolDescriptor[]>>;
  setCliProtocolDescriptors?: Dispatch<SetStateAction<CliProtocolDescriptor[]>>;
  setBootstrapCliPresets?: Dispatch<SetStateAction<CliDriverPreset[] | undefined>>;
  setResolvedApprovals: Dispatch<SetStateAction<Record<string, string>>>;
  setOperationsRevision: Dispatch<SetStateAction<number>>;
  setBridgeStatus?: Dispatch<SetStateAction<BridgeStatus>>;
  setBridgeError?: Dispatch<SetStateAction<string | undefined>>;
  setOpsLog: Dispatch<SetStateAction<string[]>>;
  setCodeLog: Dispatch<SetStateAction<string[]>>;
  onTurnCompleted?: (evt: { threadId: string; turnId: string; status: TurnFinishStatus }) => void;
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
  setPoolStrategies,
  setQuotaCycles,
  setDepartments,
  setEmployees,
  setComboHubs,
  setMethodComboBindings,
  setRecentMediaJobs,
  setStudioDescriptors,
  setMediaDriverDescriptors,
  setLlmProtocolDescriptors,
  setCliProtocolDescriptors,
  setBootstrapCliPresets,
  setResolvedApprovals,
  setOperationsRevision,
  setBridgeStatus,
  setBridgeError,
  setOpsLog,
  setCodeLog,
  onTurnCompleted,
}: UseTauriKernelSyncParams) {
  const seenDedupeKeysRef = useRef(new Set<string>());
  const onTurnCompletedRef = useRef(onTurnCompleted);
  onTurnCompletedRef.current = onTurnCompleted;

  // Hydrate persisted thread nodes & branch leaves whenever activeThreadId changes in Tauri mode.
  useEffect(() => {
    if (bridge.mode !== 'tauri' || !activeThreadId) return;
    let cancelled = false;
    void fetchThreadHistory(activeThreadId)
      .then((view) => {
        if (cancelled) return;
        const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
        setBranchLeavesByThread((prev) => ({ ...prev, [activeThreadId]: branchLeaves }));
        setThreadNodes((prev) => [...prev.filter((n) => n.thread_id !== activeThreadId), ...nodes]);
        setMessagesByThread((prev) => {
          const existing = prev[activeThreadId] ?? [];
          const activeStreaming = existing.filter((m) => m.streaming);
          const merged = [...activeMessages];
          for (const s of activeStreaming) {
            if (!merged.some((m) => m.turnId && m.turnId === s.turnId)) {
              merged.push(s);
            }
          }
          return { ...prev, [activeThreadId]: merged };
        });
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [activeThreadId, bridge.mode, setBranchLeavesByThread, setMessagesByThread, setThreadNodes]);

  useEffect(() => {
    if (bridge.mode !== 'tauri') {
      setBridgeStatus?.('disconnected');
      setBridgeError?.(undefined);
      return;
    }

    let cancelled = false;
    setBridgeStatus?.('connecting');
    setBridgeError?.(undefined);

    const hydrateBootstrap = () =>
      Promise.all([fetchBootstrapState(), listPoolStrategies().catch(() => ({}))])
        .then(([boot, strategies]) => {
          if (cancelled) return;
          setBridgeStatus?.('connected');
          setBridgeError?.(undefined);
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
              studio_id: r.studio_id,
              primary_pool_id: r.primary_pool_id,
              fallback_pool_ids: r.fallback_pool_ids,
            })),
          );
          if (strategies && typeof strategies === 'object') {
            setPoolStrategies(strategies as Record<string, RoutingStrategy>);
          }
          setQuotaCycles(boot.telemetry.quota_cycles);
          if (boot.departments) setDepartments(boot.departments);
          if (boot.employees) setEmployees(boot.employees);
          if (boot.combo_hubs) setComboHubs(boot.combo_hubs);
          if (boot.method_combo_bindings) setMethodComboBindings(boot.method_combo_bindings);
          if (boot.recent_media_jobs) setRecentMediaJobs(boot.recent_media_jobs);
          if (boot.studio_descriptors) setStudioDescriptors?.(boot.studio_descriptors);
          if (boot.media_driver_descriptors) {
            setMediaDriverDescriptors?.(boot.media_driver_descriptors);
          }
          if (boot.llm_protocol_descriptors) {
            setLlmProtocolDescriptors?.(boot.llm_protocol_descriptors);
          }
          if (boot.cli_protocol_descriptors) {
            setCliProtocolDescriptors?.(boot.cli_protocol_descriptors);
          }
          if (boot.cli_presets?.length) setBootstrapCliPresets?.(boot.cli_presets);
        })
        .catch((err) => {
          if (!cancelled) {
            const msg = formatBridgeError(err);
            setBridgeStatus?.('error');
            setBridgeError?.(msg);
            const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
            setOpsLog((prev) => [
              ...prev,
              `${stamp} · Tauri 初始化拉取失败: ${msg}`,
            ]);
          }
        });

    void hydrateBootstrap();

    const refreshMediaJobs = () => {
      void listRecentMediaJobs(null, null)
        .then((jobs) => {
          if (!cancelled) setRecentMediaJobs(jobs);
        })
        .catch(() => {});
    };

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
        refreshMediaJobs();
      },
    );

    const unsubTelemetry = subscribeKernelEvent<Partial<TelemetryOverview> | null>(
      'os://telemetry-updated',
      (payload) => {
        if (cancelled) return;
        refreshMediaJobs();
        const currentThreadId = activeThreadIdRef.current;
        const incomingThreadId =
          payload && typeof payload === 'object' ? (payload.session_thread_id ?? null) : null;
        if (
          payload &&
          typeof payload === 'object' &&
          typeof payload.total_cost_usd === 'number' &&
          typeof payload.total_output_tokens === 'number' &&
          typeof payload.total_reasoning_tokens === 'number'
        ) {
          setTauriTelemetry((prev) => mergeScopedTelemetryOverview(prev, payload, currentThreadId));
          if (Array.isArray(payload.quota_cycles)) {
            setQuotaCycles(payload.quota_cycles);
          }
          if (currentThreadId && incomingThreadId === currentThreadId) {
            return;
          }
          if (!currentThreadId) return;
        }
        if (currentThreadId && incomingThreadId !== currentThreadId) {
          return;
        }
        void getTelemetryOverview(currentThreadId)
          .then((next) => {
            if (!cancelled) {
              setTauriTelemetry(next);
              setQuotaCycles(next.quota_cycles);
            }
          })
          .catch(() => {});
      },
    );

    const unsubLagged = subscribeKernelEvent<{ skipped?: number }>('os://runtime-lagged', () => {
      if (cancelled) return;
      void hydrateBootstrap();
      const tid = activeThreadIdRef.current;
      if (tid) {
        void fetchThreadHistory(tid)
          .then((view) => {
            if (cancelled) return;
            const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
            setBranchLeavesByThread((prev) => ({ ...prev, [tid]: branchLeaves }));
            setThreadNodes((prev) => [...prev.filter((n) => n.thread_id !== tid), ...nodes]);
            setMessagesByThread((prev) => ({ ...prev, [tid]: activeMessages }));
          })
          .catch(() => {});
      }
    });

    const unsubRuntime = subscribeKernelEvent<RuntimeEvent>('os://runtime-event', (evt) => {
      if (cancelled || !evt || typeof evt !== 'object' || typeof evt.type !== 'string') return;
      const evtThreadId = evt.type === 'usage_recorded' ? evt.call.thread_id : evt.thread_id;
      const threadMatch = (tauriThreadsRef.current ?? []).find((t) => t.id === evtThreadId);
      const logTarget: 'ops' | 'code' = threadMatch?.studio_id === 'code' ? 'code' : 'ops';
      const appendLog = (msg: string) => {
        const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
        const entry = `${stamp} · ${msg}`;
        if (logTarget === 'code') setCodeLog((prev) => [...prev, entry]);
        else setOpsLog((prev) => [...prev, entry]);
      };

      switch (evt.type) {
        case 'turn_started':
          appendLog(`Turn 已启动 · ${evt.thread_id} (${evt.turn_id})`);
          setMessagesByThread((prev) =>
            reconcileTurnMessage(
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
                  t.id === evt.thread_id && t.status !== 'done' && t.status !== 'error'
                    ? { ...t, status: 'running', updated_at_ms: Date.now() }
                    : t,
                )
              : prev,
          );
          setThreads((prev) =>
            prev.map((t) =>
              t.id === evt.thread_id && t.status !== 'done' && t.status !== 'error'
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
            reconcileTurnMessage(prev, evt.thread_id, evt.turn_id, undefined, (msg) => {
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
            reconcileTurnMessage(prev, evt.thread_id, evt.turn_id, undefined, (msg) => {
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
            reconcileTurnMessage(prev, evt.thread_id, evt.turn_id, undefined, (msg) => {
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
            reconcileTurnMessage(
              prev,
              evt.thread_id,
              evt.turn_id,
              undefined,
              (msg) => ({
                ...msg,
                nodeId: evt.node_id || msg.nodeId,
                streaming: false,
                status: evt.status,
              }),
              { allowReopenTerminal: true },
            ),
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
          onTurnCompletedRef.current?.({
            threadId: evt.thread_id,
            turnId: evt.turn_id,
            status: evt.status,
          });
          break;
        }
      }

      const activeId = activeThreadIdRef.current;
      if (activeId && evtThreadId !== activeId) {
        return;
      }
      const refreshThreadId = activeId ?? evtThreadId;
      void getTelemetryOverview(refreshThreadId)
        .then((next) => {
          if (!cancelled) {
            setTauriTelemetry((prev) => mergeScopedTelemetryOverview(prev, next, activeThreadIdRef.current));
          }
        })
        .catch(() => {});
    });

    return () => {
      cancelled = true;
      unsubAttention();
      unsubTelemetry();
      unsubLagged();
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
    setThreadNodes,
    setBranchLeavesByThread,
    setMessagesByThread,
    setEndpoints,
    setRoleRoutes,
    setPoolStrategies,
    setQuotaCycles,
    setDepartments,
    setEmployees,
    setComboHubs,
    setMethodComboBindings,
    setRecentMediaJobs,
    setStudioDescriptors,
    setMediaDriverDescriptors,
    setBootstrapCliPresets,
    setResolvedApprovals,
    setOperationsRevision,
    setBridgeStatus,
    setBridgeError,
    setOpsLog,
    setCodeLog,
  ]);
}
