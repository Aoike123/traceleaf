import { useMemo, useRef, type Dispatch, type SetStateAction } from 'react';
import type {
  AttentionItem,
  ComboHubRecord,
  DepartmentRecord,
  EmployeeRecord,
  ExecutionTrack,
  LlmProtocol,
  MethodComboBinding,
  PoolEndpoint,
  RoleRoute,
  RoutingStrategy,
  StudioId,
  ThreadRecord,
  UpsertComboHubRequest,
  UpsertDepartmentRequest,
  UpsertEmployeeRequest,
  UsagePriority,
} from '../../contracts/os.ts';
import {
  bindProjectMethod,
  deleteComboHub,
  deleteDepartment,
  deleteEmployee,
  deletePoolEndpoint,
  formatBridgeError,
  linkMethodComboHub,
  probePoolEndpoint,
  resolveAttentionItem,
  setEmployeeMethodHub,
  setPoolStrategy,
  setRoleRoute,
  switchThreadComboHub,
  switchTrack,
  togglePoolEndpoint,
  upsertComboHub,
  upsertDepartment,
  upsertEmployee,
  upsertPoolEndpoint,
  type ProbeEndpointResult,
  type RuntimeBridgeInfo,
  type ThreadSummary,
  type UpsertPoolEndpointRequest,
} from '../../lib/bridge.ts';

export function upsertRoleRoute(list: RoleRoute[], nextRoute: RoleRoute): RoleRoute[] {
  let replaced = false;
  const updated = list.map((r) => {
    if (r.role_id !== nextRoute.role_id || r.studio_id !== nextRoute.studio_id) return r;
    replaced = true;
    return nextRoute;
  });
  return replaced ? updated : [...updated, nextRoute];
}

export interface UseApprovalAndPoolActionsParams {
  bridge: RuntimeBridgeInfo;
  endpoints: PoolEndpoint[];
  setEndpoints: Dispatch<SetStateAction<PoolEndpoint[]>>;
  roleRoutes: RoleRoute[];
  setRoleRoutes: Dispatch<SetStateAction<RoleRoute[]>>;
  poolStrategies: Record<string, RoutingStrategy>;
  setPoolStrategies: Dispatch<SetStateAction<Record<string, RoutingStrategy>>>;
  pendingItems: AttentionItem[] | undefined;
  setResolvedApprovals: Dispatch<SetStateAction<Record<string, string>>>;
  setDepartments: Dispatch<SetStateAction<DepartmentRecord[]>>;
  setEmployees: Dispatch<SetStateAction<EmployeeRecord[]>>;
  setComboHubs: Dispatch<SetStateAction<ComboHubRecord[]>>;
  setMethodComboBindings: Dispatch<SetStateAction<MethodComboBinding[]>>;
  setProjectMethodBindings?: Dispatch<SetStateAction<Record<string, string | null>>>;
  setThreads: Dispatch<SetStateAction<ThreadRecord[]>>;
  setTauriThreads: Dispatch<SetStateAction<ThreadSummary[] | null>>;
  refreshOperations: () => void;
  pushMessage: (target: 'ops' | 'code', text: string) => void;
}

export function mergeMethodComboBindings(
  prev: readonly MethodComboBinding[],
  methodId: string,
  nextForMethod: readonly MethodComboBinding[],
): MethodComboBinding[] {
  const retained = prev.filter((b) => b.method_id !== methodId);
  const replaced = nextForMethod.filter((b) => b.method_id === methodId);
  return [...retained, ...replaced];
}

export function useApprovalAndPoolActions(params: UseApprovalAndPoolActionsParams) {
  const paramsRef = useRef(params);
  paramsRef.current = params;

  return useMemo(() => {
    const handleResolveApproval = async (
      id: string,
      decision: string,
      resolutionPayload?: Record<string, unknown>,
    ): Promise<{ ok: boolean; error?: string }> => {
      const { pendingItems, setResolvedApprovals, refreshOperations, pushMessage } =
        paramsRef.current;
      setResolvedApprovals((prev) => ({ ...prev, [id]: decision }));
      const targetItem = pendingItems?.find((item) => item.id === id);
      const resolution = {
        approved: resolutionPayload?.approved ?? true,
        verified: resolutionPayload?.verified ?? true,
        decision,
        kind: targetItem?.kind ?? 'approval',
        resolved_by: 'human_operator',
        ...resolutionPayload,
      };

      try {
        await resolveAttentionItem(id, resolution);
        refreshOperations();
        return { ok: true };
      } catch (err) {
        const error = formatBridgeError(err);
        setResolvedApprovals((prev) => {
          const next = { ...prev };
          delete next[id];
          return next;
        });
        pushMessage('ops', `处置审批 ${id} 失败: ${error}`);
        return { ok: false, error };
      }
    };

    const handleChangeRoute = async (
      roleId: string,
      poolId: string,
      explicitStudioId?: StudioId,
      explicitFallbackPoolIds?: string[],
    ): Promise<void> => {
      if (!poolId) return;
      const { bridge, roleRoutes, setRoleRoutes, pushMessage } = paramsRef.current;
      const existingRoute = explicitStudioId
        ? roleRoutes.find((r) => r.role_id === roleId && r.studio_id === explicitStudioId)
        : roleRoutes.find((r) => r.role_id === roleId);
      const studioId: StudioId =
        explicitStudioId ??
        existingRoute?.studio_id ??
        (roleId === 'video_director' || roleId === 'voice_actor' || roleId.startsWith('video')
          ? 'video'
          : 'code');
      const fallbackPoolIds = explicitFallbackPoolIds ?? existingRoute?.fallback_pool_ids ?? [];

      const optimistic: RoleRoute = {
        role_id: roleId,
        studio_id: studioId,
        primary_pool_id: poolId,
        fallback_pool_ids: fallbackPoolIds,
      };
      setRoleRoutes((prev) => upsertRoleRoute(prev, optimistic));

      if (bridge.mode !== 'tauri') return;

      try {
        const saved = await setRoleRoute({
          role_id: roleId,
          studio_id: studioId,
          primary_pool_id: poolId,
          fallback_pool_ids: fallbackPoolIds,
        });
        const normalized: RoleRoute = {
          role_id: saved.role_id,
          studio_id: saved.studio_id,
          primary_pool_id: saved.primary_pool_id,
          fallback_pool_ids: saved.fallback_pool_ids,
        };
        setRoleRoutes((prev) => upsertRoleRoute(prev, normalized));
      } catch (err) {
        if (existingRoute) {
          setRoleRoutes((prev) => upsertRoleRoute(prev, existingRoute));
        }
        pushMessage('ops', `更新角色路由 ${studioId}:${roleId} 失败: ${formatBridgeError(err)}`);
        throw err;
      }
    };

    const handleToggleEndpoint = async (id: string): Promise<void> => {
      const { endpoints, setEndpoints, pushMessage } = paramsRef.current;
      const target = endpoints.find((ep) => ep.id === id);
      if (!target) return;
      const nextEnabled = !target.enabled;

      setEndpoints((prev) =>
        prev.map((ep) => (ep.id === id ? { ...ep, enabled: nextEnabled } : ep)),
      );

      try {
        const saved = await togglePoolEndpoint(id, nextEnabled, () => ({
          ...target,
          enabled: nextEnabled,
        }));
        setEndpoints((prev) => prev.map((ep) => (ep.id === saved.id ? saved : ep)));
      } catch (err) {
        setEndpoints((prev) =>
          prev.map((ep) => (ep.id === id ? { ...ep, enabled: target.enabled } : ep)),
        );
        pushMessage('ops', `切换端点 ${id} 状态失败: ${formatBridgeError(err)}`);
        throw err;
      }
    };

    const handleDeleteEndpoint = async (id: string): Promise<void> => {
      const { endpoints, setEndpoints, pushMessage } = paramsRef.current;
      const targetIndex = endpoints.findIndex((ep) => ep.id === id);
      const target = targetIndex >= 0 ? endpoints[targetIndex] : undefined;
      setEndpoints((prev) => prev.filter((ep) => ep.id !== id));
      try {
        await deletePoolEndpoint(id);
      } catch (err) {
        if (target) {
          setEndpoints((prev) => {
            if (prev.some((ep) => ep.id === id)) return prev;
            const next = [...prev];
            const insertAt = Math.min(targetIndex, next.length);
            next.splice(insertAt, 0, target);
            return next;
          });
        }
        pushMessage('ops', `删除端点 ${id} 失败: ${formatBridgeError(err)}`);
        throw err;
      }
    };

    const handleProbeEndpoint = async (id: string): Promise<ProbeEndpointResult> => {
      const { setEndpoints } = paramsRef.current;
      const res = await probePoolEndpoint(id);
      setEndpoints((prev) =>
        prev.map((ep) =>
          ep.id === id
            ? {
                ...ep,
                avg_latency_ms: res.latency_ms,
                auth_invalid_at_ms: res.ok ? null : Date.now(),
                models: res.detected_models.length > 0 ? res.detected_models : ep.models,
                supported_models:
                  res.detected_models.length > 0 ? res.detected_models : ep.supported_models,
              }
            : ep,
        ),
      );
      return res;
    };

    const handleChangeStrategy = (poolId: string, strategy: RoutingStrategy) => {
      const { bridge, poolStrategies, setPoolStrategies, pushMessage } = paramsRef.current;
      const previous = poolStrategies[poolId];
      setPoolStrategies((prev) => ({ ...prev, [poolId]: strategy }));
      if (bridge.mode !== 'tauri') return;

      void setPoolStrategy(poolId, strategy)
        .then((saved) => {
          setPoolStrategies((prev) => ({ ...prev, ...saved }));
        })
        .catch((err) => {
          setPoolStrategies((prev) => {
            const next = { ...prev };
            if (previous) next[poolId] = previous;
            else delete next[poolId];
            return next;
          });
          pushMessage('ops', `保存池策略 ${poolId} 失败: ${formatBridgeError(err)}`);
        });
    };

    const handleAddEndpoint = (
      baseUrl: string,
      modelName: string,
      options?: {
        protocol?: LlmProtocol;
        poolId?: string;
        secret?: string;
        supportedModels?: string[];
      },
    ) => {
      const { endpoints, setEndpoints, pushMessage } = paramsRef.current;
      const protocol = options?.protocol ?? 'openai_completions';
      const fallbackPool =
        endpoints.find((ep) => ep.endpoint_kind.kind === 'llm_api')?.pool_id ?? 'pool_custom_llm';
      const poolId = options?.poolId?.trim() || fallbackPool;
      const models =
        options?.supportedModels && options.supportedModels.length > 0
          ? options.supportedModels
          : [modelName.trim()].filter(Boolean);
      const req: UpsertPoolEndpointRequest = {
        id: `ep_custom_${Date.now().toString().slice(-4)}`,
        pool_id: poolId,
        endpoint_kind: {
          kind: 'llm_api',
          protocol,
          base_url: baseUrl,
        },
        credential_ref: `keychain:meridian/${poolId}`,
        models,
        weight: 80,
        max_concurrency: 4,
        enabled: true,
        ...(options?.secret ? { secret: options.secret } : {}),
      };
      void upsertPoolEndpoint(req)
        .then((saved) => {
          setEndpoints((prev) => [...prev, saved]);
        })
        .catch((err) => {
          pushMessage('ops', `添加端点失败: ${formatBridgeError(err)}`);
        });
    };

    const handleAddCliEndpoint = async (request: UpsertPoolEndpointRequest) => {
      const { setEndpoints, setPoolStrategies, pushMessage } = paramsRef.current;
      try {
        const saved = await upsertPoolEndpoint(request);
        setEndpoints((prev) => {
          const exists = prev.some((ep) => ep.id === saved.id);
          return exists
            ? prev.map((ep) => (ep.id === saved.id ? saved : ep))
            : [...prev, saved];
        });
        setPoolStrategies((prev) =>
          prev[saved.pool_id] ? prev : { ...prev, [saved.pool_id]: 'sticky_priority' },
        );
      } catch (err) {
        pushMessage('ops', `注册驱动 ${request.pool_id} 失败: ${formatBridgeError(err)}`);
        throw err;
      }
    };

    const handleSwitchTrack = async (
      threadId: string,
      track: ExecutionTrack,
      unpinPool?: boolean,
    ): Promise<void> => {
      const { setThreads, setTauriThreads, pushMessage } = paramsRef.current;
      try {
        const updated = await switchTrack(threadId, track, unpinPool);
        setThreads((prev) =>
          prev.map((t) =>
            t.id === threadId
              ? {
                  ...t,
                  track: updated.track,
                  pinned_pool_id: updated.pinned_pool_id ?? null,
                  usage_priority: updated.usage_priority ?? t.usage_priority,
                  usage_priority_explicit:
                    updated.usage_priority_explicit ?? t.usage_priority_explicit,
                }
              : t,
          ),
        );
        setTauriThreads((prev) =>
          prev ? prev.map((t) => (t.id === threadId ? updated : t)) : prev,
        );
      } catch (err) {
        pushMessage('ops', `切换会话路由失败: ${formatBridgeError(err)}`);
        throw err;
      }
    };

    const handleSwitchThreadComboHub = async (
      threadId: string,
      comboHubId: string | null,
      persistForEmployeeId?: string | null,
      usagePriority?: UsagePriority | null,
      pinnedPoolId?: string | null,
    ): Promise<void> => {
      const { setThreads, setTauriThreads, setEmployees, pushMessage } = paramsRef.current;
      try {
        const updated = await switchThreadComboHub(
          threadId,
          comboHubId,
          persistForEmployeeId,
          usagePriority,
          pinnedPoolId,
        );
        setThreads((prev) =>
          prev.map((t) =>
            t.id === threadId
              ? {
                  ...t,
                  track: updated.track,
                  combo_hub_id: updated.combo_hub_id,
                  usage_priority: updated.usage_priority,
                  usage_priority_explicit: updated.usage_priority_explicit,
                  pinned_pool_id: updated.pinned_pool_id,
                  missing_combo_hub: updated.missing_combo_hub ?? null,
                }
              : t,
          ),
        );
        setTauriThreads((prev) =>
          prev ? prev.map((t) => (t.id === threadId ? updated : t)) : prev,
        );
        if (persistForEmployeeId) {
          setEmployees((prev) =>
            prev.map((e) =>
              e.id === persistForEmployeeId
                ? {
                    ...e,
                    combo_hub_id: comboHubId,
                    missing_combo_hub: null,
                    ...(usagePriority
                      ? { model_hub: { ...e.model_hub, usage_priority: usagePriority } }
                      : {}),
                  }
                : e,
            ),
          );
        }
      } catch (err) {
        pushMessage('ops', `切换组合配置失败: ${formatBridgeError(err)}`);
        throw err;
      }
    };

    const handleUpsertDepartment = async (request: UpsertDepartmentRequest) => {
      const { setDepartments } = paramsRef.current;
      const saved = await upsertDepartment(request);
      setDepartments((prev) =>
        prev.some((d) => d.id === saved.id)
          ? prev.map((d) => (d.id === saved.id ? saved : d))
          : [...prev, saved],
      );
      return saved;
    };

    const handleDeleteDepartment = async (id: string) => {
      const { setDepartments, setEmployees } = paramsRef.current;
      await deleteDepartment(id);
      setDepartments((prev) => prev.filter((d) => d.id !== id));
      setEmployees((prev) => prev.filter((e) => e.department_id !== id));
    };

    const handleUpsertEmployee = async (request: UpsertEmployeeRequest) => {
      const { setEmployees } = paramsRef.current;
      const saved = await upsertEmployee(request);
      setEmployees((prev) =>
        prev.some((e) => e.id === saved.id)
          ? prev.map((e) => (e.id === saved.id ? saved : e))
          : [...prev, saved],
      );
      return saved;
    };

    const handleDeleteEmployee = async (id: string) => {
      const { setEmployees } = paramsRef.current;
      await deleteEmployee(id);
      setEmployees((prev) => prev.filter((e) => e.id !== id));
    };

    const handleSetEmployeeMethodHub = async (
      employeeId: string,
      methodId: string | null,
      comboHubId: string | null,
    ) => {
      const { setEmployees } = paramsRef.current;
      const saved = await setEmployeeMethodHub(employeeId, methodId, comboHubId);
      setEmployees((prev) => prev.map((e) => (e.id === saved.id ? saved : e)));
      return saved;
    };

    const handleUpsertComboHub = async (request: UpsertComboHubRequest) => {
      const { setComboHubs } = paramsRef.current;
      const saved = await upsertComboHub(request);
      setComboHubs((prev) =>
        prev.some((h) => h.id === saved.id)
          ? prev.map((h) => (h.id === saved.id ? saved : h))
          : [...prev, saved],
      );
      return saved;
    };

    const handleDeleteComboHub = async (id: string) => {
      const { setComboHubs, setMethodComboBindings } = paramsRef.current;
      await deleteComboHub(id);
      setComboHubs((prev) => prev.filter((h) => h.id !== id));
      setMethodComboBindings((prev) => prev.filter((b) => b.combo_hub_id !== id));
    };

    const handleLinkMethodComboHub = async (
      methodId: string,
      comboHubId: string,
      options?: { isRecommended?: boolean; sortOrder?: number; unlink?: boolean },
    ) => {
      const { setMethodComboBindings } = paramsRef.current;
      const next = await linkMethodComboHub(methodId, comboHubId, options);
      setMethodComboBindings((prev) => mergeMethodComboBindings(prev, methodId, next));
      return next;
    };

    const handleBindProjectMethod = async (workspaceId: string, methodId: string | null) => {
      const { setProjectMethodBindings, refreshOperations } = paramsRef.current;
      const saved = await bindProjectMethod(workspaceId, methodId);
      setProjectMethodBindings?.((prev) => ({
        ...prev,
        [saved.workspace_id]: saved.method_id ?? null,
      }));
      refreshOperations();
      return saved;
    };

    return {
      handleResolveApproval,
      handleChangeRoute,
      handleToggleEndpoint,
      handleDeleteEndpoint,
      handleProbeEndpoint,
      handleChangeStrategy,
      handleAddEndpoint,
      handleAddCliEndpoint,
      handleSwitchTrack,
      handleSwitchThreadComboHub,
      handleUpsertDepartment,
      handleDeleteDepartment,
      handleUpsertEmployee,
      handleDeleteEmployee,
      handleSetEmployeeMethodHub,
      handleUpsertComboHub,
      handleDeleteComboHub,
      handleLinkMethodComboHub,
      handleBindProjectMethod,
    };
  }, []);
}
