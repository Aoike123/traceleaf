import type {
  CliBackend,
  ExecutionTrack,
  PoolEndpoint,
  RoleRoute,
  StudioId,
} from '../../contracts/os.ts';
import {
  inferEffortBounds,
  type ClampEffortResult,
  clampEffort,
  type ResolveRouteResult,
  resolveRoute,
} from './trackRouting.ts';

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
