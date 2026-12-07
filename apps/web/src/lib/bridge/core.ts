/**
 * Core Tauri IPC transport, thread lifecycle commands, pool/route queries,
 * kernel event subscription, and the shared offline preview session singleton.
 */
import type {
  AttentionItem,
  CliDriverPreset,
  RoutingStrategy,
  StudioId,
  StudioSessionCtx,
  StudioToolCallResult,
} from '../../contracts/os.ts';
import { createPlaybookPreview } from '../preview-data.ts';
import {
  EMPTY_BOOTSTRAP_STATE,
  EMPTY_TELEMETRY_OVERVIEW,
  type BootstrapState,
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

let browserSession: ReturnType<typeof createPlaybookPreview> | undefined;

/**
 * Lazily creates the browser preview state shared across playbooks, MCN, and video tools.
 */
export function getPreviewSession() {
  return (browserSession ??= createPlaybookPreview());
}

export function detectBridgeMode(): RuntimeBridgeInfo {
  const hasTauri =
    typeof window !== 'undefined' &&
    typeof window.__TAURI_INTERNALS__?.invoke === 'function';
  return {
    kernelConnected: hasTauri,
    mode: hasTauri ? 'tauri' : 'preview',
  };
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

export async function invokeKernel<T>(
  command: string,
  args: Record<string, unknown>,
  previewFallback: () => T | Promise<T>,
): Promise<T> {
  const tauriInvoke =
    typeof window !== 'undefined' ? window.__TAURI_INTERNALS__?.invoke : undefined;
  if (typeof tauriInvoke === 'function') {
    try {
      return await tauriInvoke<T>(command, args);
    } catch (err) {
      throw toKernelError(err);
    }
  }
  return previewFallback();
}

export function fetchBootstrapState(
  previewFallback: () => BootstrapState | Promise<BootstrapState> = () => EMPTY_BOOTSTRAP_STATE,
): Promise<BootstrapState> {
  return invokeKernel<BootstrapState>('get_bootstrap_state', {}, previewFallback);
}

export function listAttentionQueue(
  includeResolved = false,
  previewFallback: () => AttentionItem[] | Promise<AttentionItem[]> = () =>
    getPreviewSession().attentions(includeResolved),
): Promise<AttentionItem[]> {
  return invokeKernel<AttentionItem[]>(
    'list_attention_queue',
    { includeResolved },
    previewFallback,
  );
}

export function resolveAttentionItem(
  id: string,
  resolution: Record<string, unknown>,
  previewFallback?: () => AttentionItem | Promise<AttentionItem>,
): Promise<AttentionItem> {
  const fallback = previewFallback ?? (() => getPreviewSession().resolveAttention(id, resolution));
  return invokeKernel<AttentionItem>('resolve_attention_item', { id, resolution }, fallback);
}

export function getTelemetryOverview(
  threadIdOrFallback?: string | null | (() => TelemetryOverview | Promise<TelemetryOverview>),
  previewFallback: () => TelemetryOverview | Promise<TelemetryOverview> = () =>
    EMPTY_TELEMETRY_OVERVIEW,
): Promise<TelemetryOverview> {
  const threadId =
    typeof threadIdOrFallback === 'string' && threadIdOrFallback.trim().length > 0
      ? threadIdOrFallback
      : null;
  const fallback = typeof threadIdOrFallback === 'function' ? threadIdOrFallback : previewFallback;
  const args: Record<string, unknown> = threadId ? { threadId } : {};
  return invokeKernel<TelemetryOverview>('get_telemetry_overview', args, fallback);
}

export function createThread(
  spec: CreateThreadSpec,
  previewFallback?: () => ThreadHandle | Promise<ThreadHandle>,
): Promise<ThreadHandle> {
  const normalized: CreateThreadSpec = {
    workspace_id: spec.workspace_id,
    studio_id: spec.studio_id,
    role_id: spec.role_id,
    title: spec.title,
    track: spec.track,
    parent_thread_id: spec.parent_thread_id ?? null,
  };
  const fallback =
    previewFallback ??
    (() => ({
      thread_id: `thr_preview_${Date.now()}`,
      active_leaf_id: null,
      track: normalized.track,
    }));
  return invokeKernel<ThreadHandle>('create_thread', { spec: normalized }, fallback);
}

export function forkThread(
  threadId: string,
  fromNodeId: string,
  title?: string,
  previewFallback?: () => ThreadHandle | Promise<ThreadHandle>,
): Promise<ThreadHandle> {
  const fallback =
    previewFallback ??
    (() => ({
      thread_id: `thr_fork_${Date.now().toString(36)}`,
      active_leaf_id: fromNodeId || null,
      track: {
        track: 'native' as const,
        pool_id: 'pool_api_sticky',
        model: 'gpt-5.4',
        reasoning_effort: 'high',
      },
    }));
  return invokeKernel<ThreadHandle>(
    'fork_thread',
    {
      threadId,
      fromNodeId,
      title: title?.trim() ? title.trim() : null,
    },
    fallback,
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
  previewFallback?: () => StudioToolCallResult<T> | Promise<StudioToolCallResult<T>>,
): Promise<StudioToolCallResult<T>> {
  const normalizedCall = {
    call_id: call.call_id?.trim() ? call.call_id : nextToolCallId(),
    name: call.name,
    arguments: call.arguments,
  };
  const fallback =
    previewFallback ??
    (() => {
      throw new Error(`Tauri 内核未连接，无法调用工具 ${call.name}`);
    });
  return invokeKernel<StudioToolCallResult<T>>(
    'studio_call_tool',
    {
      studioId,
      ctx,
      call: normalizedCall,
    },
    fallback,
  );
}

export function sendTurn(
  threadId: string,
  input: TurnInput,
  previewFallback?: () => SendTurnResult | Promise<SendTurnResult>,
): Promise<SendTurnResult> {
  const normalizedInput = {
    text: input.text,
    image_paths: input.image_paths ?? [],
    focus_json: input.focus_json ?? null,
  };
  const fallback =
    previewFallback ??
    (() => {
      const turnId = `turn_preview_${Date.now()}`;
      return {
        thread_id: threadId,
        turn_id: turnId,
        user_node_id: `node_preview_${Date.now()}`,
        turn_seq: 1,
        event: {
          type: 'turn_started' as const,
          thread_id: threadId,
          turn_id: turnId,
          parent_node_id: null,
          track: {
            track: 'native' as const,
            pool_id: 'pool_api_sticky',
            model: 'gpt-5.4',
            reasoning_effort: null,
          },
        },
      };
    });
  return invokeKernel<SendTurnResult>(
    'send_turn',
    { threadId, input: normalizedInput },
    fallback,
  );
}

export function listThreadNodes(
  threadId: string,
  previewFallback?: () => ThreadHistoryView | Promise<ThreadHistoryView>,
): Promise<ThreadHistoryView> {
  const fallback =
    previewFallback ??
    (() => ({
      thread: {
        id: threadId,
        workspace_id: 'preview',
        studio_id: 'code',
        parent_thread_id: null,
        role_id: 'rust_architect',
        title: threadId,
        active_leaf_id: null,
        track: {
          track: 'native' as const,
          pool_id: 'pool_api_sticky',
          model: 'gpt-5.4',
          reasoning_effort: null,
        },
        ext_session_id: null,
        isolation_ref: null,
        status: 'idle',
        archived: false,
        created_at_ms: Date.now(),
        updated_at_ms: Date.now(),
      },
      nodes: [],
      branch_leaves: [],
    }));
  return invokeKernel<ThreadHistoryView>('list_thread_nodes', { threadId }, fallback);
}

export function switchBranch(
  threadId: string,
  leafNodeId: string,
  previewFallback?: () => ThreadSummary | Promise<ThreadSummary>,
): Promise<ThreadSummary> {
  const fallback =
    previewFallback ??
    (() => ({
      id: threadId,
      workspace_id: 'preview',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      title: threadId,
      active_leaf_id: leafNodeId,
      track: {
        track: 'native' as const,
        pool_id: 'pool_api_sticky',
        model: 'gpt-5.4',
        reasoning_effort: null,
      },
      ext_session_id: null,
      isolation_ref: null,
      status: 'idle',
      archived: false,
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    }));
  return invokeKernel<ThreadSummary>('switch_branch', { threadId, leafNodeId }, fallback);
}

export function registerWorkspace(
  studioId: string,
  rootPath: string,
  displayName?: string,
  previewFallback?: () => WorkspaceSummary | Promise<WorkspaceSummary>,
): Promise<WorkspaceSummary> {
  const now = Date.now();
  const fallback =
    previewFallback ??
    (() => ({
      id: `ws_${studioId}_${now.toString(36)}`,
      studio_id: studioId,
      root_path: rootPath,
      display_name: displayName?.trim() || rootPath.split(/[\\/]/).filter(Boolean).pop() || rootPath,
      fingerprint: null,
      created_at_ms: now,
      last_opened_ms: now,
    }));
  return invokeKernel<WorkspaceSummary>(
    'register_workspace',
    {
      studioId,
      rootPath,
      displayName: displayName?.trim() ? displayName.trim() : null,
    },
    fallback,
  );
}

export function steerTurn(
  threadId: string,
  message: SteerMessage | string,
  previewFallback: () => void | Promise<void> = () => {},
): Promise<void> {
  const normalized: SteerMessage =
    typeof message === 'string' ? { source: 'user', text: message } : message;
  return invokeKernel<void>('steer_turn', { threadId, message: normalized }, previewFallback);
}

export function cancelTurn(
  threadId: string,
  previewFallback: () => void | Promise<void> = () => {},
): Promise<void> {
  return invokeKernel<void>('cancel_turn', { threadId }, previewFallback);
}

const DEFAULT_CLI_DRIVER_PRESETS: readonly CliDriverPreset[] = [
  {
    driver_id: 'agy',
    display_name: 'Antigravity (agy)',
    protocol: 'acp',
    command: 'agy',
    args: ['acp'],
    auth_mode: 'isolated_home',
    mcp_server_name: 'meridian',
    detected_path: null,
  },
  {
    driver_id: 'codex',
    display_name: 'Codex',
    protocol: 'codex_app_server',
    command: 'codex',
    args: ['app-server'],
    auth_mode: 'isolated_home',
    mcp_server_name: 'meridian',
    detected_path: null,
  },
  {
    driver_id: 'gemini',
    display_name: 'Gemini',
    protocol: 'acp',
    command: 'gemini',
    args: ['--experimental-acp'],
    auth_mode: 'isolated_home',
    mcp_server_name: 'meridian',
    detected_path: null,
  },
  {
    driver_id: 'dsh',
    display_name: 'DSH',
    protocol: 'dsh_headless_json',
    command: 'dsh',
    args: ['--headless', '--json'],
    auth_mode: 'api_key_isolated',
    mcp_server_name: 'meridian',
    detected_path: null,
  },
];

export function listPoolEndpoints(
  previewFallback: () => PoolEndpointView[] | Promise<PoolEndpointView[]> = () => [],
): Promise<PoolEndpointView[]> {
  return invokeKernel<PoolEndpointView[]>('list_pool_endpoints', {}, previewFallback);
}

export function listCliDriverPresets(
  previewFallback: () => CliDriverPreset[] | Promise<CliDriverPreset[]> = () =>
    DEFAULT_CLI_DRIVER_PRESETS.map((preset) => ({ ...preset, args: [...preset.args] })),
): Promise<CliDriverPreset[]> {
  return invokeKernel<CliDriverPreset[]>('list_cli_driver_presets', {}, previewFallback);
}

export function upsertPoolEndpoint(
  request: UpsertPoolEndpointRequest,
  previewFallback?: () => PoolEndpointView | Promise<PoolEndpointView>,
): Promise<PoolEndpointView> {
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
  const fallback =
    previewFallback ??
    (() => ({
      id: normalized.id,
      pool_id: normalized.pool_id,
      endpoint_kind: normalized.endpoint_kind,
      credential_ref: normalized.credential_ref,
      models: normalized.models,
      weight: normalized.weight ?? 100,
      max_concurrency: normalized.max_concurrency ?? 2,
      enabled: normalized.enabled ?? true,
      active_permits: 0,
    }));
  return invokeKernel<PoolEndpointView>('upsert_pool_endpoint', { request: normalized }, fallback);
}

export function togglePoolEndpoint(
  id: string,
  enabled: boolean,
  previewFallback?: () => PoolEndpointView | Promise<PoolEndpointView>,
): Promise<PoolEndpointView> {
  const fallback =
    previewFallback ??
    (() => ({
      id,
      pool_id: 'pool_api_sticky',
      endpoint_kind: { kind: 'llm_api', protocol: 'openai_completions', base_url: '' },
      credential_ref: '',
      models: [],
      weight: 100,
      max_concurrency: 1,
      enabled,
    }));
  return invokeKernel<PoolEndpointView>('toggle_pool_endpoint', { id, enabled }, fallback);
}

export function listPoolStrategies(
  previewFallback: () => Record<string, RoutingStrategy> | Promise<Record<string, RoutingStrategy>> = () => ({}),
): Promise<Record<string, RoutingStrategy>> {
  return invokeKernel<Record<string, RoutingStrategy>>('list_pool_strategies', {}, previewFallback);
}

export function setPoolStrategy(
  poolId: string,
  strategy: RoutingStrategy,
  previewFallback?: () => Record<string, RoutingStrategy> | Promise<Record<string, RoutingStrategy>>,
): Promise<Record<string, RoutingStrategy>> {
  const fallback = previewFallback ?? (() => ({ [poolId]: strategy }));
  return invokeKernel<Record<string, RoutingStrategy>>(
    'set_pool_strategy',
    { poolId, strategy },
    fallback,
  );
}

export function listRoleRoutes(
  previewFallback: () => RoleRouteView[] | Promise<RoleRouteView[]> = () => [],
): Promise<RoleRouteView[]> {
  return invokeKernel<RoleRouteView[]>('list_role_routes', {}, previewFallback);
}

export function setRoleRoute(
  route: SetRoleRouteRequest,
  previewFallback?: () => RoleRouteView | Promise<RoleRouteView>,
): Promise<RoleRouteView> {
  const normalized: SetRoleRouteRequest = {
    role_id: route.role_id,
    studio_id: route.studio_id,
    primary_pool_id: route.primary_pool_id,
    fallback_pool_ids: route.fallback_pool_ids ?? [],
    ...(route.primary_track !== undefined ? { primary_track: route.primary_track } : {}),
  };
  const fallback =
    previewFallback ??
    (() => ({
      role_id: normalized.role_id,
      studio_id: normalized.studio_id,
      primary_pool_id: normalized.primary_pool_id,
      fallback_pool_ids: normalized.fallback_pool_ids ?? [],
      primary_track: normalized.primary_track ?? null,
      updated_at_ms: Date.now(),
    }));
  return invokeKernel<RoleRouteView>('set_role_route', { route: normalized }, fallback);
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
