/**
 * Core Tauri IPC transport, thread lifecycle commands, pool/route queries,
 * kernel event subscription, and the shared offline preview session singleton.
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
import { createInitialPreviewState, createPlaybookPreview, type PreviewAppState } from '../preview-data.ts';
import {
  EMPTY_BOOTSTRAP_STATE,
  EMPTY_TELEMETRY_OVERVIEW,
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

let browserSession: ReturnType<typeof createPlaybookPreview> | undefined;
let previewKernelState: PreviewAppState | undefined;

/**
 * Lazily creates the browser preview state shared across playbooks, MCN, and video tools.
 */
export function getPreviewSession() {
  return (browserSession ??= createPlaybookPreview());
}

/**
 * Lazily creates the mutable browser preview kernel state for threads, pools, org, and media jobs.
 */
export function getPreviewKernelState(): PreviewAppState {
  return (previewKernelState ??= createInitialPreviewState());
}

function derivePreviewTrack(threadId?: string): ExecutionTrack {
  const state = getPreviewKernelState();
  const existing = threadId ? state.threads.find((t) => t.id === threadId) : undefined;
  if (existing) {
    return structuredClone(existing.track);
  }
  const dialogueEndpoints = state.endpoints.filter(
    (ep) => ep.enabled && ep.endpoint_kind.kind !== 'media_driver',
  );
  const poolChain = Array.from(new Set(dialogueEndpoints.map((ep) => ep.pool_id)));
  const firstEndpoint = dialogueEndpoints[0];
  const firstModel =
    firstEndpoint?.supported_models?.[0] ?? firstEndpoint?.models[0] ?? null;
  const preferredCli = dialogueEndpoints.find(
    (ep) => ep.endpoint_kind.kind === 'cli_oauth',
  );
  return {
    track: 'adaptive',
    pool_chain: poolChain,
    model: firstModel,
    reasoning_effort: 'high',
    ...(preferredCli && preferredCli.endpoint_kind.kind === 'cli_oauth'
      ? { preferred_cli_backend: preferredCli.endpoint_kind.backend }
      : {}),
  };
}

function buildPreviewThreadSummary(
  threadId: string,
  overrides?: Partial<ThreadSummary>,
): ThreadSummary {
  const state = getPreviewKernelState();
  const existing = state.threads.find((t) => t.id === threadId);
  const now = Date.now();
  const base: ThreadSummary = existing
    ? {
        id: existing.id,
        workspace_id: existing.workspace_id,
        studio_id: existing.studio_id,
        parent_thread_id: existing.parent_thread_id,
        role_id: existing.role_id,
        title: existing.title,
        active_leaf_id: existing.active_leaf_id,
        track: structuredClone(existing.track),
        ext_session_id: existing.ext_session_id,
        isolation_ref: existing.isolation_ref,
        status: existing.status,
        archived: existing.archived,
        created_at_ms: existing.created_at_ms,
        updated_at_ms: existing.updated_at_ms,
        combo_hub_id: existing.combo_hub_id ?? null,
        employee_id: existing.employee_id ?? null,
        usage_priority: existing.usage_priority ?? { mode: 'matrix' },
        usage_priority_explicit: existing.usage_priority_explicit ?? false,
        pinned_pool_id: existing.pinned_pool_id ?? null,
        missing_combo_hub: existing.missing_combo_hub ?? null,
      }
    : {
        id: threadId,
        workspace_id: state.workspaces[0]?.id ?? 'preview',
        studio_id: state.workspaces[0]?.studio_id ?? 'code',
        parent_thread_id: null,
        role_id: 'rust_architect',
        title: threadId,
        active_leaf_id: null,
        track: derivePreviewTrack(threadId),
        ext_session_id: null,
        isolation_ref: null,
        status: 'idle',
        archived: false,
        created_at_ms: now,
        updated_at_ms: now,
        combo_hub_id: null,
        employee_id: null,
        usage_priority: { mode: 'matrix' },
        usage_priority_explicit: false,
        pinned_pool_id: null,
        missing_combo_hub: null,
      };
  return { ...base, ...overrides };
}

export interface PreviewSimulationConfig {
  latencyMs?: number;
  failNextByCommand?: Record<string, { message: string; code?: string }>;
}

let previewSimConfig: PreviewSimulationConfig = {};

export function configurePreviewSimulation(config: PreviewSimulationConfig): void {
  previewSimConfig = {
    latencyMs: config.latencyMs,
    failNextByCommand: config.failNextByCommand ? { ...config.failNextByCommand } : undefined,
  };
}

export function resetPreviewSimulation(): void {
  previewSimConfig = {};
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
  return mode === 'tauri' ? 'connecting' : 'preview';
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
  const simLatency =
    previewSimConfig.latencyMs ??
    (typeof window !== 'undefined' && typeof document !== 'undefined' ? 12 : 0);
  if (simLatency > 0) {
    await new Promise<void>((resolve) => {
      setTimeout(resolve, simLatency);
    });
  }
  const injectedFailure = previewSimConfig.failNextByCommand?.[command];
  if (injectedFailure) {
    delete previewSimConfig.failNextByCommand![command];
    throw new KernelCommandError(injectedFailure.message, injectedFailure.code ?? 'PREVIEW_REJECTED');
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
    employee_id: spec.employee_id ?? null,
    ...(spec.combo_hub_id !== undefined ? { combo_hub_id: spec.combo_hub_id } : {}),
    ...(spec.usage_priority !== undefined ? { usage_priority: spec.usage_priority } : {}),
    ...(spec.usage_priority_explicit !== undefined
      ? { usage_priority_explicit: spec.usage_priority_explicit }
      : {}),
    ...(spec.pinned_pool_id !== undefined ? { pinned_pool_id: spec.pinned_pool_id } : {}),
  };
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const now = Date.now();
      const threadId = `thr_preview_${now}`;
      state.threads.unshift({
        id: threadId,
        workspace_id: normalized.workspace_id,
        studio_id: normalized.studio_id,
        parent_thread_id: normalized.parent_thread_id ?? null,
        role_id: normalized.role_id,
        title: normalized.title,
        active_leaf_id: null,
        track: structuredClone(normalized.track),
        ext_session_id: null,
        isolation_ref: null,
        status: 'idle',
        archived: false,
        created_at_ms: now,
        updated_at_ms: now,
        combo_hub_id: normalized.combo_hub_id ?? null,
        employee_id: normalized.employee_id ?? null,
        usage_priority: normalized.usage_priority ?? { mode: 'matrix' },
        usage_priority_explicit: normalized.usage_priority_explicit ?? false,
        pinned_pool_id: normalized.pinned_pool_id ?? null,
      });
      return {
        thread_id: threadId,
        active_leaf_id: null,
        track: normalized.track,
      };
    });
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
      track: derivePreviewTrack(threadId),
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
      const state = getPreviewKernelState();
      const existing = state.threads.find((t) => t.id === threadId);
      if (!normalizedInput.text.trim()) {
        throw new KernelCommandError('输入内容不能为空', 'INVALID_ARGUMENT');
      }
      if (!existing) {
        throw new KernelCommandError(`Thread ${threadId} does not exist`, 'THREAD_NOT_FOUND');
      }
      if (existing.status === 'blocked') {
        throw new KernelCommandError(
          `会话 ${threadId} 当前处于待审批阻塞状态，请先完成审批`,
          'THREAD_BLOCKED',
        );
      }
      const now = Date.now();
      const turnId = `turn_preview_${now}`;
      const userNodeId = `node_preview_${now}`;
      if (existing) {
        existing.active_leaf_id = existing.active_leaf_id ?? userNodeId;
        existing.updated_at_ms = now;
      }
      return {
        thread_id: threadId,
        turn_id: turnId,
        user_node_id: userNodeId,
        turn_seq: 1,
        event: {
          type: 'turn_started' as const,
          thread_id: threadId,
          turn_id: turnId,
          parent_node_id: null,
          track: derivePreviewTrack(threadId),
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
      thread: buildPreviewThreadSummary(threadId),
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
    (() => buildPreviewThreadSummary(threadId, { active_leaf_id: leafNodeId, updated_at_ms: Date.now() }));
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
  previewFallback?: () => void | Promise<void>,
): Promise<void> {
  const normalized: SteerMessage =
    typeof message === 'string' ? { source: 'user', text: message } : message;
  const fallback =
    previewFallback ??
    (() => {
      if (!normalized.text.trim()) {
        throw new KernelCommandError('引导指令不能为空', 'INVALID_ARGUMENT');
      }
      const state = getPreviewKernelState();
      const existing = state.threads.find((t) => t.id === threadId);
      if (!existing) {
        throw new KernelCommandError(`Thread ${threadId} does not exist`, 'THREAD_NOT_FOUND');
      }
      if (existing.status !== 'running') {
        throw new KernelCommandError(
          `会话 ${threadId} 当前未在运行，无法执行实时引导`,
          'TURN_NOT_RUNNING',
        );
      }
    });
  return invokeKernel<void>('steer_turn', { threadId, message: normalized }, fallback);
}

export function cancelTurn(
  threadId: string,
  previewFallback?: () => void | Promise<void>,
): Promise<void> {
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const existing = state.threads.find((t) => t.id === threadId);
      if (existing) {
        existing.status = 'idle';
        existing.updated_at_ms = Date.now();
      }
    });
  return invokeKernel<void>('cancel_turn', { threadId }, fallback);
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
    (() => {
      if (!normalized.pool_id.trim()) {
        throw new KernelCommandError('算力池标识不能为空', 'INVALID_ARGUMENT');
      }
      const state = getPreviewKernelState();
      const saved: PoolEndpointView = {
        id: normalized.id,
        pool_id: normalized.pool_id,
        endpoint_kind: normalized.endpoint_kind,
        credential_ref: normalized.credential_ref,
        models: normalized.models,
        supported_models: normalized.models,
        weight: normalized.weight ?? 100,
        max_concurrency: normalized.max_concurrency ?? 2,
        enabled: normalized.enabled ?? true,
        active_permits: 0,
        credential_bound: Boolean(normalized.secret || normalized.credential_ref),
      };
      const idx = state.endpoints.findIndex((ep) => ep.id === saved.id);
      if (idx >= 0) state.endpoints[idx] = saved;
      else state.endpoints.push(saved);
      return structuredClone(saved);
    });
  return invokeKernel<PoolEndpointView>('upsert_pool_endpoint', { request: normalized }, fallback);
}

export function togglePoolEndpoint(
  id: string,
  enabled: boolean,
  previewFallback?: () => PoolEndpointView | Promise<PoolEndpointView>,
): Promise<PoolEndpointView> {
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const existing = state.endpoints.find((ep) => ep.id === id);
      if (existing) {
        existing.enabled = enabled;
        return structuredClone(existing);
      }
      const fallbackPoolId = state.endpoints[0]?.pool_id ?? '';
      return {
        id,
        pool_id: fallbackPoolId,
        endpoint_kind: { kind: 'llm_api', protocol: 'openai_completions', base_url: '' },
        credential_ref: '',
        models: [],
        weight: 100,
        max_concurrency: 1,
        enabled,
      };
    });
  return invokeKernel<PoolEndpointView>('toggle_pool_endpoint', { id, enabled }, fallback);
}

export function switchTrack(
  threadId: string,
  track: ExecutionTrack,
  unpinPoolOrFallback?: boolean | (() => ThreadSummary | Promise<ThreadSummary>),
  maybePreviewFallback?: () => ThreadSummary | Promise<ThreadSummary>,
): Promise<ThreadSummary> {
  const unpinPool = typeof unpinPoolOrFallback === 'boolean' ? unpinPoolOrFallback : undefined;
  const previewFallback =
    typeof unpinPoolOrFallback === 'function' ? unpinPoolOrFallback : maybePreviewFallback;
  const trackMatchesPin = (candidate: ExecutionTrack, pin: string): boolean => {
    if (candidate.track === 'native' || candidate.track === 'external_cli') {
      return candidate.pool_id === pin;
    }
    return candidate.pool_chain.length === 1 && candidate.pool_chain[0] === pin;
  };
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const now = Date.now();
      const existing = state.threads.find((t) => t.id === threadId);
      if (!existing) {
        throw new KernelCommandError(`thread \`${threadId}\` not found`, 'not_found');
      }
      let nextPinned = existing.pinned_pool_id ?? null;
      if (existing.pinned_pool_id && existing.pinned_pool_id.trim()) {
        if (unpinPool === true) {
          existing.pinned_pool_id = null;
          existing.usage_priority = { mode: 'matrix' };
          existing.usage_priority_explicit = true;
          nextPinned = null;
        } else if (!trackMatchesPin(track, existing.pinned_pool_id.trim())) {
          throw new KernelCommandError(
            `pinned_pool_conflict: thread \`${threadId}\` is pinned to pool \`${existing.pinned_pool_id.trim()}\`; pass unpinPool=true to switch track`,
            'conflict',
          );
        }
      }
      existing.track = structuredClone(track);
      existing.updated_at_ms = now;
      return buildPreviewThreadSummary(threadId, {
        ...existing,
        track: structuredClone(track),
        pinned_pool_id: nextPinned,
        updated_at_ms: now,
      });
    });
  return invokeKernel<ThreadSummary>(
    'switch_track',
    unpinPool === undefined ? { threadId, track } : { threadId, track, unpinPool },
    fallback,
  );
}

export function probePoolEndpoint(
  endpointId: string,
  previewFallback?: () => ProbeEndpointResult | Promise<ProbeEndpointResult>,
): Promise<ProbeEndpointResult> {
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const ep = state.endpoints.find((item) => item.id === endpointId);
      if (!ep) {
        return {
          endpoint_id: endpointId,
          ok: false,
          status: 'unreachable',
          latency_ms: 0,
          http_status: null,
          detected_models: [],
          message: `[模拟预览] 未找到端点 ${endpointId}`,
        };
      }
      const models = ep.supported_models?.length ? [...ep.supported_models] : [...ep.models];
      return {
        endpoint_id: ep.id,
        ok: ep.enabled && ep.auth_invalid_at_ms == null,
        status: ep.auth_invalid_at_ms != null ? 'auth_error' : 'ok',
        latency_ms: ep.avg_latency_ms ?? 180,
        http_status: ep.endpoint_kind.kind === 'llm_api' ? 200 : null,
        detected_models: models,
        message:
          ep.endpoint_kind.kind === 'llm_api'
            ? `[模拟预览] 本地样例探测：列举 ${models.length} 个样例模型（未连接真实内核）`
            : `[模拟预览] 本地样例状态：${ep.endpoint_kind.kind}（未连接真实内核）`,
      };
    });
  return invokeKernel<ProbeEndpointResult>('probe_pool_endpoint', { endpointId }, fallback);
}

export function deletePoolEndpoint(
  id: string,
  previewFallback?: () => void | Promise<void>,
): Promise<void> {
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const target = state.endpoints.find((ep) => ep.id === id);
      if (!target) return;
      state.endpoints = state.endpoints.filter((ep) => ep.id !== id);
      const stillHasPool = state.endpoints.some((ep) => ep.pool_id === target.pool_id);
      if (!stillHasPool) {
        state.roleRoutes = state.roleRoutes
          .map((route) => {
            const nextFallbacks = route.fallback_pool_ids.filter((p) => p !== target.pool_id);
            if (route.primary_pool_id !== target.pool_id) {
              return { ...route, fallback_pool_ids: nextFallbacks };
            }
            if (nextFallbacks.length === 0) return null;
            return {
              ...route,
              primary_pool_id: nextFallbacks[0]!,
              fallback_pool_ids: nextFallbacks.slice(1),
            };
          })
          .filter((r): r is NonNullable<typeof r> => r !== null);

        const pruneTrack = (track: ExecutionTrack | null): ExecutionTrack | null => {
          if (!track) return null;
          if (track.track === 'adaptive') {
            const chain = track.pool_chain.filter((p) => p !== target.pool_id);
            return chain.length > 0 ? { ...track, pool_chain: chain } : null;
          }
          return track.pool_id === target.pool_id ? null : track;
        };

        state.comboHubs = state.comboHubs.map((hub) => ({
          ...hub,
          primary_track: pruneTrack(hub.primary_track),
          step_assignments: hub.step_assignments
            .map((slot) => {
              const nextFallbacks = slot.fallback_pool_ids.filter((p) => p !== target.pool_id);
              if (slot.primary_pool_id !== target.pool_id) {
                return { ...slot, fallback_pool_ids: nextFallbacks };
              }
              if (nextFallbacks.length === 0) return null;
              return {
                ...slot,
                primary_pool_id: nextFallbacks[0]!,
                fallback_pool_ids: nextFallbacks.slice(1),
              };
            })
            .filter((s): s is NonNullable<typeof s> => s !== null),
        }));

        state.employees = state.employees.map((emp) => ({
          ...emp,
          model_hub: {
            ...emp.model_hub,
            primary_track: pruneTrack(emp.model_hub.primary_track),
            step_assignments: emp.model_hub.step_assignments
              .map((slot) => {
                const nextFallbacks = slot.fallback_pool_ids.filter((p) => p !== target.pool_id);
                if (slot.primary_pool_id !== target.pool_id) {
                  return { ...slot, fallback_pool_ids: nextFallbacks };
                }
                if (nextFallbacks.length === 0) return null;
                return {
                  ...slot,
                  primary_pool_id: nextFallbacks[0]!,
                  fallback_pool_ids: nextFallbacks.slice(1),
                };
              })
              .filter((s): s is NonNullable<typeof s> => s !== null),
          },
        }));
      }
    });
  return invokeKernel<void>('delete_pool_endpoint', { id }, fallback);
}

export function listRecentMediaJobs(
  workspaceId?: string | null,
  limit?: number | null,
  previewFallback?: () => MediaJobTelemetry[] | Promise<MediaJobTelemetry[]>,
): Promise<MediaJobTelemetry[]> {
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const filtered = state.mediaJobs
        .filter((job) => !workspaceId || job.workspace_id === workspaceId)
        .sort((a, b) => b.created_at_ms - a.created_at_ms);
      const sliced = typeof limit === 'number' && limit > 0 ? filtered.slice(0, limit) : filtered;
      return structuredClone(sliced);
    });
  return invokeKernel<MediaJobTelemetry[]>(
    'list_recent_media_jobs',
    { workspaceId: workspaceId ?? null, limit: limit ?? null },
    fallback,
  );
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
