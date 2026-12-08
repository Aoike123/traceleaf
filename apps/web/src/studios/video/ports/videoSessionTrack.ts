import type {
  ComboHubRecord,
  EmployeeRecord,
  ExecutionTrack,
  MethodComboBinding,
  PoolEndpoint,
  RoleRoute,
} from '../../../contracts/os.ts';
import { buildExecutionTrack, resolveConfigCascade } from '../../../app/hooks/trackResolution.ts';
export interface TauriVideoAdapterOptions {
  defaultTrack?: ExecutionTrack;
  getDefaultTrack?: () => ExecutionTrack;
  endpoints?: readonly PoolEndpoint[];
  roleRoutes?: readonly RoleRoute[];
  comboHubs?: readonly ComboHubRecord[];
  methodComboBindings?: readonly MethodComboBinding[];
  projectMethodId?: string | null;
  activeEmployee?: EmployeeRecord | null;
  model?: string;
  effort?: string;
}

export function resolveDefaultVideoTrack(
  options: TauriVideoAdapterOptions,
  roleId = 'video_director',
): ExecutionTrack {
  const fromHook = options.getDefaultTrack?.();
  if (fromHook) return fromHook;
  if (options.defaultTrack) return options.defaultTrack;
  const endpoints = options.endpoints ?? [];
  if (endpoints.length > 0) {
    const effectiveRoleId = roleId || options.activeEmployee?.role_id || 'video_director';
    if (options.activeEmployee || (options.comboHubs && options.comboHubs.length > 0)) {
      const cascade = resolveConfigCascade({
        thread: {
          role_id: effectiveRoleId,
          studio_id: 'video',
          track: { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null },
        },
        employee: options.activeEmployee ?? null,
        methodId: options.activeEmployee?.method_id ?? options.projectMethodId ?? null,
        projectMethodId: options.projectMethodId ?? null,
        comboHubs: options.comboHubs ?? [],
        methodComboBindings: options.methodComboBindings ?? [],
        endpoints,
        roleRoutes: options.roleRoutes ?? [],
        requestedModel: options.model || null,
        requestedEffort: options.effort || null,
      });
      if (
        cascade.effectiveTrack.track !== 'adaptive' ||
        cascade.effectiveTrack.pool_chain.length > 0
      ) {
        return cascade.effectiveTrack;
      }
    }
    return buildExecutionTrack({
      endpoints,
      roleRoutes: options.roleRoutes ?? [],
      roleId: effectiveRoleId,
      studioId: 'video',
      mode: 'adaptive',
      model: options.model || null,
      effort: options.effort || null,
    }).track;
  }
  return {
    track: 'adaptive',
    pool_chain: [],
    model: null,
    reasoning_effort: null,
  };
}
