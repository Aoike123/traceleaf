import type {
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
import { READ_ONLY_ROLES, clampEffortForModel, getEndpointModels } from './trackRouting.ts';
import { buildExecutionTrack } from './composerTrackSwitch.ts';
import {
  wildcardMatch,
  nonEmptyTrimmed,
  extractTrackMeta,
  firstNonFailClosedEndpointInPool,
  firstUsableEndpointInPool,
  resolveRouteFromInputs,
} from './cascadeRoutes.ts';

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
