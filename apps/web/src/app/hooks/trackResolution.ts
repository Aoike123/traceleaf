/**
 * Pure 5-layer dynamic track, model, effort-clamping, and protocol-compatible route resolution.
 * Aligned 1:1 with Rust `crates/os-app/src/config_resolver.rs` and `golden_config_vectors.json`.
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

export const EFFORT_LADDER = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh'] as const;
export type EffortLevel = (typeof EFFORT_LADDER)[number];

const READ_ONLY_ROLES = new Set([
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

function endpointSupportsModel(endpoint: PoolEndpoint, model: string): boolean {
  const models = getEndpointModels(endpoint);
  return models.length === 0 || models.includes(model);
}

function poolSupportsModel(candidates: readonly PoolEndpoint[], poolId: string, model: string): boolean {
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
  pinned?: boolean;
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
    pinned: params.pinned,
    nowMs: params.nowMs,
  });

  const resolvedBackend: CliBackend =
    params.backend ??
    (route.endpoint?.endpoint_kind.kind === 'cli_oauth'
      ? route.endpoint.endpoint_kind.backend
      : route.endpoint?.endpoint_kind.kind === 'cli_driver'
        ? route.endpoint.endpoint_kind.driver_id
        : 'codex');

  const resolvedModel = route.model ?? params.model ?? null;
  const bounds = inferEffortBounds({
    trackKind: mode,
    backend: mode === 'external_cli' ? resolvedBackend : params.preferredCliBackend,
    model: resolvedModel,
    maxEffort: params.maxEffort,
  });
  const clampedEffort = clampEffort(params.effort, bounds, resolvedModel);

  if (mode === 'native' && route.poolId) {
    return {
      track: {
        track: 'native',
        pool_id: route.poolId,
        model: resolvedModel ?? '',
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

  if (params.pinned && route.poolId && route.endpoint) {
    if (route.endpoint.endpoint_kind.kind === 'llm_api') {
      return {
        track: {
          track: 'native',
          pool_id: route.poolId,
          model: resolvedModel ?? '',
          reasoning_effort: clampedEffort.effort,
        },
        route,
        clampedEffort,
      };
    }
    if (
      route.endpoint.endpoint_kind.kind === 'cli_oauth' ||
      route.endpoint.endpoint_kind.kind === 'cli_driver'
    ) {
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
  }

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

function nonEmptyTrimmed(raw: string | null | undefined): string | null {
  const t = raw?.trim();
  return t ? t : null;
}

function extractTrackMeta(track: ExecutionTrack | null | undefined): {
  model: string | null;
  effort: string | null;
  pools: string[];
  preferredCli: CliBackend | null;
} {
  if (!track) return { model: null, effort: null, pools: [], preferredCli: null };
  if (track.track === 'native') {
    return {
      model: nonEmptyTrimmed(track.model),
      effort: nonEmptyTrimmed(track.reasoning_effort),
      pools: nonEmptyTrimmed(track.pool_id) ? [track.pool_id.trim()] : [],
      preferredCli: null,
    };
  }
  if (track.track === 'external_cli') {
    return {
      model: nonEmptyTrimmed(track.model),
      effort: nonEmptyTrimmed(track.reasoning_effort),
      pools: nonEmptyTrimmed(track.pool_id) ? [track.pool_id.trim()] : [],
      preferredCli: track.backend,
    };
  }
  return {
    model: nonEmptyTrimmed(track.model),
    effort: nonEmptyTrimmed(track.reasoning_effort),
    pools: track.pool_chain.map((p) => p.trim()).filter(Boolean),
    preferredCli: track.preferred_cli_backend ?? null,
  };
}

function isEndpointNonFailClosedFromInputs(
  ep: PoolEndpoint,
  exhaustedPools: ReadonlySet<string>,
  blockedAccounts: ReadonlySet<string>,
  modelHint: string | null,
): boolean {
  if (!isEndpointNotFailClosed(ep, exhaustedPools, blockedAccounts)) return false;
  if (!isDialogueEndpoint(ep)) return false;
  if (modelHint) {
    const models = getEndpointModels(ep);
    if (models.length > 0 && !models.includes(modelHint)) return false;
  }
  return true;
}

function firstNonFailClosedEndpointInPool(
  poolId: string,
  endpoints: readonly PoolEndpoint[],
  exhaustedPools: ReadonlySet<string>,
  blockedAccounts: ReadonlySet<string>,
  modelHint: string | null,
): PoolEndpoint | null {
  if (exhaustedPools.has(poolId)) return null;
  return (
    endpoints.find(
      (ep) =>
        ep.pool_id === poolId &&
        isEndpointNonFailClosedFromInputs(ep, exhaustedPools, blockedAccounts, modelHint),
    ) ?? null
  );
}

function isEndpointUsableFromInputs(
  ep: PoolEndpoint,
  nowMs: number,
  exhaustedPools: ReadonlySet<string>,
  blockedAccounts: ReadonlySet<string>,
  modelHint: string | null,
): boolean {
  if (!isEndpointHealthy(ep, nowMs, exhaustedPools, blockedAccounts)) return false;
  if (!isDialogueEndpoint(ep)) return false;
  if (modelHint) {
    const models = getEndpointModels(ep);
    if (models.length > 0 && !models.includes(modelHint)) return false;
  }
  return true;
}

function firstUsableEndpointInPool(
  poolId: string,
  endpoints: readonly PoolEndpoint[],
  nowMs: number,
  exhaustedPools: ReadonlySet<string>,
  blockedAccounts: ReadonlySet<string>,
  modelHint: string | null,
): PoolEndpoint | null {
  if (exhaustedPools.has(poolId)) return null;
  return (
    endpoints.find(
      (ep) =>
        ep.pool_id === poolId &&
        isEndpointUsableFromInputs(ep, nowMs, exhaustedPools, blockedAccounts, modelHint),
    ) ?? null
  );
}

function resolveRouteFromInputs(params: {
  preferredPools: readonly string[];
  fallbackPools: readonly string[];
  targetModel: string | null;
  endpoints: readonly PoolEndpoint[];
  nowMs: number;
  exhaustedPools: ReadonlySet<string>;
  blockedAccounts: ReadonlySet<string>;
  allowSubstitute: boolean;
  lockedPinned: boolean;
}): { poolChain: string[]; substitutedFrom: string | null } {
  const ordered: string[] = [];
  const seen = new Set<string>();
  let substitutedFrom: string | null = null;
  const firstPreferred = params.preferredPools.map((p) => p.trim()).find(Boolean) ?? null;

  const candidateIter = params.lockedPinned
    ? params.preferredPools
    : [...params.preferredPools, ...params.fallbackPools];

  for (const pool of candidateIter) {
    const trimmed = pool.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    const healthyEp = firstUsableEndpointInPool(
      trimmed,
      params.endpoints,
      params.nowMs,
      params.exhaustedPools,
      params.blockedAccounts,
      params.targetModel,
    );
    const nonFailClosedEp =
      healthyEp ??
      firstNonFailClosedEndpointInPool(
        trimmed,
        params.endpoints,
        params.exhaustedPools,
        params.blockedAccounts,
        params.targetModel,
      );
    if (nonFailClosedEp) {
      seen.add(trimmed);
      if (
        healthyEp &&
        firstPreferred &&
        !params.lockedPinned &&
        !substitutedFrom &&
        !params.preferredPools.some((p) => p.trim() === trimmed) &&
        params.allowSubstitute &&
        ordered.every(
          (prevPool) =>
            !firstUsableEndpointInPool(
              prevPool,
              params.endpoints,
              params.nowMs,
              params.exhaustedPools,
              params.blockedAccounts,
              params.targetModel,
            ),
        )
      ) {
        substitutedFrom = `↪ 替补 ${firstPreferred} -> ${trimmed}`;
      }
      ordered.push(trimmed);
    }
  }

  if (params.lockedPinned) {
    if (ordered.length === 0) {
      for (const pool of params.preferredPools) {
        const trimmed = pool.trim();
        if (!trimmed || seen.has(trimmed)) continue;
        if (
          firstUsableEndpointInPool(
            trimmed,
            params.endpoints,
            params.nowMs,
            params.exhaustedPools,
            params.blockedAccounts,
            null,
          )
        ) {
          seen.add(trimmed);
          ordered.push(trimmed);
        }
      }
    }
    return { poolChain: ordered, substitutedFrom: null };
  }

  if (ordered.length === 0 && params.allowSubstitute) {
    for (const pool of params.fallbackPools) {
      const trimmed = pool.trim();
      if (!trimmed || seen.has(trimmed)) continue;
      if (
        firstUsableEndpointInPool(
          trimmed,
          params.endpoints,
          params.nowMs,
          params.exhaustedPools,
          params.blockedAccounts,
          null,
        )
      ) {
        seen.add(trimmed);
        if (firstPreferred && !substitutedFrom) {
          substitutedFrom = `↪ 替补 ${firstPreferred} -> ${trimmed}`;
        }
        ordered.push(trimmed);
      }
    }
  }

  if (ordered.length === 0 && params.targetModel) {
    for (const ep of params.endpoints) {
      if (!ep.enabled || !isDialogueEndpoint(ep) || seen.has(ep.pool_id)) continue;
      const models = getEndpointModels(ep);
      if (
        models.length > 0 &&
        models.includes(params.targetModel) &&
        firstUsableEndpointInPool(
          ep.pool_id,
          params.endpoints,
          params.nowMs,
          params.exhaustedPools,
          params.blockedAccounts,
          params.targetModel,
        )
      ) {
        seen.add(ep.pool_id);
        if (firstPreferred && params.allowSubstitute && !substitutedFrom) {
          substitutedFrom = `↪ 替补 ${firstPreferred} -> ${ep.pool_id}`;
        }
        ordered.push(ep.pool_id);
      }
    }
  }

  if (ordered.length === 0 && params.allowSubstitute) {
    for (const ep of params.endpoints) {
      if (
        ep.enabled &&
        isDialogueEndpoint(ep) &&
        !seen.has(ep.pool_id) &&
        firstUsableEndpointInPool(
          ep.pool_id,
          params.endpoints,
          params.nowMs,
          params.exhaustedPools,
          params.blockedAccounts,
          null,
        )
      ) {
        seen.add(ep.pool_id);
        if (firstPreferred && !substitutedFrom) {
          substitutedFrom = `↪ 替补 ${firstPreferred} -> ${ep.pool_id}`;
        }
        ordered.push(ep.pool_id);
      }
    }
  }

  return { poolChain: ordered, substitutedFrom };
}

export interface ResolveConfigCascadeParams<
  THub extends Pick<
    ComboHubRecord,
    'id' | 'primary_track' | 'step_assignments' | 'param_priority'
  > = ComboHubRecord,
> {
  thread?: Pick<
    ThreadSummary | ThreadRecord,
    'role_id' | 'studio_id' | 'combo_hub_id' | 'usage_priority' | 'usage_priority_explicit' | 'pinned_pool_id' | 'missing_combo_hub' | 'track'
  > | null;
  employee?: (Partial<EmployeeRecord> & Pick<EmployeeRecord, 'id'>) | null;
  methodId?: string | null;
  projectMethodId?: string | null;
  comboHubs: readonly THub[];
  methodComboBindings?: readonly MethodComboBinding[];
  endpoints: readonly PoolEndpoint[];
  roleRoutes: readonly RoleRoute[];
  globalAutoSubstitute?: boolean;
  exhaustedPools?: ReadonlySet<string> | readonly string[];
  blockedAccounts?: ReadonlySet<string> | readonly string[];
  globalExecutionBaseline?: ExecutionBaseline;
  requestedModel?: string | null;
  requestedEffort?: string | null;
  paramPriorityOverride?: ParamPriority;
  allowSyntheticWithoutEndpoints?: boolean;
  nowMs?: number;
}

export interface ResolvedCascadeResult<
  THub extends Pick<
    ComboHubRecord,
    'id' | 'primary_track' | 'step_assignments' | 'param_priority'
  > = ComboHubRecord,
> {
  context: ResolvedConfigContext;
  activeHub: THub | null;
  effectiveUsagePriority: UsagePriority;
  effectivePinnedPoolId: string | null;
  effectiveParamPriority: ParamPriority;
  executionBaseline: ExecutionBaseline;
  effectiveTrack: ExecutionTrack;
  substitutedFrom: string | null;
}

export interface RankedMethodComboBinding<
  THub extends Pick<ComboHubRecord, 'id' | 'primary_track' | 'step_assignments' | 'param_priority'> = ComboHubRecord,
> {
  binding: MethodComboBinding;
  hub: THub | null;
  rank: number;
  missing: boolean;
}

export function rankMethodComboBindings<
  THub extends Pick<ComboHubRecord, 'id' | 'primary_track' | 'step_assignments' | 'param_priority'> = ComboHubRecord,
>(
  bindings: readonly MethodComboBinding[],
  methodId: string,
  comboHubs: readonly THub[] = [],
): RankedMethodComboBinding<THub>[] {
  const hubById = new Map(comboHubs.map((h) => [h.id, h]));
  return [...bindings]
    .filter((b) => b.method_id === methodId)
    .sort(
      (a, b) =>
        Number(b.is_recommended) - Number(a.is_recommended) ||
        a.sort_order - b.sort_order ||
        a.combo_hub_id.localeCompare(b.combo_hub_id),
    )
    .map((binding, idx) => {
      const hub = hubById.get(binding.combo_hub_id) ?? null;
      return {
        binding,
        hub,
        rank: idx + 1,
        missing: comboHubs.length > 0 && hub === null,
      };
    });
}

export function resolveMethodComboBindingFallback<
  THub extends Pick<ComboHubRecord, 'id' | 'primary_track' | 'step_assignments' | 'param_priority'> = ComboHubRecord,
>(
  bindings: readonly MethodComboBinding[],
  methodId: string,
  comboHubs: readonly THub[],
): {
  ranked: RankedMethodComboBinding<THub>[];
  selected: RankedMethodComboBinding<THub> | null;
  skippedMissingHubIds: string[];
  fallbackReason: string | null;
} {
  const ranked = rankMethodComboBindings(bindings, methodId, comboHubs);
  const skippedMissingHubIds: string[] = [];
  let selected: RankedMethodComboBinding<THub> | null = null;
  for (const item of ranked) {
    if (item.hub) {
      selected = item;
      break;
    }
    skippedMissingHubIds.push(item.binding.combo_hub_id);
  }
  const fallbackReason =
    selected && skippedMissingHubIds.length > 0
      ? `原推荐组合（${skippedMissingHubIds.join('、')}）已不存在，已按顺位回退至 #${selected.rank}`
      : null;
  return { ranked, selected, skippedMissingHubIds, fallbackReason };
}

export function resolveConfigCascade<
  THub extends Pick<
    ComboHubRecord,
    'id' | 'primary_track' | 'step_assignments' | 'param_priority'
  > = ComboHubRecord,
>(params: ResolveConfigCascadeParams<THub>): ResolvedCascadeResult<THub> {
  const nowMs = params.nowMs ?? Date.now();
  const overridesApplied: string[] = [];
  const exhaustedSet = new Set(params.exhaustedPools ?? []);
  const blockedSet = new Set(params.blockedAccounts ?? []);
  const globalAutoSubstitute = params.globalAutoSubstitute ?? false;

  // Layer 1-4 independent per-field scope cascade: Thread > Employee > Method > Global
  const effectiveMethodId =
    nonEmptyTrimmed(params.employee?.method_id) ??
    nonEmptyTrimmed(params.projectMethodId) ??
    nonEmptyTrimmed(params.methodId);
  const rankedMethodBindings = effectiveMethodId
    ? rankMethodComboBindings(params.methodComboBindings ?? [], effectiveMethodId, params.comboHubs)
    : [];

  const hubCandidates: Array<[ResolvedConfigContext['combo_hub_source'], string]> = [];
  const threadHubId = nonEmptyTrimmed(params.thread?.combo_hub_id);
  const employeeHubId = nonEmptyTrimmed(params.employee?.combo_hub_id);
  if (threadHubId) hubCandidates.push(['thread', threadHubId]);
  if (employeeHubId) hubCandidates.push(['employee', employeeHubId]);
  for (const entry of rankedMethodBindings) {
    const cid = nonEmptyTrimmed(entry.binding.combo_hub_id);
    if (cid) hubCandidates.push(['method', cid]);
  }

  let activeHub: THub | null = null;
  let comboHubSource: ResolvedConfigContext['combo_hub_source'] = 'global';
  let missingComboHub: string | null = null;
  for (const [source, cid] of hubCandidates) {
    const found = params.comboHubs.find((h) => h.id === cid);
    if (found) {
      activeHub = found;
      comboHubSource = source;
      break;
    } else if (!missingComboHub) {
      missingComboHub = cid;
    }
  }
  if (!missingComboHub) {
    missingComboHub =
      nonEmptyTrimmed(params.thread?.missing_combo_hub) ??
      nonEmptyTrimmed(params.employee?.missing_combo_hub);
  }

  // Layer 5 independent `usage_priority` & `pinned_pool_id`: Thread > Employee > Global
  const empModelHub = params.employee?.model_hub;
  const threadPinnedCol = nonEmptyTrimmed(params.thread?.pinned_pool_id);
  let usagePrioritySource: ResolvedConfigContext['usage_priority_source'] = 'global';
  let effectiveUsagePriority: UsagePriority = { mode: 'matrix' };

  if (params.thread) {
    const tUsage = params.thread.usage_priority;
    if (tUsage?.mode === 'pinned' && tUsage.pool_id.trim()) {
      effectiveUsagePriority = { mode: 'pinned', pool_id: tUsage.pool_id.trim() };
      usagePrioritySource = 'thread';
    } else if (threadPinnedCol) {
      effectiveUsagePriority = { mode: 'pinned', pool_id: threadPinnedCol };
      usagePrioritySource = 'thread';
    } else if (tUsage?.mode === 'matrix' && params.thread.usage_priority_explicit === true) {
      effectiveUsagePriority = { mode: 'matrix' };
      usagePrioritySource = 'thread';
    } else if (
      empModelHub?.usage_priority?.mode === 'pinned' &&
      empModelHub.usage_priority.pool_id.trim()
    ) {
      effectiveUsagePriority = {
        mode: 'pinned',
        pool_id: empModelHub.usage_priority.pool_id.trim(),
      };
      usagePrioritySource = 'employee';
    }
  } else if (
    empModelHub?.usage_priority?.mode === 'pinned' &&
    empModelHub.usage_priority.pool_id.trim()
  ) {
    effectiveUsagePriority = {
      mode: 'pinned',
      pool_id: empModelHub.usage_priority.pool_id.trim(),
    };
    usagePrioritySource = 'employee';
  }

  let pinnedAccountSource: ResolvedConfigContext['pinned_account_source'] = 'global';
  let effectivePinnedPoolId: string | null = null;
  if (threadPinnedCol) {
    effectivePinnedPoolId = threadPinnedCol;
    pinnedAccountSource = 'thread';
  } else if (effectiveUsagePriority.mode === 'pinned') {
    effectivePinnedPoolId = effectiveUsagePriority.pool_id;
    pinnedAccountSource = usagePrioritySource;
  }

  const roleId = params.thread?.role_id ?? params.employee?.role_id;
  const studioId: StudioId | undefined = params.thread?.studio_id ?? params.employee?.view_kind;

  // Match slot: activeHub slots take precedence over employee slots (aligned with config_resolver.rs)
  const empSlots = empModelHub?.step_assignments ?? [];
  const allSlots: readonly RoleCombinationSlot[] =
    activeHub && activeHub.step_assignments.length > 0 ? activeHub.step_assignments : empSlots;
  const roleSlot = roleId ? allSlots.find((s) => s.role_id === roleId) : undefined;

  const hubTrack = activeHub?.primary_track ?? empModelHub?.primary_track ?? null;
  const effectiveParamPriority: ParamPriority =
    params.paramPriorityOverride ??
    activeHub?.param_priority ??
    empModelHub?.param_priority ??
    'role';

  const isReadOnly =
    (roleId ? READ_ONLY_ROLES.has(roleId) : false) || Boolean(roleSlot?.lock_model);

  const panelMeta = extractTrackMeta(hubTrack);
  const slotModel = nonEmptyTrimmed(roleSlot?.model);
  const slotEffort = nonEmptyTrimmed(roleSlot?.reasoning_effort);
  const callModel = nonEmptyTrimmed(params.requestedModel);
  const callEffort = nonEmptyTrimmed(params.requestedEffort);

  let selectedModel: string | null;
  let rawEffort: string | null;
  if (isReadOnly) {
    overridesApplied.push('read_only_dominance');
    selectedModel = slotModel ?? panelMeta.model ?? callModel;
    rawEffort = slotEffort ?? panelMeta.effort ?? callEffort;
  } else if (effectiveParamPriority === 'panel') {
    if (panelMeta.model || panelMeta.effort) {
      overridesApplied.push('param_priority:panel');
    }
    selectedModel = panelMeta.model ?? slotModel ?? callModel;
    rawEffort = panelMeta.effort ?? slotEffort ?? callEffort;
  } else if (effectiveParamPriority === 'role') {
    if (slotModel || slotEffort) {
      overridesApplied.push('param_priority:role');
    }
    selectedModel = slotModel ?? callModel ?? panelMeta.model;
    rawEffort = slotEffort ?? callEffort ?? panelMeta.effort;
  } else {
    if (callModel || callEffort) {
      overridesApplied.push('param_priority:call');
    }
    selectedModel = callModel ?? slotModel ?? panelMeta.model;
    rawEffort = callEffort ?? slotEffort ?? panelMeta.effort;
  }

  const lockedPinned = effectivePinnedPoolId !== null;
  const preferredPools: string[] = [];
  const fallbackPools: string[] = [];

  if (effectivePinnedPoolId) {
    // A-P0-01: Pinned(A) strictly locks routing to pool A and forbids B / fallbacks.
    preferredPools.push(effectivePinnedPoolId);
  } else {
    if (roleSlot) {
      if (roleSlot.primary_pool_id?.trim()) {
        preferredPools.push(roleSlot.primary_pool_id.trim());
      }
      fallbackPools.push(...(roleSlot.fallback_pool_ids ?? []));
      if (roleSlot.exclusive_group) {
        const siblings = allSlots
          .filter(
            (other) =>
              other.role_id !== roleSlot.role_id &&
              other.exclusive_group === roleSlot.exclusive_group,
          )
          .sort((a, b) => (b.priority ?? 0) - (a.priority ?? 0));
        for (const sib of siblings) {
          if (sib.primary_pool_id?.trim()) {
            fallbackPools.push(sib.primary_pool_id.trim());
          }
          fallbackPools.push(...(sib.fallback_pool_ids ?? []));
        }
      }
    }
    preferredPools.push(...panelMeta.pools);
    const roleRoute =
      (roleId && studioId
        ? params.roleRoutes.find((r) => r.role_id === roleId && r.studio_id === studioId)
        : undefined) ??
      (roleId ? params.roleRoutes.find((r) => r.role_id === roleId) : undefined);
    if (roleRoute) {
      if (roleRoute.primary_pool_id.trim()) {
        preferredPools.push(roleRoute.primary_pool_id.trim());
      }
      fallbackPools.push(...roleRoute.fallback_pool_ids);
    }
  }

  const allowSub = lockedPinned
    ? false
    : roleSlot
      ? roleSlot.auto_substitute || globalAutoSubstitute
      : globalAutoSubstitute;

  const { poolChain, substitutedFrom } = resolveRouteFromInputs({
    preferredPools,
    fallbackPools,
    targetModel: selectedModel,
    endpoints: params.endpoints,
    nowMs,
    exhaustedPools: exhaustedSet,
    blockedAccounts: blockedSet,
    allowSubstitute: allowSub,
    lockedPinned,
  });

  if (poolChain.length === 0) {
    if (effectivePinnedPoolId) {
      const existingMeta = extractTrackMeta(params.thread?.track);
      const model = selectedModel ?? existingMeta.model;
      const eff = rawEffort ?? existingMeta.effort;
      const clamped = clampEffortForModel(eff, model);
      const track: ExecutionTrack =
        params.thread?.track.track === 'external_cli'
          ? {
              track: 'external_cli',
              backend: params.thread.track.backend,
              pool_id: effectivePinnedPoolId,
              model,
              reasoning_effort: clamped.effort,
            }
          : params.thread?.track.track === 'adaptive' && params.thread.track.preferred_cli_backend
            ? {
                track: 'external_cli',
                backend: params.thread.track.preferred_cli_backend,
                pool_id: effectivePinnedPoolId,
                model,
                reasoning_effort: clamped.effort,
              }
            : {
                track: 'native',
                pool_id: effectivePinnedPoolId,
                model: model ?? '',
                reasoning_effort: clamped.effort,
              };
      if (clamped.clamped && clamped.clampedTo) {
        overridesApplied.push(`clamp_effort:${clamped.clampedFrom}->${clamped.clampedTo}`);
      }
      return {
        context: {
          combo_hub_id: activeHub?.id ?? null,
          combo_hub_source: comboHubSource,
          usage_priority_source: usagePrioritySource,
          pinned_account_source: pinnedAccountSource,
          missing_combo_hub: missingComboHub,
          overrides_applied: overridesApplied,
          substituted_from: null,
          clamped_effort: clamped.notice ?? (clamped.clamped ? clamped.clampedTo : null),
        },
        activeHub,
        effectiveUsagePriority,
        effectivePinnedPoolId,
        effectiveParamPriority,
        executionBaseline: params.globalExecutionBaseline ?? 'lean',
        effectiveTrack: track,
        substitutedFrom: null,
      };
    }

    const template = hubTrack ?? params.thread?.track ?? null;
    if (template && params.allowSyntheticWithoutEndpoints !== false) {
      const tmplMeta = extractTrackMeta(template);
      const finalModel = selectedModel ?? tmplMeta.model;
      const finalEff = rawEffort ?? tmplMeta.effort;
      const clamped = clampEffortForModel(finalEff, finalModel);
      if (clamped.clamped && clamped.clampedTo) {
        overridesApplied.push(`clamp_effort:${clamped.clampedFrom}->${clamped.clampedTo}`);
      }
      const effectiveTrack: ExecutionTrack =
        template.track === 'native'
          ? {
              track: 'native',
              pool_id: template.pool_id,
              model: finalModel ?? template.model,
              reasoning_effort: clamped.effort,
            }
          : template.track === 'external_cli'
            ? {
                track: 'external_cli',
                backend: template.backend,
                pool_id: template.pool_id,
                model: finalModel,
                reasoning_effort: clamped.effort,
              }
            : {
                track: 'adaptive',
                pool_chain: template.pool_chain,
                model: finalModel,
                reasoning_effort: clamped.effort,
                ...(template.preferred_cli_backend
                  ? { preferred_cli_backend: template.preferred_cli_backend }
                  : {}),
              };
      return {
        context: {
          combo_hub_id: activeHub?.id ?? null,
          combo_hub_source: comboHubSource,
          usage_priority_source: usagePrioritySource,
          pinned_account_source: pinnedAccountSource,
          missing_combo_hub: missingComboHub,
          overrides_applied: overridesApplied,
          substituted_from: null,
          clamped_effort: clamped.notice ?? (clamped.clamped ? clamped.clampedTo : null),
        },
        activeHub,
        effectiveUsagePriority,
        effectivePinnedPoolId,
        effectiveParamPriority,
        executionBaseline: params.globalExecutionBaseline ?? 'lean',
        effectiveTrack,
        substitutedFrom: null,
      };
    }

    const builtFallback = buildExecutionTrack({
      endpoints: params.endpoints,
      roleRoutes: params.roleRoutes,
      roleId,
      studioId,
      mode: 'adaptive',
      model: selectedModel,
      effort: rawEffort,
      nowMs,
    });
    return {
      context: {
        combo_hub_id: activeHub?.id ?? null,
        combo_hub_source: comboHubSource,
        usage_priority_source: usagePrioritySource,
        pinned_account_source: pinnedAccountSource,
        missing_combo_hub: missingComboHub,
        overrides_applied: overridesApplied,
        substituted_from: null,
        clamped_effort:
          builtFallback.clampedEffort.notice ??
          (builtFallback.clampedEffort.clamped ? builtFallback.clampedEffort.clampedTo : null),
      },
      activeHub,
      effectiveUsagePriority,
      effectivePinnedPoolId,
      effectiveParamPriority,
      executionBaseline: params.globalExecutionBaseline ?? 'lean',
      effectiveTrack: builtFallback.track,
      substitutedFrom: null,
    };
  }

  let firstEp: PoolEndpoint | null = null;
  for (const pid of poolChain) {
    firstEp = firstUsableEndpointInPool(
      pid,
      params.endpoints,
      nowMs,
      exhaustedSet,
      blockedSet,
      selectedModel,
    );
    if (firstEp) break;
  }
  if (!firstEp) {
    for (const pid of poolChain) {
      firstEp = firstUsableEndpointInPool(
        pid,
        params.endpoints,
        nowMs,
        exhaustedSet,
        blockedSet,
        null,
      );
      if (firstEp) break;
    }
  }
  if (!firstEp) {
    for (const pid of poolChain) {
      firstEp =
        firstNonFailClosedEndpointInPool(
          pid,
          params.endpoints,
          exhaustedSet,
          blockedSet,
          selectedModel,
        ) ??
        firstNonFailClosedEndpointInPool(
          pid,
          params.endpoints,
          exhaustedSet,
          blockedSet,
          null,
        );
      if (firstEp) break;
    }
  }

  let effectiveSubstitutedFrom = substitutedFrom;
  if (
    !effectiveSubstitutedFrom &&
    allowSub &&
    !lockedPinned &&
    firstEp &&
    poolChain.includes(firstEp.pool_id)
  ) {
    const primaryDeclared = preferredPools.map((p) => p.trim()).find(Boolean) ?? null;
    if (primaryDeclared && primaryDeclared !== firstEp.pool_id && poolChain[0] === primaryDeclared) {
      effectiveSubstitutedFrom = `↪ 替补 ${primaryDeclared} -> ${firstEp.pool_id}`;
    }
  }
  if (effectiveSubstitutedFrom) {
    const arrowIdx = effectiveSubstitutedFrom.lastIndexOf('->');
    const targetPool = arrowIdx >= 0 ? effectiveSubstitutedFrom.slice(arrowIdx + 2).trim() : '';
    if (!targetPool || !poolChain.includes(targetPool)) {
      effectiveSubstitutedFrom = null;
    }
  }

  const epModels = firstEp ? getEndpointModels(firstEp) : [];
  let effectiveModel: string | null = null;
  if (selectedModel) {
    if (epModels.length === 0 || epModels.includes(selectedModel)) {
      effectiveModel = selectedModel;
    } else if (effectiveSubstitutedFrom) {
      const patMatch = roleSlot
        ? epModels.find((cand) =>
            (roleSlot.preferred_patterns ?? []).some((pat) => wildcardMatch(pat, cand)),
          )
        : undefined;
      effectiveModel = patMatch ?? epModels[0] ?? selectedModel;
    } else {
      effectiveModel = selectedModel;
    }
  } else {
    effectiveModel = epModels[0] ?? null;
  }

  const clamped = clampEffortForModel(rawEffort, effectiveModel, panelMeta.preferredCli);
  if (clamped.clamped && clamped.clampedTo) {
    overridesApplied.push(`clamp_effort:${clamped.clampedFrom}->${clamped.clampedTo}`);
  }

  let effectiveTrack: ExecutionTrack;
  if (poolChain.length > 1) {
    effectiveTrack = {
      track: 'adaptive',
      pool_chain: poolChain,
      model: effectiveModel,
      reasoning_effort: clamped.effort,
      ...(panelMeta.preferredCli ? { preferred_cli_backend: panelMeta.preferredCli } : {}),
    };
  } else {
    const poolId = poolChain[0]!;
    if (firstEp?.endpoint_kind.kind === 'cli_oauth') {
      effectiveTrack = {
        track: 'external_cli',
        backend: firstEp.endpoint_kind.backend,
        pool_id: poolId,
        model: effectiveModel,
        reasoning_effort: clamped.effort,
      };
    } else if (firstEp?.endpoint_kind.kind === 'cli_driver') {
      effectiveTrack = {
        track: 'external_cli',
        backend: firstEp.endpoint_kind.driver_id,
        pool_id: poolId,
        model: effectiveModel,
        reasoning_effort: clamped.effort,
      };
    } else {
      effectiveTrack = {
        track: 'native',
        pool_id: poolId,
        model: effectiveModel ?? '',
        reasoning_effort: clamped.effort,
      };
    }
  }

  return {
    context: {
      combo_hub_id: activeHub?.id ?? null,
      combo_hub_source: comboHubSource,
      usage_priority_source: usagePrioritySource,
      pinned_account_source: pinnedAccountSource,
      missing_combo_hub: missingComboHub,
      overrides_applied: overridesApplied,
      substituted_from: effectiveSubstitutedFrom,
      clamped_effort: clamped.notice ?? (clamped.clamped ? clamped.clampedTo : null),
    },
    activeHub,
    effectiveUsagePriority,
    effectivePinnedPoolId,
    effectiveParamPriority,
    executionBaseline: params.globalExecutionBaseline ?? 'lean',
    effectiveTrack,
    substitutedFrom: effectiveSubstitutedFrom,
  };
}
