import type { Dispatch, SetStateAction } from 'react';
import type {
  AttentionItem,
  LlmProtocol,
  PoolEndpoint,
  RoleRoute,
  RoutingStrategy,
  StudioId,
} from '../../contracts/os.ts';
import {
  formatBridgeError,
  resolveAttentionItem,
  setPoolStrategy,
  setRoleRoute,
  togglePoolEndpoint,
  upsertPoolEndpoint,
  type RuntimeBridgeInfo,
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
  refreshOperations: () => void;
  pushMessage: (target: 'ceo' | 'code', text: string) => void;
}

export function useApprovalAndPoolActions({
  bridge,
  endpoints,
  setEndpoints,
  roleRoutes,
  setRoleRoutes,
  poolStrategies,
  setPoolStrategies,
  pendingItems,
  setResolvedApprovals,
  refreshOperations,
  pushMessage,
}: UseApprovalAndPoolActionsParams) {
  const handleResolveApproval = (
    id: string,
    decision: string,
    resolutionPayload?: Record<string, unknown>,
  ) => {
    setResolvedApprovals((prev) => ({ ...prev, [id]: decision }));
    const targetItem = pendingItems?.find((item) => item.id === id);
    const resolution = {
      approved: resolutionPayload?.approved ?? true,
      verified: resolutionPayload?.verified ?? true,
      decision,
      kind: targetItem?.kind ?? 'approval',
      resolved_by: 'ceo_human',
      ...resolutionPayload,
    };

    void resolveAttentionItem(id, resolution)
      .then(refreshOperations)
      .catch((err) => {
        setResolvedApprovals((prev) => {
          const next = { ...prev };
          delete next[id];
          return next;
        });
        pushMessage('ceo', `处置审批 ${id} 失败: ${formatBridgeError(err)}`);
      });
  };

  const handleChangeRoute = async (
    roleId: string,
    poolId: string,
    explicitStudioId?: StudioId,
  ): Promise<void> => {
    if (!poolId) return;
    const existingRoute = explicitStudioId
      ? roleRoutes.find((r) => r.role_id === roleId && r.studio_id === explicitStudioId)
      : roleRoutes.find((r) => r.role_id === roleId);
    const studioId: StudioId =
      explicitStudioId ??
      existingRoute?.studio_id ??
      (roleId === 'video_director' || roleId === 'voice_actor' || roleId.startsWith('video')
        ? 'video'
        : 'code');
    const fallbackPoolIds = existingRoute?.fallback_pool_ids ?? [];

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
      pushMessage('ceo', `更新角色路由 ${studioId}:${roleId} 失败: ${formatBridgeError(err)}`);
      throw err;
    }
  };

  const handleToggleEndpoint = (id: string) => {
    const target = endpoints.find((ep) => ep.id === id);
    if (!target) return;
    const nextEnabled = !target.enabled;

    setEndpoints((prev) =>
      prev.map((ep) => (ep.id === id ? { ...ep, enabled: nextEnabled } : ep)),
    );

    if (bridge.mode === 'tauri') {
      void togglePoolEndpoint(id, nextEnabled, () => ({ ...target, enabled: nextEnabled }))
        .then((saved) => {
          setEndpoints((prev) => prev.map((ep) => (ep.id === saved.id ? saved : ep)));
        })
        .catch((err) => {
          setEndpoints((prev) =>
            prev.map((ep) => (ep.id === id ? { ...ep, enabled: target.enabled } : ep)),
          );
          pushMessage('ceo', `切换端点 ${id} 状态失败: ${formatBridgeError(err)}`);
        });
    }
  };

  const handleChangeStrategy = (poolId: string, strategy: RoutingStrategy) => {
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
        pushMessage('ceo', `保存池策略 ${poolId} 失败: ${formatBridgeError(err)}`);
      });
  };

  const handleAddEndpoint = (
    baseUrl: string,
    modelName: string,
    options?: { protocol?: LlmProtocol; poolId?: string; secret?: string },
  ) => {
    const protocol = options?.protocol ?? 'openai_completions';
    const poolId = options?.poolId?.trim() || 'pool_api_sticky';
    const req: UpsertPoolEndpointRequest = {
      id: `ep_custom_${Date.now().toString().slice(-4)}`,
      pool_id: poolId,
      endpoint_kind: {
        kind: 'llm_api',
        protocol,
        base_url: baseUrl,
      },
      credential_ref: `keychain:meridian/${poolId}`,
      models: [modelName],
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
        pushMessage('ceo', `添加端点失败: ${formatBridgeError(err)}`);
      });
  };

  const handleAddCliEndpoint = async (request: UpsertPoolEndpointRequest) => {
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
      pushMessage('ceo', `注册驱动 ${request.pool_id} 失败: ${formatBridgeError(err)}`);
      throw err;
    }
  };

  return {
    handleResolveApproval,
    handleChangeRoute,
    handleToggleEndpoint,
    handleChangeStrategy,
    handleAddEndpoint,
    handleAddCliEndpoint,
  };
}
