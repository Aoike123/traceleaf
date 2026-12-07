/**
 * Workbench command handlers for CEO dispatch, Code Studio turns,
 * CEO approval resolution, and pool/endpoint administration.
 */
import type { Dispatch, MutableRefObject, SetStateAction } from 'react';
import type {
  AttentionItem,
  ExecutionTrack,
  PoolEndpoint,
  PlaybookRun,
  RoleRoute,
  RoutingStrategy,
  StudioId,
} from '../contracts/os.ts';
import {
  createThread,
  getTelemetryOverview,
  resolveAttentionItem,
  sendTurn,
  setRoleRoute,
  togglePoolEndpoint,
  upsertPoolEndpoint,
  type RuntimeBridgeInfo,
  type TelemetryOverview,
  type ThreadSummary,
  type UpsertPoolEndpointRequest,
  type WorkspaceSummary,
} from '../lib/bridge.ts';
import type { PreviewAppState } from '../lib/preview-data.ts';
import type { ComposerQueueItem } from '../shell/Composer.tsx';

export interface UseWorkbenchActionsParams {
  bridge: RuntimeBridgeInfo;
  state: PreviewAppState;
  setState: Dispatch<SetStateAction<PreviewAppState>>;
  tauriWorkspaces: WorkspaceSummary[];
  tauriThreadsRef: MutableRefObject<ThreadSummary[] | null>;
  activeThreadIdRef: MutableRefObject<string | null>;
  setActiveThreadId: Dispatch<SetStateAction<string | null>>;
  setTauriThreads: Dispatch<SetStateAction<ThreadSummary[] | null>>;
  setTauriTelemetry: Dispatch<SetStateAction<TelemetryOverview | null>>;
  pendingItems: AttentionItem[] | undefined;
  setResolvedApprovals: Dispatch<SetStateAction<Record<string, string>>>;
  refreshOperations: () => void;
  model: string;
  effort: string;
  route: string;
  worktree: string;
  activeWorktreeId: string | null;
  codeRuns: Record<string, PlaybookRun>;
  setCodeRuns: Dispatch<SetStateAction<Record<string, PlaybookRun>>>;
  setCeoQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  setCodeQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  setCeoLog: Dispatch<SetStateAction<string[]>>;
  setCodeLog: Dispatch<SetStateAction<string[]>>;
}

function upsertRoleRoute(list: RoleRoute[], nextRoute: RoleRoute): RoleRoute[] {
  let replaced = false;
  const updated = list.map((r) => {
    if (r.role_id !== nextRoute.role_id) return r;
    replaced = true;
    return nextRoute;
  });
  return replaced ? updated : [...updated, nextRoute];
}

export function useWorkbenchActions({
  bridge,
  state,
  setState,
  tauriWorkspaces,
  tauriThreadsRef,
  activeThreadIdRef,
  setActiveThreadId,
  setTauriThreads,
  setTauriTelemetry,
  pendingItems,
  setResolvedApprovals,
  refreshOperations,
  model,
  effort,
  route,
  worktree,
  activeWorktreeId,
  codeRuns,
  setCodeRuns,
  setCeoQueue,
  setCodeQueue,
  setCeoLog,
  setCodeLog,
}: UseWorkbenchActionsParams) {
  const pushMessage = (target: 'ceo' | 'code', text: string) => {
    const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
    const entry = `${stamp} · ${text}`;
    if (target === 'ceo') setCeoLog((prev) => [...prev, entry]);
    else setCodeLog((prev) => [...prev, entry]);
  };

  const dispatchTauriTurn = async (
    target: 'ceo' | 'code',
    studioId: StudioId,
    roleId: string,
    title: string,
    text: string,
    focusJson: Record<string, unknown>,
  ) => {
    try {
      const currentList = tauriThreadsRef.current ?? [];
      const currentActive = currentList.find(
        (t) => t.id === activeThreadIdRef.current && !t.archived && t.studio_id === studioId,
      );
      const existing =
        currentActive ??
        currentList.find((t) => !t.archived && t.studio_id === studioId) ??
        null;

      let threadId = existing?.id ?? null;
      if (!threadId) {
        const ws = tauriWorkspaces.find((w) => w.studio_id === studioId) ?? tauriWorkspaces[0];
        if (!ws) {
          throw new Error(`未找到 ${studioId} 工作区，请先初始化工作区后再派发任务`);
        }
        const routeEntry = state.roleRoutes.find((r) => r.role_id === roleId);
        const poolId =
          routeEntry?.primary_pool_id ??
          state.endpoints.find((e) => e.enabled)?.pool_id ??
          'pool_api_sticky';
        const track: ExecutionTrack = {
          track: 'native',
          pool_id: poolId,
          model,
          reasoning_effort: effort ? effort.toLowerCase() : null,
        };
        const handle = await createThread({
          workspace_id: ws.id,
          studio_id: studioId,
          role_id: roleId,
          title,
          track,
        });
        threadId = handle.thread_id;
        const now = Date.now();
        const createdSummary: ThreadSummary = {
          id: handle.thread_id,
          workspace_id: ws.id,
          studio_id: studioId,
          parent_thread_id: null,
          role_id: roleId,
          title,
          active_leaf_id: handle.active_leaf_id,
          track: handle.track,
          ext_session_id: null,
          isolation_ref: null,
          status: 'idle',
          archived: false,
          created_at_ms: now,
          updated_at_ms: now,
        };
        setTauriThreads((prev) => [createdSummary, ...(prev ?? [])]);
      }

      activeThreadIdRef.current = threadId;
      setActiveThreadId(threadId);

      const res = await sendTurn(threadId, {
        text,
        image_paths: [],
        focus_json: focusJson,
      });
      setTauriThreads((prev) =>
        prev
          ? prev.map((t) =>
              t.id === res.thread_id
                ? {
                    ...t,
                    status: 'running',
                    active_leaf_id: res.user_node_id,
                    updated_at_ms: Date.now(),
                  }
                : t,
            )
          : prev,
      );
      pushMessage(
        target,
        `已派发至内核线程 ${res.thread_id} (Turn #${res.turn_seq}) · ${model} · ${text}`,
      );
      void getTelemetryOverview(res.thread_id).then(setTauriTelemetry).catch(() => {});
      return true;
    } catch (err) {
      pushMessage(
        target,
        `派发失败: ${err instanceof Error ? err.message : String(err)}`,
      );
      return false;
    }
  };

  const handleCeoSend = (text: string) => {
    setCeoQueue((prev) => prev.slice(1));
    if (bridge.mode === 'tauri') {
      const studioId: StudioId = route.includes('代码') ? 'code' : 'video';
      const roleId = route.includes('代码')
        ? 'rust_architect'
        : route.includes('配音')
          ? 'voice_actor'
          : 'video_director';
      void dispatchTauriTurn('ceo', studioId, roleId, `CEO · ${text.slice(0, 24)}`, text, {
        route,
        model,
        effort,
        source: 'ceo_inbox',
      });
      return;
    }
    pushMessage('ceo', `已派发 · ${model} · ${effort} · ${route} · ${text}`);
  };

  const handleCodeSend = async (text: string) => {
    const previousRun = codeRuns[worktree];
    if (bridge.mode === 'tauri') {
      const worktreeLabel = activeWorktreeId ?? 'wt-os-pool';
      const sent = await dispatchTauriTurn(
        'code',
        'code',
        'rust_architect',
        `Code · ${worktreeLabel}`,
        text,
        { worktree: worktreeLabel, model, effort, source: 'code_studio' },
      );
      if (!sent) return false;
    } else {
      pushMessage('code', `已派发至 ${worktree} · ${model} · ${text}`);
    }
    setCodeQueue((prev) => prev.slice(1));
    setCodeRuns((prev) => {
      if (!previousRun || prev[worktree]?.id !== previousRun.id) return prev;
      const next = { ...prev };
      delete next[worktree];
      return next;
    });
    return true;
  };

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
        pushMessage(
          'ceo',
          `处置审批 ${id} 失败: ${err instanceof Error ? err.message : String(err)}`,
        );
      });
  };

  const handleChangeRoute = (roleId: string, poolId: string) => {
    if (!poolId) return;
    const existingRoute = state.roleRoutes.find((r: RoleRoute) => r.role_id === roleId);
    const studioId: StudioId =
      existingRoute?.studio_id ??
      (roleId === 'video_director' || roleId === 'voice_actor' || roleId.startsWith('video')
        ? 'video'
        : 'code');
    const fallbackPoolIds = existingRoute?.fallback_pool_ids ?? [];

    setState((prev) => ({
      ...prev,
      roleRoutes: upsertRoleRoute(prev.roleRoutes, {
        role_id: roleId,
        studio_id: studioId,
        primary_pool_id: poolId,
        fallback_pool_ids: fallbackPoolIds,
      }),
    }));

    if (bridge.mode === 'tauri') {
      void setRoleRoute({
        role_id: roleId,
        studio_id: studioId,
        primary_pool_id: poolId,
        fallback_pool_ids: fallbackPoolIds,
      })
        .then((saved) => {
          const normalized: RoleRoute = {
            role_id: saved.role_id,
            studio_id: saved.studio_id === 'code' ? 'code' : 'video',
            primary_pool_id: saved.primary_pool_id,
            fallback_pool_ids: saved.fallback_pool_ids,
          };
          setState((prev) => ({
            ...prev,
            roleRoutes: upsertRoleRoute(prev.roleRoutes, normalized),
          }));
        })
        .catch((err) => {
          pushMessage(
            'ceo',
            `更新角色路由 ${roleId} 失败: ${err instanceof Error ? err.message : String(err)}`,
          );
        });
    }
  };

  const handleToggleEndpoint = (id: string) => {
    const target = state.endpoints.find((ep: PoolEndpoint) => ep.id === id);
    if (!target) return;
    const nextEnabled = !target.enabled;

    setState((prev) => ({
      ...prev,
      endpoints: prev.endpoints.map((ep: PoolEndpoint) =>
        ep.id === id ? { ...ep, enabled: nextEnabled } : ep,
      ),
    }));

    if (bridge.mode === 'tauri') {
      void togglePoolEndpoint(id, nextEnabled, () => ({ ...target, enabled: nextEnabled }))
        .then((saved) => {
          setState((prev) => ({
            ...prev,
            endpoints: prev.endpoints.map((ep: PoolEndpoint) =>
              ep.id === saved.id ? saved : ep,
            ),
          }));
        })
        .catch((err) => {
          setState((prev) => ({
            ...prev,
            endpoints: prev.endpoints.map((ep: PoolEndpoint) =>
              ep.id === id ? { ...ep, enabled: target.enabled } : ep,
            ),
          }));
          pushMessage(
            'ceo',
            `切换端点 ${id} 状态失败: ${err instanceof Error ? err.message : String(err)}`,
          );
        });
    }
  };

  const handleSimulateCooldown = (id: string) => {
    setState((prev) => ({
      ...prev,
      endpoints: prev.endpoints.map((ep: PoolEndpoint) => {
        if (ep.id !== id) return ep;
        const active = !!ep.cooldown_until_ms && ep.cooldown_until_ms > Date.now();
        return {
          ...ep,
          cooldown_until_ms: active ? null : Date.now() + 60_000,
          cooldown_reason: active ? null : '429 rate limit',
        };
      }),
    }));
  };

  const handleChangeStrategy = (poolId: string, strategy: RoutingStrategy) => {
    setState((prev) => ({
      ...prev,
      poolStrategies: { ...prev.poolStrategies, [poolId]: strategy },
    }));
  };

  const handleAddEndpoint = (baseUrl: string, modelName: string) => {
    setState((prev) => ({
      ...prev,
      endpoints: [
        ...prev.endpoints,
        {
          id: `ep_custom_${Date.now().toString().slice(-4)}`,
          pool_id: 'pool_api_sticky',
          endpoint_kind: {
            kind: 'llm_api',
            protocol: 'openai_completions',
            base_url: baseUrl,
          },
          credential_ref: 'keychain:meridian/custom',
          models: [modelName],
          weight: 80,
          max_concurrency: 4,
          enabled: true,
          active_permits: 0,
          avg_latency_ms: 400,
        },
      ],
    }));
  };

  const handleAddCliEndpoint = async (request: UpsertPoolEndpointRequest) => {
    try {
      const saved = await upsertPoolEndpoint(request);
      setState((prev) => {
        const exists = prev.endpoints.some((ep: PoolEndpoint) => ep.id === saved.id);
        return {
          ...prev,
          endpoints: exists
            ? prev.endpoints.map((ep: PoolEndpoint) => (ep.id === saved.id ? saved : ep))
            : [...prev.endpoints, saved],
          poolStrategies: prev.poolStrategies[saved.pool_id]
            ? prev.poolStrategies
            : { ...prev.poolStrategies, [saved.pool_id]: 'sticky_priority' },
        };
      });
    } catch (err) {
      pushMessage(
        'ceo',
        `注册 CLI 驱动 ${request.pool_id} 失败: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  };

  return {
    pushMessage,
    handleCeoSend,
    handleCodeSend,
    handleResolveApproval,
    handleChangeRoute,
    handleToggleEndpoint,
    handleSimulateCooldown,
    handleChangeStrategy,
    handleAddEndpoint,
    handleAddCliEndpoint,
  };
}
