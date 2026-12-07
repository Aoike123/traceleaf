/**
 * Pure 5-layer dynamic track, model, effort-clamping, and protocol-compatible route resolution.
 * Extracted from `useThreadStreaming.ts` (R4 split) with zero hardcoded `'native'`,
 * `'pool_api_sticky'`, or static 5-model constraints.
 */
import type {
  CliBackend,
  ComboHubRecord,
  EmployeeRecord,
  ExecutionBaseline,
  ExecutionTrack,
  MethodComboBinding,
  ParamPriority,
  PoolEndpoint,
  ResolvedConfigContext,
  RoleCombinationSlot,
  RoleRoute,
  StudioId,
  ThreadRecord,
  UsagePriority,
} from '../../contracts/os.ts';
import type { ThreadSummary } from '../../lib/bridge.ts';

export const EFFORT_LADDER = ['low', 'medium', 'high', 'xhigh', 'max'] as const;
export type EffortLevel = (typeof EFFORT_LADDER)[number];

export function normalizeEffortLevel(raw: string | null | undefined): EffortLevel | null {
  if (!raw) return null;
  const cleaned = raw.trim().toLowerCase();
  if (!cleaned || cleaned === 'none' || cleaned === 'default') return null;
  if (cleaned === 'minimal') return 'low';
  if (cleaned === 'ultra') return 'max';
  if ((EFFORT_LADDER as readonly string[]).includes(cleaned)) {
    return cleaned as EffortLevel;
  }
  return null;
}

export function inferEffortCeiling(params: {
  trackKind?: ExecutionTrack['track'];
  backend?: CliBackend | null;
  model?: string | null;
  maxEffort?: string | null;
}): EffortLevel {
  const explicit = normalizeEffortLevel(params.maxEffort);
  if (explicit) return explicit;
  const model = params.model?.toLowerCase() ?? '';
  if (model.includes('mini') || model.includes('flash') || model.includes('haiku')) {
    return 'high';
  }
  if (params.backend === 'gemini' || params.backend === 'dsh') {
    return 'high';
  }
  return 'max';
}

export interface ClampEffortResult {
  effort: EffortLevel | null;
  clamped: boolean;
  clampedFrom: EffortLevel | null;
  clampedTo: EffortLevel | null;
}

export function clampEffort(
  requested: string | null | undefined,
  ceiling: EffortLevel = 'max',
): ClampEffortResult {
  const normalized = normalizeEffortLevel(requested);
  if (!normalized) {
    return { effort: null, clamped: false, clampedFrom: null, clampedTo: null };
  }
  const reqIdx = EFFORT_LADDER.indexOf(normalized);
  const ceilIdx = EFFORT_LADDER.indexOf(ceiling);
  if (reqIdx > ceilIdx) {
    return {
      effort: ceiling,
      clamped: true,
      clampedFrom: normalized,
      clampedTo: ceiling,
    };
  }
  return {
    effort: normalized,
    clamped: false,
    clampedFrom: null,
    clampedTo: null,
  };
}

export function getEndpointModels(endpoint: PoolEndpoint): string[] {
  const raw =
    endpoint.supported_models && endpoint.supported_models.length > 0
      ? endpoint.supported_models
      : endpoint.models;
  return raw.map((m) => m.trim()).filter(Boolean);
}

export function isDialogueEndpoint(endpoint: PoolEndpoint): boolean {
  return endpoint.endpoint_kind.kind !== 'media_driver';
}

export function isEndpointHealthy(endpoint: PoolEndpoint, nowMs: number = Date.now()): boolean {
  if (!endpoint.enabled) return false;
  if (endpoint.auth_invalid_at_ms != null) return false;
  if (endpoint.cooldown_until_ms != null && endpoint.cooldown_until_ms > nowMs) return false;
  return true;
}

export function endpointMatchesCliBackend(
  endpoint: PoolEndpoint,
  backend: CliBackend | null | undefined,
): boolean {
  if (endpoint.endpoint_kind.kind === 'cli_oauth') {
    return !backend || endpoint.endpoint_kind.backend === backend;
  }
  if (endpoint.endpoint_kind.kind === 'cli_driver') {
    if (!backend) return true;
    return (
      endpoint.endpoint_kind.driver_id === backend ||
      endpoint.endpoint_kind.command === backend ||
      (backend === 'acp' && endpoint.endpoint_kind.protocol === 'acp')
    );
  }
  return false;
}

export function isEndpointProtocolCompatible(
  endpoint: PoolEndpoint,
  desiredKind?: ExecutionTrack['track'],
  desiredBackend?: CliBackend | null,
): boolean {
  if (!isDialogueEndpoint(endpoint)) return false;
  if (!desiredKind || desiredKind === 'adaptive') {
    return !desiredBackend || endpointMatchesCliBackend(endpoint, desiredBackend);
  }
  if (desiredKind === 'native') {
    return endpoint.endpoint_kind.kind === 'llm_api';
  }
  return endpointMatchesCliBackend(endpoint, desiredBackend);
}

export function deriveAvailableModels(
  endpoints: readonly PoolEndpoint[],
  comboHubs: readonly ComboHubRecord[] = [],
): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  const push = (model: string | null | undefined) => {
    const trimmed = model?.trim();
    if (!trimmed || seen.has(trimmed)) return;
    seen.add(trimmed);
    out.push(trimmed);
  };

  for (const ep of endpoints) {
    if (!ep.enabled || !isDialogueEndpoint(ep)) continue;
    for (const model of getEndpointModels(ep)) {
      push(model);
    }
  }

  for (const hub of comboHubs) {
    if (hub.primary_track?.model) push(hub.primary_track.model);
    for (const slot of hub.step_assignments) {
      if (slot.model) push(slot.model);
    }
  }

  return out;
}

export interface ResolveRouteParams {
  endpoints: readonly PoolEndpoint[];
  roleRoutes: readonly RoleRoute[];
  roleId?: string;
  studioId?: StudioId;
  desiredKind?: ExecutionTrack['track'];
  desiredBackend?: CliBackend | null;
  desiredModel?: string | null;
  explicitPoolId?: string | null;
  fallbackPoolIds?: readonly string[];
  nowMs?: number;
}

export interface ResolveRouteResult {
  ok: boolean;
  poolId: string | null;
  poolChain: string[];
  model: string | null;
  endpoint: PoolEndpoint | null;
  compatiblePools: string[];
  error?: string;
}

function endpointSupportsModel(endpoint: PoolEndpoint, model: string): boolean {
  return getEndpointModels(endpoint).includes(model);
}

export function resolveRoute(params: ResolveRouteParams): ResolveRouteResult {
  const nowMs = params.nowMs ?? Date.now();
  const desiredModel = params.desiredModel?.trim() || null;

  const compatibleAll = params.endpoints.filter(
    (ep) =>
      ep.enabled &&
      isEndpointProtocolCompatible(ep, params.desiredKind, params.desiredBackend),
  );
  const healthyCompatible = compatibleAll.filter((ep) => isEndpointHealthy(ep, nowMs));
  const poolCandidates = healthyCompatible.length > 0 ? healthyCompatible : compatibleAll;

  if (poolCandidates.length === 0) {
    const label =
      params.desiredKind === 'external_cli'
        ? `CLI 引擎 (${params.desiredBackend ?? '任意'})`
        : params.desiredKind === 'native'
          ? '直连 API 引擎'
          : '对话引擎';
    return {
      ok: false,
      poolId: null,
      poolChain: [],
      model: desiredModel,
      endpoint: null,
      compatiblePools: [],
      error: `未找到协议兼容且已启用的${label}算力池，请先在「引擎接入」配置并启用对应端点`,
    };
  }

  const compatiblePools = Array.from(new Set(poolCandidates.map((ep) => ep.pool_id)));
  const roleRoute =
    (params.roleId && params.studioId
      ? params.roleRoutes.find((r) => r.role_id === params.roleId && r.studio_id === params.studioId)
      : undefined) ??
    (params.roleId ? params.roleRoutes.find((r) => r.role_id === params.roleId) : undefined);

  const orderedPoolChain: string[] = [];
  const addPool = (poolId: string | null | undefined) => {
    const trimmed = poolId?.trim();
    if (!trimmed || !compatiblePools.includes(trimmed) || orderedPoolChain.includes(trimmed)) {
      return;
    }
    orderedPoolChain.push(trimmed);
  };

  // Layer 1 priority 1: explicit pool_id if protocol-compatible
  addPool(params.explicitPoolId);

  // Layer 1 priority 2: cross-pool match by selected model
  if (desiredModel) {
    for (const ep of poolCandidates) {
      if (endpointSupportsModel(ep, desiredModel)) {
        addPool(ep.pool_id);
      }
    }
  }

  // Layer 1 priority 3: role route primary + fallback chain
  if (roleRoute) {
    addPool(roleRoute.primary_pool_id);
    for (const fb of roleRoute.fallback_pool_ids) {
      addPool(fb);
    }
  }
  for (const fb of params.fallbackPoolIds ?? []) {
    addPool(fb);
  }

  // Layer 1 priority 4: remaining protocol-compatible enabled pools
  for (const poolId of compatiblePools) {
    addPool(poolId);
  }

  const primaryPoolId = orderedPoolChain[0] ?? null;
  const primaryPoolEndpoints = poolCandidates.filter((ep) => ep.pool_id === primaryPoolId);
  const selectedEndpoint =
    (desiredModel
      ? primaryPoolEndpoints.find((ep) => endpointSupportsModel(ep, desiredModel))
      : undefined) ??
    primaryPoolEndpoints[0] ??
    null;

  const endpointModels = selectedEndpoint ? getEndpointModels(selectedEndpoint) : [];
  const resolvedModel =
    desiredModel && (endpointModels.length === 0 || endpointModels.includes(desiredModel))
      ? desiredModel
      : endpointModels[0] ?? desiredModel;

  return {
    ok: true,
    poolId: primaryPoolId,
    poolChain: orderedPoolChain,
    model: resolvedModel,
    endpoint: selectedEndpoint,
    compatiblePools,
  };
}

export interface BuildExecutionTrackParams {
  endpoints: readonly PoolEndpoint[];
  roleRoutes: readonly RoleRoute[];
  roleId?: string;
  studioId?: StudioId;
  mode?: ExecutionTrack['track'];
  backend?: CliBackend | null;
  model?: string | null;
  effort?: string | null;
  explicitPoolId?: string | null;
  fallbackPoolIds?: readonly string[];
  preferredCliBackend?: CliBackend | null;
  maxEffort?: string | null;
  nowMs?: number;
}

export function buildExecutionTrack(params: BuildExecutionTrackParams): {
  track: ExecutionTrack;
  route: ResolveRouteResult;
  clampedEffort: ClampEffortResult;
} {
  const mode = params.mode ?? 'adaptive';
  const route = resolveRoute({
    endpoints: params.endpoints,
    roleRoutes: params.roleRoutes,
    roleId: params.roleId,
    studioId: params.studioId,
    desiredKind: mode,
    desiredBackend: params.backend,
    desiredModel: params.model,
    explicitPoolId: params.explicitPoolId,
    fallbackPoolIds: params.fallbackPoolIds,
    nowMs: params.nowMs,
  });

  const resolvedBackend: CliBackend =
    params.backend ??
    (route.endpoint?.endpoint_kind.kind === 'cli_oauth'
      ? route.endpoint.endpoint_kind.backend
      : route.endpoint?.endpoint_kind.kind === 'cli_driver'
        ? route.endpoint.endpoint_kind.driver_id
        : 'codex');

  const ceiling = inferEffortCeiling({
    trackKind: mode,
    backend: mode === 'external_cli' ? resolvedBackend : params.preferredCliBackend,
    model: route.model ?? params.model,
    maxEffort: params.maxEffort,
  });
  const clampedEffort = clampEffort(params.effort, ceiling);

  if (mode === 'native' && route.poolId) {
    return {
      track: {
        track: 'native',
        pool_id: route.poolId,
        model: route.model ?? params.model ?? '',
        reasoning_effort: clampedEffort.effort,
      },
      route,
      clampedEffort,
    };
  }

  if (mode === 'external_cli' && route.poolId) {
    return {
      track: {
        track: 'external_cli',
        backend: resolvedBackend,
        pool_id: route.poolId,
        model: route.model,
        reasoning_effort: clampedEffort.effort,
      },
      route,
      clampedEffort,
    };
  }

  const preferredCli =
    params.preferredCliBackend ??
    (route.endpoint?.endpoint_kind.kind === 'cli_oauth'
      ? route.endpoint.endpoint_kind.backend
      : route.endpoint?.endpoint_kind.kind === 'cli_driver'
        ? route.endpoint.endpoint_kind.driver_id
        : null);

  return {
    track: {
      track: 'adaptive',
      pool_chain: route.poolChain,
      model: route.model,
      reasoning_effort: clampedEffort.effort,
      ...(preferredCli ? { preferred_cli_backend: preferredCli } : {}),
    },
    route,
    clampedEffort,
  };
}

export type ComposerTrackModeId = 'adaptive' | 'native' | 'codex' | 'dsh' | 'gemini' | 'acp';

export interface ResolveComposerTrackSwitchParams {
  modeId: ComposerTrackModeId;
  endpoints: readonly PoolEndpoint[];
  roleRoutes: readonly RoleRoute[];
  roleId?: string;
  studioId?: StudioId;
  requestedModel?: string | null;
  requestedEffort?: string | null;
  explicitPoolId?: string | null;
  fallbackPoolIds?: readonly string[];
  nowMs?: number;
}

export type ResolveComposerTrackSwitchResult =
  | {
      ok: true;
      track: ExecutionTrack;
      resolvedModel: string | null;
      clampedEffort: ClampEffortResult;
      route: ResolveRouteResult;
    }
  | {
      ok: false;
      error: string;
      clampedEffort: ClampEffortResult;
      route: ResolveRouteResult;
    };

export function composerModeToTrackRequest(modeId: ComposerTrackModeId): {
  mode: ExecutionTrack['track'];
  backend: CliBackend | null;
} {
  if (modeId === 'adaptive') return { mode: 'adaptive', backend: null };
  if (modeId === 'native') return { mode: 'native', backend: null };
  return { mode: 'external_cli', backend: modeId };
}

export function resolveComposerTrackSwitch(
  params: ResolveComposerTrackSwitchParams,
): ResolveComposerTrackSwitchResult {
  const { mode, backend } = composerModeToTrackRequest(params.modeId);
  const requestedModel =
    params.requestedModel && params.requestedModel !== '自动匹配'
      ? params.requestedModel.trim() || null
      : null;

  const built = buildExecutionTrack({
    endpoints: params.endpoints,
    roleRoutes: params.roleRoutes,
    roleId: params.roleId,
    studioId: params.studioId,
    mode,
    backend,
    model: requestedModel,
    effort: params.requestedEffort,
    explicitPoolId: params.explicitPoolId,
    fallbackPoolIds: params.fallbackPoolIds,
    nowMs: params.nowMs,
  });

  if (!built.route.ok || !built.route.poolId) {
    return {
      ok: false,
      error: built.route.error ?? '未找到协议兼容且已启用的算力池',
      clampedEffort: built.clampedEffort,
      route: built.route,
    };
  }

  if (built.track.track === 'native' && !built.track.model.trim()) {
    return {
      ok: false,
      error: '直连 API 模式需要有效模型，请先在「引擎接入」为对应端点配置支持模型',
      clampedEffort: built.clampedEffort,
      route: built.route,
    };
  }

  return {
    ok: true,
    track: built.track,
    resolvedModel: built.route.model,
    clampedEffort: built.clampedEffort,
    route: built.route,
  };
}

function wildcardMatch(pattern: string, candidate: string): boolean {
  const p = pattern.trim().toLowerCase();
  const c = candidate.trim().toLowerCase();
  if (!p) return false;
  if (!p.includes('*')) return c === p || c.includes(p);
  const parts = p.split('*').map((seg) => seg.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  return new RegExp(`^${parts.join('.*')}$`).test(c);
}

export interface ResolveConfigCascadeParams {
  thread?: Pick<ThreadSummary | ThreadRecord, 'role_id' | 'studio_id' | 'combo_hub_id' | 'usage_priority' | 'pinned_pool_id' | 'track'> | null;
  employee?: EmployeeRecord | null;
  methodId?: string | null;
  comboHubs: readonly ComboHubRecord[];
  methodComboBindings?: readonly MethodComboBinding[];
  endpoints: readonly PoolEndpoint[];
  roleRoutes: readonly RoleRoute[];
  globalExecutionBaseline?: ExecutionBaseline;
  requestedModel?: string | null;
  requestedEffort?: string | null;
  paramPriorityOverride?: ParamPriority;
  nowMs?: number;
}

export interface ResolvedCascadeResult {
  context: ResolvedConfigContext;
  activeHub: ComboHubRecord | null;
  effectiveUsagePriority: UsagePriority;
  effectivePinnedPoolId: string | null;
  effectiveParamPriority: ParamPriority;
  executionBaseline: ExecutionBaseline;
  effectiveTrack: ExecutionTrack;
  substitutedFrom: string | null;
}

export function resolveConfigCascade(params: ResolveConfigCascadeParams): ResolvedCascadeResult {
  const nowMs = params.nowMs ?? Date.now();
  const overridesApplied: string[] = [];

  // Layer 3: Independent per-field scope cascade: Thread > Employee > Method > Global
  const methodBinding = params.methodId
    ? [...(params.methodComboBindings ?? [])]
        .filter((b) => b.method_id === params.methodId)
        .sort((a, b) => Number(b.is_recommended) - Number(a.is_recommended) || a.sort_order - b.sort_order)[0]
    : undefined;

  let comboHubSource: ResolvedConfigContext['combo_hub_source'] = 'global';
  let desiredHubId: string | null = null;
  if (params.thread?.combo_hub_id) {
    desiredHubId = params.thread.combo_hub_id;
    comboHubSource = 'thread';
  } else if (params.employee?.combo_hub_id) {
    desiredHubId = params.employee.combo_hub_id;
    comboHubSource = 'employee';
  } else if (methodBinding?.combo_hub_id) {
    desiredHubId = methodBinding.combo_hub_id;
    comboHubSource = 'method';
  }

  let missingComboHub: string | null = null;
  let activeHub = desiredHubId ? params.comboHubs.find((h) => h.id === desiredHubId) ?? null : null;
  if (desiredHubId && !activeHub) {
    missingComboHub = desiredHubId;
    const fallbackHubId =
      (comboHubSource === 'thread' ? params.employee?.combo_hub_id : null) ??
      methodBinding?.combo_hub_id ??
      null;
    activeHub = fallbackHubId ? params.comboHubs.find((h) => h.id === fallbackHubId) ?? null : null;
    comboHubSource = activeHub
      ? fallbackHubId === params.employee?.combo_hub_id
        ? 'employee'
        : 'method'
      : 'global';
  }

  // UsagePriority source resolution
  let usagePrioritySource: ResolvedConfigContext['usage_priority_source'] = 'global';
  let effectiveUsagePriority: UsagePriority = { mode: 'matrix' };
  if (params.thread?.usage_priority) {
    effectiveUsagePriority = params.thread.usage_priority;
    usagePrioritySource = 'thread';
  } else if (params.employee?.model_hub?.usage_priority) {
    effectiveUsagePriority = params.employee.model_hub.usage_priority;
    usagePrioritySource = 'employee';
  }

  // Pinned pool source resolution
  let pinnedAccountSource: ResolvedConfigContext['pinned_account_source'] = 'global';
  let effectivePinnedPoolId: string | null = null;
  if (params.thread?.pinned_pool_id) {
    effectivePinnedPoolId = params.thread.pinned_pool_id;
    pinnedAccountSource = 'thread';
  } else if (effectiveUsagePriority.mode === 'pinned' && effectiveUsagePriority.pool_id) {
    effectivePinnedPoolId = effectiveUsagePriority.pool_id;
    pinnedAccountSource = usagePrioritySource;
  }

  const effectiveParamPriority: ParamPriority =
    params.paramPriorityOverride ??
    activeHub?.param_priority ??
    params.employee?.model_hub?.param_priority ??
    'role';

  const roleId = params.thread?.role_id ?? params.employee?.role_id;
  const studioId: StudioId | undefined =
    params.thread?.studio_id ??
    (params.employee?.view_kind === 'video' ? 'video' : params.employee?.view_kind === 'code' ? 'code' : undefined);

  const slots =
    params.employee?.model_hub?.step_assignments?.length
      ? params.employee.model_hub.step_assignments
      : activeHub?.step_assignments ?? [];
  const roleSlot: RoleCombinationSlot | undefined = roleId
    ? slots.find((s) => s.role_id === roleId)
    : slots[0];

  // Layer 2 & 4: Late binding + exclusive_group auto_substitute
  let substitutedFrom: string | null = null;
  let explicitPoolId =
    effectiveUsagePriority.mode === 'pinned' && effectivePinnedPoolId
      ? effectivePinnedPoolId
      : roleSlot?.primary_pool_id ?? null;

  let slotModel = roleSlot?.model ?? activeHub?.primary_track?.model ?? null;
  if (roleSlot && effectiveUsagePriority.mode === 'matrix') {
    const primaryHealthy = params.endpoints.some(
      (ep) => ep.pool_id === roleSlot.primary_pool_id && isDialogueEndpoint(ep) && isEndpointHealthy(ep, nowMs),
    );
    if (!primaryHealthy && roleSlot.auto_substitute) {
      const groupPeers = slots
        .filter((s) => s.exclusive_group && s.exclusive_group === roleSlot.exclusive_group && s.role_id !== roleSlot.role_id)
        .sort((a, b) => b.priority - a.priority);
      const fallbackPoolIds = [
        ...roleSlot.fallback_pool_ids,
        ...groupPeers.map((p) => p.primary_pool_id),
      ];
      const healthyFallback = fallbackPoolIds.find((poolId) =>
        params.endpoints.some((ep) => ep.pool_id === poolId && isDialogueEndpoint(ep) && isEndpointHealthy(ep, nowMs)),
      );
      if (healthyFallback) {
        substitutedFrom = `${roleSlot.primary_pool_id}${slotModel ? ` (${slotModel})` : ''}`;
        explicitPoolId = healthyFallback;
        const matchedEndpoint = params.endpoints.find(
          (ep) => ep.pool_id === healthyFallback && isDialogueEndpoint(ep) && isEndpointHealthy(ep, nowMs),
        );
        if (matchedEndpoint) {
          const epModels = getEndpointModels(matchedEndpoint);
          const patternMatch = epModels.find((m) =>
            roleSlot.preferred_patterns.some((pat) => wildcardMatch(pat, m)),
          );
          slotModel = patternMatch ?? epModels[0] ?? slotModel;
        }
        overridesApplied.push(`auto_substitute:${substitutedFrom}->${healthyFallback}`);
      }
    }
  }

  // Layer 4: Read-Only Dominance (`lock_model` & `param_priority`)
  let chosenModel = params.requestedModel ?? slotModel ?? null;
  if (roleSlot?.lock_model && roleSlot.model) {
    if (params.requestedModel && params.requestedModel !== roleSlot.model) {
      overridesApplied.push(`lock_model:${roleSlot.model}`);
    }
    chosenModel = roleSlot.model;
  } else if (effectiveParamPriority === 'role' && roleSlot?.model && !params.requestedModel) {
    chosenModel = roleSlot.model;
  }

  const built = buildExecutionTrack({
    endpoints: params.endpoints,
    roleRoutes: params.roleRoutes,
    roleId,
    studioId,
    mode:
      effectiveUsagePriority.mode === 'pinned'
        ? undefined
        : activeHub?.primary_track?.track ?? params.thread?.track.track ?? 'adaptive',
    model: chosenModel,
    effort: params.requestedEffort ?? roleSlot?.reasoning_effort ?? activeHub?.primary_track?.reasoning_effort ?? 'high',
    explicitPoolId,
    fallbackPoolIds: roleSlot?.fallback_pool_ids,
    preferredCliBackend:
      activeHub?.primary_track?.track === 'adaptive'
        ? activeHub.primary_track.preferred_cli_backend
        : undefined,
    nowMs,
  });

  if (built.clampedEffort.clamped && built.clampedEffort.clampedTo) {
    overridesApplied.push(
      `clamp_effort:${built.clampedEffort.clampedFrom}->${built.clampedEffort.clampedTo}`,
    );
  }

  return {
    context: {
      combo_hub_id: activeHub?.id ?? null,
      combo_hub_source: comboHubSource,
      usage_priority_source: usagePrioritySource,
      pinned_account_source: pinnedAccountSource,
      missing_combo_hub: missingComboHub,
      overrides_applied: overridesApplied,
      substituted_from: substitutedFrom,
      clamped_effort: built.clampedEffort.clamped ? built.clampedEffort.clampedTo : null,
    },
    activeHub,
    effectiveUsagePriority,
    effectivePinnedPoolId,
    effectiveParamPriority,
    executionBaseline: params.globalExecutionBaseline ?? 'lean',
    effectiveTrack: built.track,
    substitutedFrom,
  };
}
