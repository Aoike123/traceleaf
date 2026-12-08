import type { CliBackend, ExecutionTrack, PoolEndpoint } from '../../contracts/os.ts';
import {
  getEndpointModels,
  isDialogueEndpoint,
  isEndpointNotFailClosed,
  isEndpointHealthy,
} from './trackRouting.ts';

export function wildcardMatch(pattern: string, candidate: string): boolean {
  const p = pattern.trim().toLowerCase();
  const c = candidate.trim().toLowerCase();
  if (!p) return false;
  if (!p.includes('*')) return c === p || c.includes(p);
  const parts = p.split('*').map((seg) => seg.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  return new RegExp(`^${parts.join('.*')}$`).test(c);
}

export function nonEmptyTrimmed(raw: string | null | undefined): string | null {
  const t = raw?.trim();
  return t ? t : null;
}

export function extractTrackMeta(track: ExecutionTrack | null | undefined): {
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

export function isEndpointNonFailClosedFromInputs(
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

export function firstNonFailClosedEndpointInPool(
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

export function isEndpointUsableFromInputs(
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

export function firstUsableEndpointInPool(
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

export function resolveRouteFromInputs(params: {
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
