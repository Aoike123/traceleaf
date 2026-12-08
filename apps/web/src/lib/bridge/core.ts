/**
 * Core Tauri IPC transport, thread lifecycle commands, pool/route queries,
 * and kernel event subscription.
 */
import type {
  AttentionItem,
  CliDriverPreset,
  ExecutionTrack,
  MediaJobTelemetry,
  ProbeEndpointResult,
  RoutingStrategy,
  StudioId,
  StudioSessionCtx,
  StudioToolCallResult,
} from '../../contracts/os.ts';
import {
  type BootstrapState,
  type BridgeStatus,
  type CreateThreadSpec,
  type KernelEventName,
  type PoolEndpointView,
  type RoleRouteView,
  type RuntimeBridgeInfo,
  type SendTurnResult,
  type SetRoleRouteRequest,
  type SteerMessage,
  type TelemetryOverview,
  type ThreadHandle,
  type ThreadHistoryView,
  type ThreadSummary,
  type TurnInput,
  type UpsertPoolEndpointRequest,
  type WorkspaceSummary,
} from './types.ts';

export function hasTauriKernel(): boolean {
  return typeof window !== 'undefined' && typeof window.__TAURI_INTERNALS__?.invoke === 'function';
}

export function detectBridgeMode(): RuntimeBridgeInfo {
  const kernelConnected = hasTauriKernel();
  return { kernelConnected, mode: kernelConnected ? 'tauri' : 'disconnected' };
}

export function resolveEffectiveBridgeInfo(
  mode: RuntimeBridgeInfo['mode'],
  bridgeStatus: BridgeStatus,
): RuntimeBridgeInfo {
  return {
    mode,
    kernelConnected: mode === 'tauri' && bridgeStatus === 'connected',
  };
}

export function detectBridgeStatus(
  mode: RuntimeBridgeInfo['mode'] = detectBridgeMode().mode,
): BridgeStatus {
  return mode === 'tauri' ? 'connecting' : 'disconnected';
}

export function convertFileSrc(filePath: string, protocol?: string): string | null {
  if (typeof window === 'undefined') return null;
  const converter = window.__TAURI_INTERNALS__?.convertFileSrc;
  if (typeof converter !== 'function') return null;
  return protocol !== undefined ? converter(filePath, protocol) : converter(filePath);
}

export class KernelCommandError extends Error {
  readonly code?: string;

  constructor(message: string, code?: string) {
    super(message);
    this.name = 'KernelCommandError';
    this.code = code;
  }
}

export function formatBridgeError(err: unknown): string {
  if (err instanceof KernelCommandError) {
    return err.code ? `[${err.code}] ${err.message}` : err.message;
  }
  if (err instanceof Error) return err.message;
  if (typeof err === 'string') {
    const trimmed = err.trim();
    if (trimmed.startsWith('{') && trimmed.endsWith('}')) {
      try {
        const parsed = JSON.parse(trimmed) as unknown;
        if (parsed && typeof parsed === 'object') {
          return formatBridgeError(parsed);
        }
      } catch {
        // Fall back to raw error string when not valid JSON.
      }
    }
    return err;
  }
  if (err && typeof err === 'object') {
    const rec = err as { code?: unknown; message?: unknown; error?: unknown };
    const code = typeof rec.code === 'string' && rec.code.trim().length > 0 ? rec.code.trim() : undefined;
    if (typeof rec.message === 'string' && rec.message.trim().length > 0) {
      return code ? `[${code}] ${rec.message}` : rec.message;
    }
    if (typeof rec.error === 'string' && rec.error.trim().length > 0) {
      return code ? `[${code}] ${rec.error}` : rec.error;
    }
    try {
      return JSON.stringify(err);
    } catch {
      return '未知内核错误';
    }
  }
  return String(err);
}

function toKernelError(err: unknown): Error {
  if (err instanceof Error) return err;
  if (err && typeof err === 'object') {
    const rec = err as { code?: unknown; message?: unknown };
    const code = typeof rec.code === 'string' ? rec.code : undefined;
    const message = formatBridgeError(err);
    return new KernelCommandError(message, code);
  }
  return new KernelCommandError(formatBridgeError(err));
}

export class TauriRuntimeRequiredError extends Error {
  readonly code = 'TAURI_RUNTIME_REQUIRED';
  readonly command: string;

  constructor(command: string) {
    super(`Meridian desktop Tauri kernel required (${command})`);
    this.name = 'TauriRuntimeRequiredError';
    this.command = command;
  }
}

export async function invokeKernel<T>(command: string, args: Record<string, unknown>): Promise<T> {
  if (!hasTauriKernel()) throw new TauriRuntimeRequiredError(command);
  try {
    return await window.__TAURI_INTERNALS__!.invoke!<T>(command, args);
  } catch (err) {
    throw toKernelError(err);
  }
}

export function fetchBootstrapState(): Promise<BootstrapState> {
  return invokeKernel<BootstrapState>('get_bootstrap_state', {});
}

export function listAttentionQueue(includeResolved = false): Promise<AttentionItem[]> {
  return invokeKernel<AttentionItem[]>('list_attention_queue', { includeResolved });
}

export function resolveAttentionItem(
  id: string,
  resolution: Record<string, unknown>,
): Promise<AttentionItem> {
  return invokeKernel<AttentionItem>('resolve_attention_item', { id, resolution });
}

export function getTelemetryOverview(threadId?: string | null): Promise<TelemetryOverview> {
  const args: Record<string, unknown> = threadId?.trim() ? { threadId } : {};
  return invokeKernel<TelemetryOverview>('get_telemetry_overview', args);
}

export function createThread(spec: CreateThreadSpec): Promise<ThreadHandle> {
  const normalized: CreateThreadSpec = {
    workspace_id: spec.workspace_id,
    studio_id: spec.studio_id,
    role_id: spec.role_id,
    title: spec.title,
    track: spec.track,
    parent_thread_id: spec.parent_thread_id ?? null,
    employee_id: spec.employee_id ?? null,
    ...(spec.combo_hub_id !== undefined ? { combo_hub_id: spec.combo_hub_id } : {}),
    ...(spec.usage_priority !== undefined ? { usage_priority: spec.usage_priority } : {}),
    ...(spec.usage_priority_explicit !== undefined
      ? { usage_priority_explicit: spec.usage_priority_explicit }
      : {}),
    ...(spec.pinned_pool_id !== undefined ? { pinned_pool_id: spec.pinned_pool_id } : {}),
  };
  return invokeKernel<ThreadHandle>('create_thread', { spec: normalized });
}

export function forkThread(threadId: string, fromNodeId: string, title?: string): Promise<ThreadHandle> {
  return invokeKernel<ThreadHandle>(
    'fork_thread',
    {
      threadId,
      fromNodeId,
      title: title?.trim() ? title.trim() : null,
    },
  );
}

export interface StudioToolCallInput {
  call_id?: string;
  name: string;
  arguments: Record<string, unknown>;
}

function nextToolCallId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return `call_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 8)}`;
}

export function studioCallTool<T = unknown>(
  studioId: StudioId,
  ctx: StudioSessionCtx,
  call: StudioToolCallInput,
): Promise<StudioToolCallResult<T>> {
  const normalizedCall = {
    call_id: call.call_id?.trim() ? call.call_id : nextToolCallId(),
    name: call.name,
    arguments: call.arguments,
  };
  return invokeKernel<StudioToolCallResult<T>>(
    'studio_call_tool',
    {
      studioId,
      ctx,
      call: normalizedCall,
    },
  );
}

export function sendTurn(threadId: string, input: TurnInput): Promise<SendTurnResult> {
  const normalizedInput = {
    text: input.text,
    image_paths: input.image_paths ?? [],
    focus_json: input.focus_json ?? null,
  };
  return invokeKernel<SendTurnResult>('send_turn', { threadId, input: normalizedInput });
}

export function listThreadNodes(threadId: string): Promise<ThreadHistoryView> {
  return invokeKernel<ThreadHistoryView>('list_thread_nodes', { threadId });
}

export function switchBranch(threadId: string, leafNodeId: string): Promise<ThreadSummary> {
  return invokeKernel<ThreadSummary>('switch_branch', { threadId, leafNodeId });
}

export function registerWorkspace(
  studioId: string,
  rootPath: string,
  displayName?: string,
): Promise<WorkspaceSummary> {
  return invokeKernel<WorkspaceSummary>(
    'register_workspace',
    {
      studioId,
      rootPath,
      displayName: displayName?.trim() ? displayName.trim() : null,
    },
  );
}

export function steerTurn(threadId: string, message: SteerMessage | string): Promise<void> {
  const normalized: SteerMessage =
    typeof message === 'string' ? { source: 'user', text: message } : message;
  return invokeKernel<void>('steer_turn', { threadId, message: normalized });
}

export function cancelTurn(threadId: string): Promise<void> {
  return invokeKernel<void>('cancel_turn', { threadId });
}

export function listPoolEndpoints(): Promise<PoolEndpointView[]> {
  return invokeKernel<PoolEndpointView[]>('list_pool_endpoints', {});
}

export function listCliDriverPresets(): Promise<CliDriverPreset[]> {
  return invokeKernel<CliDriverPreset[]>('list_cli_driver_presets', {});
}

export function upsertPoolEndpoint(request: UpsertPoolEndpointRequest): Promise<PoolEndpointView> {
  const normalized: UpsertPoolEndpointRequest = {
    id: request.id,
    pool_id: request.pool_id,
    endpoint_kind: request.endpoint_kind,
    credential_ref: request.credential_ref,
    models: request.models,
    ...(request.weight !== undefined ? { weight: request.weight } : {}),
    ...(request.max_concurrency !== undefined ? { max_concurrency: request.max_concurrency } : {}),
    ...(request.enabled !== undefined ? { enabled: request.enabled } : {}),
    ...(request.secret !== undefined ? { secret: request.secret } : {}),
  };
  return invokeKernel<PoolEndpointView>('upsert_pool_endpoint', { request: normalized });
}

export function togglePoolEndpoint(id: string, enabled: boolean): Promise<PoolEndpointView> {
  return invokeKernel<PoolEndpointView>('toggle_pool_endpoint', { id, enabled });
}

export function switchTrack(
  threadId: string,
  track: ExecutionTrack,
  unpinPool?: boolean,
): Promise<ThreadSummary> {
  return invokeKernel<ThreadSummary>(
    'switch_track',
    unpinPool === undefined ? { threadId, track } : { threadId, track, unpinPool },
  );
}

export function probePoolEndpoint(endpointId: string): Promise<ProbeEndpointResult> {
  return invokeKernel<ProbeEndpointResult>('probe_pool_endpoint', { endpointId });
}

export function deletePoolEndpoint(id: string): Promise<void> {
  return invokeKernel<void>('delete_pool_endpoint', { id });
}

export function listRecentMediaJobs(
  workspaceId?: string | null,
  limit?: number | null,
): Promise<MediaJobTelemetry[]> {
  return invokeKernel<MediaJobTelemetry[]>(
    'list_recent_media_jobs',
    { workspaceId: workspaceId ?? null, limit: limit ?? null },
  );
}

export function listPoolStrategies(): Promise<Record<string, RoutingStrategy>> {
  return invokeKernel<Record<string, RoutingStrategy>>('list_pool_strategies', {});
}

export function setPoolStrategy(
  poolId: string,
  strategy: RoutingStrategy,
): Promise<Record<string, RoutingStrategy>> {
  return invokeKernel<Record<string, RoutingStrategy>>('set_pool_strategy', { poolId, strategy });
}

export function listRoleRoutes(): Promise<RoleRouteView[]> {
  return invokeKernel<RoleRouteView[]>('list_role_routes', {});
}

export function setRoleRoute(route: SetRoleRouteRequest): Promise<RoleRouteView> {
  const normalized: SetRoleRouteRequest = {
    role_id: route.role_id,
    studio_id: route.studio_id,
    primary_pool_id: route.primary_pool_id,
    fallback_pool_ids: route.fallback_pool_ids ?? [],
    ...(route.primary_track !== undefined ? { primary_track: route.primary_track } : {}),
  };
  return invokeKernel<RoleRouteView>('set_role_route', { route: normalized });
}

export function subscribeKernelEvent<T = unknown>(
  event: KernelEventName | string,
  handler: (payload: T) => void,
): () => void {
  if (typeof window === 'undefined') {
    return () => {};
  }
  const internals = window.__TAURI_INTERNALS__;
  if (
    typeof internals?.invoke !== 'function' ||
    typeof internals?.transformCallback !== 'function'
  ) {
    return () => {};
  }

  let disposed = false;
  let eventId: number | null = null;
  const handlerId = internals.transformCallback((raw: unknown) => {
    if (disposed) return;
    const payload =
      raw && typeof raw === 'object' && 'payload' in raw
        ? (raw as { payload: T }).payload
        : (raw as T);
    handler(payload);
  }, false);

  void internals
    .invoke<number>('plugin:event|listen', {
      event,
      target: { kind: 'Any' },
      handler: handlerId,
    })
    .then((id) => {
      if (disposed) {
        void internals.invoke?.('plugin:event|unlisten', { event, eventId: id }).catch(() => {});
        internals.unregisterCallback?.(handlerId);
      } else {
        eventId = id;
      }
    })
    .catch(() => {
      internals.unregisterCallback?.(handlerId);
    });

  return () => {
    if (disposed) return;
    disposed = true;
    if (eventId !== null) {
      void internals.invoke?.('plugin:event|unlisten', { event, eventId }).catch(() => {});
    }
    internals.unregisterCallback?.(handlerId);
  };
}
