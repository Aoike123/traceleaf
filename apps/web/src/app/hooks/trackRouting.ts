import type {
  CliBackend,
  ComboHubRecord,
  ExecutionTrack,
  PoolEndpoint,
  RoleRoute,
  StudioId,
} from '../../contracts/os.ts';

export const EFFORT_LADDER = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh'] as const;
export type EffortLevel = (typeof EFFORT_LADDER)[number];

export const READ_ONLY_ROLES = new Set([
  'auditor',
  'reviewer',
  'code_reviewer',
  'researcher',
  'qa',
  'qa_auditor',
]);

export function normalizeEffortLevel(raw: string | null | undefined): EffortLevel | null {
  if (!raw) return null;
  const cleaned = raw.trim().toLowerCase();
  if (!cleaned || cleaned === 'default') return null;
  if (cleaned === 'max' || cleaned === 'ultra') return 'xhigh';
  if ((EFFORT_LADDER as readonly string[]).includes(cleaned)) {
    return cleaned as EffortLevel;
  }
  return null;
}

export function inferEffortBounds(params: {
  trackKind?: ExecutionTrack['track'];
  backend?: CliBackend | null;
  model?: string | null;
  maxEffort?: string | null;
}): { min: EffortLevel; max: EffortLevel } {
  const lowerModel = params.model?.trim().toLowerCase() ?? '';
  let minIdx = 0;
  let maxIdx = 4; // none..high

  if (
    lowerModel.includes('mini') ||
    lowerModel.includes('haiku') ||
    lowerModel.includes('flash-lite') ||
    lowerModel.includes('nano')
  ) {
    minIdx = 0;
    maxIdx = 3; // none..medium
  } else if (
    lowerModel.includes('gpt-5.4') ||
    lowerModel.includes('o3') ||
    lowerModel.includes('o4')
  ) {
    minIdx = 2;
    maxIdx = 5; // low..xhigh
  } else if (
    lowerModel.includes('gpt-5') ||
    lowerModel.includes('o1') ||
    lowerModel.includes('claude-3-7') ||
    lowerModel.includes('claude-4') ||
    lowerModel.includes('opus') ||
    lowerModel.includes('sonnet') ||
    lowerModel.includes('deepseek-r1') ||
    lowerModel.includes('gemini-2.5')
  ) {
    minIdx = 2;
    maxIdx = 4; // low..high
  }

  if (params.backend === 'gemini' || params.backend === 'dsh') {
    maxIdx = Math.min(maxIdx, 4);
  }

  const explicit = normalizeEffortLevel(params.maxEffort);
  if (explicit) {
    const expIdx = EFFORT_LADDER.indexOf(explicit);
    if (expIdx >= 0) {
      maxIdx = expIdx;
      minIdx = Math.min(minIdx, maxIdx);
    }
  }

  return {
    min: EFFORT_LADDER[minIdx]!,
    max: EFFORT_LADDER[maxIdx]!,
  };
}

export function inferEffortCeiling(params: {
  trackKind?: ExecutionTrack['track'];
  backend?: CliBackend | null;
  model?: string | null;
  maxEffort?: string | null;
}): EffortLevel {
  return inferEffortBounds(params).max;
}

export interface ClampEffortResult {
  effort: EffortLevel | null;
  clamped: boolean;
  clampedFrom: EffortLevel | 'max' | 'ultra' | null;
  clampedTo: EffortLevel | null;
  notice: string | null;
}

export function clampEffort(
  requested: string | null | undefined,
  ceilingOrBounds: EffortLevel | { min?: EffortLevel; max: EffortLevel } = 'high',
  modelForNotice?: string | null,
): ClampEffortResult {
  const trimmed = requested?.trim();
  if (!trimmed) {
    return { effort: null, clamped: false, clampedFrom: null, clampedTo: null, notice: null };
  }
  const normReq = trimmed.toLowerCase();
  if (normReq === 'default') {
    return { effort: null, clamped: false, clampedFrom: null, clampedTo: null, notice: null };
  }

  let origIdx: number;
  if (normReq === 'max' || normReq === 'ultra') {
    origIdx = EFFORT_LADDER.length;
  } else {
    origIdx = EFFORT_LADDER.indexOf(normReq as EffortLevel);
    if (origIdx < 0) {
      return { effort: null, clamped: false, clampedFrom: null, clampedTo: null, notice: null };
    }
  }

  const minLevel = typeof ceilingOrBounds === 'string' ? 'none' : (ceilingOrBounds.min ?? 'none');
  const maxLevel = typeof ceilingOrBounds === 'string' ? ceilingOrBounds : ceilingOrBounds.max;
  const minIdx = Math.max(0, EFFORT_LADDER.indexOf(minLevel));
  const maxIdx = Math.max(minIdx, EFFORT_LADDER.indexOf(maxLevel));

  const clampedIdx = Math.max(minIdx, Math.min(maxIdx, origIdx));
  const resolved = EFFORT_LADDER[clampedIdx]!;
  const clamped = clampedIdx !== origIdx;
  const clampedFrom = clamped ? (normReq as EffortLevel | 'max' | 'ultra') : null;
  const clampedTo = clamped ? resolved : null;
  const notice =
    clamped && modelForNotice
      ? `clamped reasoning_effort \`${trimmed}\` -> \`${resolved}\` for model \`${modelForNotice}\``
      : null;

  return {
    effort: resolved,
    clamped,
    clampedFrom,
    clampedTo,
    notice,
  };
}

export function clampEffortForModel(
  requested: string | null | undefined,
  model: string | null | undefined,
  backend?: CliBackend | null,
): ClampEffortResult {
  if (!requested?.trim()) {
    return { effort: null, clamped: false, clampedFrom: null, clampedTo: null, notice: null };
  }
  if (!model?.trim()) {
    const norm = normalizeEffortLevel(requested);
    return {
      effort: norm,
      clamped: false,
      clampedFrom: null,
      clampedTo: null,
      notice: null,
    };
  }
  const bounds = inferEffortBounds({ model, backend });
  return clampEffort(requested, bounds, model);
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

export function isEndpointNotFailClosed(
  endpoint: PoolEndpoint,
  exhaustedPools?: ReadonlySet<string>,
  blockedAccounts?: ReadonlySet<string>,
): boolean {
  if (!endpoint.enabled) return false;
  if (exhaustedPools?.has(endpoint.pool_id)) return false;
  if (endpoint.auth_invalid_at_ms != null) return false;
  if (blockedAccounts && blockedAccounts.size > 0) {
    if (
      (endpoint.endpoint_kind.kind === 'cli_oauth' ||
        endpoint.endpoint_kind.kind === 'cli_driver') &&
      endpoint.endpoint_kind.account_id &&
      blockedAccounts.has(endpoint.endpoint_kind.account_id)
    ) {
      return false;
    }
  }
  return true;
}

export function isEndpointCooling(endpoint: PoolEndpoint, nowMs: number = Date.now()): boolean {
  return endpoint.cooldown_until_ms != null && endpoint.cooldown_until_ms > nowMs;
}

export function isEndpointHealthy(
  endpoint: PoolEndpoint,
  nowMs: number = Date.now(),
  exhaustedPools?: ReadonlySet<string>,
  blockedAccounts?: ReadonlySet<string>,
): boolean {
  if (!isEndpointNotFailClosed(endpoint, exhaustedPools, blockedAccounts)) return false;
  if (isEndpointCooling(endpoint, nowMs)) return false;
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
  pinned?: boolean;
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

export function endpointSupportsModel(endpoint: PoolEndpoint, model: string): boolean {
  const models = getEndpointModels(endpoint);
  return models.length === 0 || models.includes(model);
}

export function poolSupportsModel(candidates: readonly PoolEndpoint[], poolId: string, model: string): boolean {
  return candidates.some((ep) => ep.pool_id === poolId && endpointSupportsModel(ep, model));
}

export function resolveRoute(params: ResolveRouteParams): ResolveRouteResult {
  const nowMs = params.nowMs ?? Date.now();
  const desiredModel = params.desiredModel?.trim() || null;

  const compatibleAll = params.endpoints.filter(
    (ep) =>
      ep.enabled &&
      isEndpointProtocolCompatible(ep, params.desiredKind, params.desiredBackend),
  );
  const nonFailClosed = compatibleAll.filter((ep) => isEndpointNotFailClosed(ep));
  const poolCandidates = nonFailClosed.length > 0 ? nonFailClosed : compatibleAll;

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

  if (params.pinned && params.explicitPoolId?.trim()) {
    const pinnedPoolId = params.explicitPoolId.trim();
    if (!compatiblePools.includes(pinnedPoolId)) {
      return {
        ok: false,
        poolId: null,
        poolChain: [],
        model: desiredModel,
        endpoint: null,
        compatiblePools,
        error: `锁定的算力池「${pinnedPoolId}」当前不可用或协议不兼容`,
      };
    }
    const pinnedEndpoints = poolCandidates.filter((ep) => ep.pool_id === pinnedPoolId);
    const selectedEndpoint =
      (desiredModel
        ? pinnedEndpoints.find((ep) => endpointSupportsModel(ep, desiredModel))
        : undefined) ??
      pinnedEndpoints[0] ??
      null;
    const endpointModels = selectedEndpoint ? getEndpointModels(selectedEndpoint) : [];
    const resolvedModel =
      desiredModel && (endpointModels.length === 0 || endpointModels.includes(desiredModel))
        ? desiredModel
        : endpointModels[0] ?? desiredModel;
    return {
      ok: true,
      poolId: pinnedPoolId,
      poolChain: [pinnedPoolId],
      model: resolvedModel,
      endpoint: selectedEndpoint,
      compatiblePools,
    };
  }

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

  // Layer 1 priority 1: explicit pool_id if protocol-compatible AND model-compatible (when desiredModel is given)
  if (params.explicitPoolId?.trim()) {
    const explicit = params.explicitPoolId.trim();
    if (!desiredModel || poolSupportsModel(poolCandidates, explicit, desiredModel)) {
      addPool(explicit);
    }
  }

  // Layer 1 priority 2: cross-pool match by selected model
  if (desiredModel) {
    for (const ep of poolCandidates) {
      if (endpointSupportsModel(ep, desiredModel)) {
        addPool(ep.pool_id);
      }
    }
  }

  // Re-add explicitPoolId as fallback if it didn't match desiredModel
  addPool(params.explicitPoolId);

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
  const healthyPrimaryEndpoints = primaryPoolEndpoints.filter((ep) => isEndpointHealthy(ep, nowMs));
  const primarySelectPool =
    healthyPrimaryEndpoints.length > 0 ? healthyPrimaryEndpoints : primaryPoolEndpoints;
  const selectedEndpoint =
    (desiredModel
      ? primarySelectPool.find((ep) => endpointSupportsModel(ep, desiredModel))
      : undefined) ??
    primarySelectPool[0] ??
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
