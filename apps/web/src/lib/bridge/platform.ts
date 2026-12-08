/**
 * Clean-room bridge & isomorphic preview state adapter for Phase 2 IPC additions:
 * - Global AssetHub (`list_global_assets`, `upsert_global_asset`, `trash/restore`, `apply_asset_to_project`)
 * - Workshop Method CRUD, Project Method Binding & Execution Guardrails
 * - In-Thread Browser Collaboration Session (`get_browser_session`, `navigate/takeover/resume/capture/approval`)
 * - Session Cleanup (`list_cleanup_candidates`, `execute_session_cleanup`) & Quota Cycle Drill (`get_quota_cycle_drill`)
 */
import type {
  BrowserCaptureResult,
  MethodVersion,
  RoleOverrideSpec,
  StudioId,
  UnifiedMethod,
} from '../../contracts/os.ts';
import { loadCodeWorkspacesSeed, loadShellTelemetrySeed, loadVideoWorkspacesSeed } from '../external-seeds.ts';
import { getPreviewSession, invokeKernel } from './core.ts';

export type GlobalAssetCategory = 'template' | 'voice' | 'media';

type AssetMetadata = Record<string, unknown> | readonly unknown[] | string | number | boolean | null;

export interface GlobalAssetRecord<Metadata extends AssetMetadata = Record<string, unknown>> {
  id: string;
  category: GlobalAssetCategory;
  pack: string;
  title: string;
  summary: string;
  source_rel_path: string | null;
  preview_url: string | null;
  tags: string[];
  duration_sec: number | null;
  metadata_json: Metadata;
  trashed: boolean;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface ListGlobalAssetsQuery {
  category?: GlobalAssetCategory;
  search?: string;
  include_trashed?: boolean;
}

export interface UpsertGlobalAssetRequest<Metadata extends AssetMetadata = Record<string, unknown>> {
  id?: string;
  category: GlobalAssetCategory;
  pack: string;
  title: string;
  summary?: string;
  source_rel_path?: string | null;
  preview_url?: string | null;
  tags?: string[];
  duration_sec?: number | null;
  metadata_json?: Metadata;
}

export interface ApplyAssetResult {
  asset_id: string;
  workspace_id: string;
  target_rel_path: string;
}

export interface UpsertUnifiedMethodRequest {
  id?: string;
  scope: StudioId | 'general';
  title: string;
  summary?: string;
  steps_json: Array<Record<string, unknown>>;
  gates_json?: Array<Record<string, unknown>>;
  role_overrides?: RoleOverrideSpec[] | Record<string, Partial<RoleOverrideSpec>>;
  clear_role_overrides?: boolean;
}

export interface ProjectMethodBinding {
  workspace_id: string;
  method_id: string | null;
  method_version: number | null;
  active_phase: string | null;
  updated_at_ms: number;
}

export type BrowserPolicy = 'on_demand' | 'always' | 'off';
export type SubagentPolicy = 'auto' | 'always' | 'off';

export interface ExecutionGuardrails {
  browser_policy: BrowserPolicy;
  subagent_policy: SubagentPolicy;
  timeout_seconds: number;
  codex_network_access: boolean;
  auto_substitute: boolean;
  execution_baseline: string;
  updated_at_ms: number;
}

export type BrowserMode = 'agent' | 'human_takeover' | 'paused_handoff';

export interface BrowserCursorState {
  x: number;
  y: number;
  action: 'move' | 'click' | 'type' | 'scroll' | string;
  label: string;
  thinking: boolean;
  ts_ms: number;
}

export interface BrowserPendingApproval {
  approval_id: string;
  reason: string;
  target_url: string;
  waited_ms: number;
  created_at_ms: number;
}

export interface BrowserSessionSnapshot {
  session_id: string;
  thread_id: string;
  mode: BrowserMode;
  url: string;
  title: string;
  loading: boolean;
  visible: boolean;
  interactive: boolean;
  handoff_reason: string | null;
  frame_data_url: string | null;
  frame_width: number;
  frame_height: number;
  cursor: BrowserCursorState | null;
  pending_approval: BrowserPendingApproval | null;
  updated_at_ms: number;
}

export interface CleanupCandidateView {
  thread_id: string;
  workspace_id: string;
  studio_id: string;
  title: string;
  status: string;
  updated_at_ms: number;
  total_tokens: number;
  cost_usd: number;
  is_active: boolean;
}

export interface ExecuteCleanupRequest {
  thread_ids: string[];
  preserve_ledger: boolean;
}

export interface ExecuteCleanupResult {
  deleted_threads: number;
  preserved_ledger: boolean;
  skipped_active_ids: string[];
  failed_cleanup_thread_ids?: string[];
  cleanup_errors?: string[];
}

export interface CycleDrillSegment {
  id: string;
  start_at_ms: number;
  end_at_ms: number;
  height_px: number;
  surge: boolean;
  kind: 'normal' | 'surge' | 'slow' | 'external' | 'unvalued' | 'idle';
  burn_ratio: number | null;
  used_delta: number;
  cost_usd: number;
}

export interface CycleDrillView {
  cycle_id: string;
  pool_id: string;
  endpoint_id: string;
  window_kind: string;
  cycle_start_ms: number | null;
  resets_at_ms: number;
  ended_at_ms: number | null;
  frozen: boolean;
  peak_used_fraction: number;
  external_used_fraction: number;
  spent_usd: number;
  usage_fraction: number;
  mean_usd: number;
  baseline_usd: number;
  surge_factor: number;
  burn_ratio: number | null;
  segments: CycleDrillSegment[];
}

/* ---------- Isomorphic Preview Store (no hardcoded fake UI copy) ---------- */

interface PreviewPlatformState {
  assets: GlobalAssetRecord<AssetMetadata>[];
  projectBindings: Map<string, ProjectMethodBinding>;
  guardrails: ExecutionGuardrails;
  browserSessions: Map<string, BrowserSessionSnapshot>;
  cleanupDeletedIds: Set<string>;
}

const previewPlatform: PreviewPlatformState = {
  assets: [],
  projectBindings: new Map(),
  guardrails: {
    browser_policy: 'on_demand',
    subagent_policy: 'auto',
    timeout_seconds: 600,
    codex_network_access: true,
    auto_substitute: true,
    execution_baseline: '',
    updated_at_ms: Date.now(),
  },
  browserSessions: new Map(),
  cleanupDeletedIds: new Set<string>(),
};

async function previewWorkspaceStudio(id: string): Promise<StudioId> {
  const shell = await loadShellTelemetrySeed();
  const workspace = shell.workspaces.find((row) => row.id === id);
  if (workspace) return workspace.studio_id;
  const [video, code] = await Promise.all([loadVideoWorkspacesSeed(), loadCodeWorkspacesSeed()]);
  if (video.projects.some((p) => (p.workspaceId || p.id) === id)) return 'video';
  if (code.codeProjects.some((p) => (p.workspaceId || p.id) === id)) return 'code';
  throw new Error(`Workspace ${id} not found`);
}

/* ---------- Group A: Global AssetHub ---------- */

export function listGlobalAssets<Metadata extends AssetMetadata = Record<string, unknown>>(
  query?: ListGlobalAssetsQuery,
): Promise<GlobalAssetRecord<Metadata>[]>;
export function listGlobalAssets(
  query?: ListGlobalAssetsQuery,
): Promise<GlobalAssetRecord<AssetMetadata>[]> {
  return invokeKernel<GlobalAssetRecord<AssetMetadata>[]>('list_global_assets', { query: query ?? null }, () => {
    const includeTrashed = query?.include_trashed ?? false;
    const cat = query?.category;
    const needle = query?.search?.trim().toLowerCase() ?? '';
    return previewPlatform.assets
      .filter((item) => includeTrashed || !item.trashed)
      .filter((item) => (!cat ? true : item.category === cat))
      .filter((item) => {
        if (!needle) return true;
        const hay = `${item.title} ${item.summary} ${item.pack} ${item.tags.join(' ')}`.toLowerCase();
        return hay.includes(needle);
      })
      .sort((a, b) => b.updated_at_ms - a.updated_at_ms || (a.id < b.id ? -1 : Number(a.id > b.id)))
      .map((item) => structuredClone(item));
  });
}

export function upsertGlobalAsset<Metadata extends AssetMetadata = Record<string, unknown>>(
  request: UpsertGlobalAssetRequest<Metadata>,
): Promise<GlobalAssetRecord<NonNullable<Metadata> | Record<string, unknown>>> {
  return invokeKernel('upsert_global_asset', { request }, () => {
    const now = Date.now();
    if (!request.title.trim() || !request.pack.trim()) throw new Error('资产名称与归属模块不能为空');
    const id = request.id?.trim() || `asset_${crypto.randomUUID().replaceAll('-', '')}`;
    const existingIdx = previewPlatform.assets.findIndex((a) => a.id === id);
    const next: GlobalAssetRecord<NonNullable<Metadata> | Record<string, unknown>> = {
      id,
      category: request.category,
      pack: request.pack.trim(),
      title: request.title.trim(),
      summary: request.summary?.trim() ?? '',
      source_rel_path: request.source_rel_path ?? null,
      preview_url: request.preview_url ?? null,
      tags: request.tags ?? [],
      duration_sec: request.duration_sec ?? null,
      metadata_json: request.metadata_json ?? {},
      trashed: existingIdx >= 0 && previewPlatform.assets[existingIdx]!.trashed,
      created_at_ms: existingIdx >= 0 ? previewPlatform.assets[existingIdx]!.created_at_ms : now,
      updated_at_ms: now,
    };
    if (existingIdx >= 0) previewPlatform.assets[existingIdx] = structuredClone(next);
    else previewPlatform.assets.unshift(structuredClone(next));
    return next;
  });
}

export function trashGlobalAsset(assetId: string, permanent = false): Promise<void> {
  return invokeKernel<void>('trash_global_asset', { assetId, permanent }, () => {
    const found = previewPlatform.assets.find((a) => a.id === assetId);
    if (!found) throw new Error(`Asset ${assetId} not found`);
    if (permanent) {
      previewPlatform.assets = previewPlatform.assets.filter((a) => a.id !== assetId);
      return;
    }
    found.trashed = true;
    found.updated_at_ms = Date.now();
  });
}

export function restoreGlobalAsset<Metadata extends AssetMetadata = Record<string, unknown>>(
  assetId: string,
): Promise<GlobalAssetRecord<Metadata>>;
export function restoreGlobalAsset(assetId: string): Promise<GlobalAssetRecord<AssetMetadata>> {
  return invokeKernel('restore_global_asset', { assetId }, () => {
    const found = previewPlatform.assets.find((a) => a.id === assetId);
    if (!found) throw new Error(`Asset ${assetId} not found`);
    found.trashed = false;
    found.updated_at_ms = Date.now();
    return structuredClone(found);
  });
}

export function applyAssetToProject(
  assetId: string,
  workspaceId: string,
): Promise<ApplyAssetResult> {
  return invokeKernel<ApplyAssetResult>(
    'apply_asset_to_project',
    { assetId, workspaceId },
    async () => {
      await previewWorkspaceStudio(workspaceId.trim());
      const found = previewPlatform.assets.find((a) => a.id === assetId.trim() && !a.trashed);
      if (!found) throw new Error(`Asset ${assetId} not found`);
      const subdir = found.category === 'template' ? 'templates' : found.category;
      const safeName = found.title.replace(/[^\w.-]/gu, (c) => /\p{White_Space}/u.test(c) ? '-' : '_')
        .replace(/^[._-]+|[._-]+$/g, '').slice(0, 64) || 'asset';
      const sourceName = found.source_rel_path?.split(/[/\\]/).pop() ?? '';
      const dot = sourceName.lastIndexOf('.');
      const sourceExt = dot > 0 ? sourceName.slice(dot + 1) : '';
      const mediaExt = sourceExt && !/[\p{Cc}:*?"<>|]/u.test(sourceExt) && !sourceExt.endsWith(' ') ? sourceExt : 'asset.json';
      const ext = found.category === 'template' ? 'composition.json'
        : found.category === 'voice' ? 'voice.json' : mediaExt;
      const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(found.id));
      const suffix = Array.from(new Uint8Array(digest, 0, 16), (byte) => byte.toString(16).padStart(2, '0')).join('');
      return {
        asset_id: assetId,
        workspace_id: workspaceId,
        target_rel_path: `assets/${subdir}/${safeName}_${suffix}.${ext}`,
      };
    },
  );
}

/* ---------- Group B: Workshop Method CRUD, Binding & Guardrails ---------- */

const savedMethods = new Map<string, UnifiedMethod>();
const archivedMethods = new Set<string>();
let readSeedMethods: (() => UnifiedMethod[]) | undefined;

function previewMethodHistory(id: string): UnifiedMethod | undefined {
  const session = getPreviewSession();
  if (!readSeedMethods) {
    // listUnifiedMethods reads this shared session. Keep governance updates to untouched seeds live.
    const readSeeds = session.methods;
    readSeedMethods = readSeeds;
    session.methods = () => {
      const catalog = new Map(readSeeds().map((method) => [method.id, method]));
      for (const [id, method] of savedMethods) catalog.set(id, structuredClone(method));
      for (const id of archivedMethods) catalog.delete(id);
      return [...catalog.values()];
    };
  }
  return savedMethods.get(id) ?? readSeedMethods().find((method) => method.id === id);
}

function previewSteps(steps: UpsertUnifiedMethodRequest['steps_json']): MethodVersion['steps'] {
  if (!steps.length) throw new Error('做法至少需要一个步骤');
  const ids = new Set<string>();
  return steps.map((step) => {
    const id = step.id ?? step.step_id;
    const { title, owner_role } = step;
    if (typeof id !== 'string' || !id.trim() || ids.has(id)
      || typeof title !== 'string' || !title.trim() || typeof owner_role !== 'string' || !owner_role.trim()) {
      throw new Error('做法步骤需要唯一标识、名称与负责人');
    }
    ids.add(id);
    return { ...step, id, title, owner_role, expected_outputs: step.expected_outputs ?? [] } as MethodVersion['steps'][number];
  });
}

function previewGates(gates: NonNullable<UpsertUnifiedMethodRequest['gates_json']>): MethodVersion['gates'] {
  const phases = new Set<string>();
  return gates.map(({ phase, required_packs, ...gate }) => {
    const after = gate.after_step ?? phase;
    const checks = gate.programmatic_checks ?? required_packs ?? [];
    const human = gate.human_confirm ?? false;
    if (typeof after !== 'string' || !after.trim() || phases.has(after.trim()) || typeof human !== 'boolean'
      || !Array.isArray(checks) || checks.some((pack) => typeof pack !== 'string' || !pack.trim())
      || new Set(checks.map((pack: string) => pack.trim())).size !== checks.length) {
      throw new Error('做法关卡或检查项无效');
    }
    phases.add(after.trim());
    return { ...gate, after_step: after, programmatic_checks: checks, human_confirm: human };
  });
}

export function upsertUnifiedMethod(
  request: UpsertUnifiedMethodRequest,
): Promise<UnifiedMethod> {
  return invokeKernel<UnifiedMethod>('upsert_unified_method', { request }, () => {
    const id = request.id?.trim() || `method-${crypto.randomUUID().replaceAll('-', '')}`;
    const title = request.title.trim();
    const scope = request.scope.trim();
    if (!title || !scope) throw new Error('做法名称或适用范围无效');
    const prev = previewMethodHistory(id);
    const prevVersionObj =
      prev?.versions.find((v) => v.version === prev.active_version)
      ?? prev?.versions[prev.versions.length - 1];
    const nextVersion = (prev?.versions.reduce((max, v) => Math.max(max, v.version), prev.active_version) ?? 0) + 1;
    let nextRoleOverrides: RoleOverrideSpec[] = [];
    if (request.clear_role_overrides === true) {
      nextRoleOverrides = [];
    } else if (request.role_overrides !== undefined) {
      if (Array.isArray(request.role_overrides)) {
        nextRoleOverrides = request.role_overrides.map((entry) => ({ ...entry }));
      } else if (request.role_overrides && typeof request.role_overrides === 'object') {
        nextRoleOverrides = Object.entries(request.role_overrides).map(([roleId, entry]) => ({
          ...entry,
          role_id: entry.role_id ?? roleId,
        }));
      }
    } else if (prevVersionObj?.role_overrides?.length) {
      nextRoleOverrides = prevVersionObj.role_overrides.map((entry) => ({ ...entry }));
    }
    const versionObj = {
      version: nextVersion,
      id, title, scope, summary: request.summary ?? '',
      steps: previewSteps(request.steps_json),
      role_overrides: nextRoleOverrides,
      gates: previewGates(request.gates_json ?? []),
    };
    const next: UnifiedMethod = {
      id,
      scope: scope as UnifiedMethod['scope'],
      title,
      active_version: nextVersion,
      canary: null,
      pending_change: prev?.pending_change ?? null,
      versions: [...(prev?.versions ?? []), versionObj],
    };
    savedMethods.set(id, structuredClone(next));
    archivedMethods.delete(id);
    return next;
  });
}

export function deleteUnifiedMethod(methodId: string): Promise<void> {
  return invokeKernel<void>('delete_unified_method', { methodId }, () => {
    const id = methodId.trim();
    if (!previewMethodHistory(id)) throw new Error(`SOP ${id} not found`);
    archivedMethods.add(id);
  });
}

export function getProjectMethodBinding(
  workspaceId: string,
): Promise<ProjectMethodBinding> {
  return invokeKernel<ProjectMethodBinding>(
    'get_project_method_binding',
    { workspaceId },
    async () => {
      const id = workspaceId.trim();
      await previewWorkspaceStudio(id);
      return structuredClone(previewPlatform.projectBindings.get(id) ?? {
        workspace_id: id,
        method_id: null,
        method_version: null,
        active_phase: null,
        updated_at_ms: 0,
      });
    },
  );
}

export function bindProjectMethod(
  workspaceId: string,
  methodId: string | null,
): Promise<ProjectMethodBinding> {
  return invokeKernel<ProjectMethodBinding>(
    'bind_project_method',
    { workspaceId, methodId },
    async () => {
      const wid = workspaceId.trim();
      const studio = await previewWorkspaceStudio(wid);
      const id = methodId?.trim() || null;
      const method = id && !archivedMethods.has(id) ? previewMethodHistory(id) : undefined;
      if (id && !method) throw new Error(`SOP ${id} not found`);
      if (method && ![studio, 'general'].includes(method.scope)) {
        throw new Error('做法与工作区所属模块不匹配');
      }
      const first = method?.versions.find((v) => v.version === method.active_version)?.steps[0];
      const phase = typeof first === 'string' ? first : first?.id ??
        (first && 'step_id' in first && typeof first.step_id === 'string' ? first.step_id : null);
      if (method && !phase) throw new Error('做法缺少初始步骤');
      const binding: ProjectMethodBinding = {
        workspace_id: wid,
        method_id: id,
        method_version: method?.active_version ?? null,
        active_phase: phase ?? null,
        updated_at_ms: Date.now(),
      };
      previewPlatform.projectBindings.set(wid, { ...binding });
      return binding;
    },
  );
}

export function getExecutionGuardrails(): Promise<ExecutionGuardrails> {
  return invokeKernel<ExecutionGuardrails>(
    'get_execution_guardrails',
    {},
    () => ({ ...previewPlatform.guardrails }),
  );
}

export function updateExecutionGuardrails(
  guardrails: ExecutionGuardrails,
): Promise<ExecutionGuardrails> {
  return invokeKernel<ExecutionGuardrails>(
    'update_execution_guardrails',
    { guardrails },
    () => {
      if (!Number.isInteger(guardrails.timeout_seconds) || guardrails.timeout_seconds < 30 || guardrails.timeout_seconds > 7200) {
        throw new Error('超时秒数必须在 30 到 7200 之间');
      }
      if (guardrails.updated_at_ms !== previewPlatform.guardrails.updated_at_ms) throw new Error('执行护栏已更新，请刷新后再保存');
      previewPlatform.guardrails = {
        ...guardrails,
        updated_at_ms: Math.max(Date.now(), guardrails.updated_at_ms + 1),
      };
      return { ...previewPlatform.guardrails };
    },
  );
}

/* ---------- Group C: In-Thread Browser Collaboration ---------- */

function previewBrowserSession(threadId: string): BrowserSessionSnapshot {
  const session = previewPlatform.browserSessions.get(threadId.trim());
  if (!session) throw new Error(`Browser session for ${threadId} not found`);
  return session;
}

function openPreviewBrowser(threadId: string): BrowserSessionSnapshot {
  const id = threadId.trim();
  if (!id || previewPlatform.cleanupDeletedIds.has(id)) throw new Error(`Thread ${id} not found`);
  if (previewPlatform.guardrails.browser_policy === 'off') throw new Error('执行护栏已关闭浏览器');
  return previewPlatform.browserSessions.get(id) ?? {
    session_id: `bs_${crypto.randomUUID()}`, thread_id: id, mode: 'agent', url: 'about:blank',
    title: '', loading: false, visible: true, interactive: true, handoff_reason: null,
    frame_data_url: null, frame_width: 1280, frame_height: 800, cursor: null,
    pending_approval: null, updated_at_ms: Date.now(),
  };
}

function savePreviewBrowser(session: BrowserSessionSnapshot): BrowserSessionSnapshot {
  previewPlatform.browserSessions.set(session.thread_id, session);
  return structuredClone(session);
}

export function getBrowserSession(
  threadId: string,
): Promise<BrowserSessionSnapshot | null> {
  return invokeKernel<BrowserSessionSnapshot | null>(
    'get_browser_session',
    { threadId },
    () => structuredClone(previewPlatform.browserSessions.get(threadId.trim()) ?? null),
  );
}

export function browserNavigate(
  threadId: string,
  url: string,
): Promise<BrowserSessionSnapshot> {
  return invokeKernel<BrowserSessionSnapshot>(
    'browser_navigate',
    { threadId, url },
    () => {
      const prev = openPreviewBrowser(threadId);
      const target = url.trim();
      if (!target) throw new Error('目标网址不能为空');
      return savePreviewBrowser({
        ...prev, url: target, title: target, loading: false, visible: true,
        ...(prev.url !== target && { pending_approval: null, frame_data_url: null, cursor: null }),
        updated_at_ms: Date.now(),
      });
    },
  );
}

export function browserTakeover(
  threadId: string,
  reason?: string,
): Promise<BrowserSessionSnapshot> {
  return invokeKernel<BrowserSessionSnapshot>(
    'browser_takeover',
    { threadId, reason: reason ?? null },
    () => {
      const prev = openPreviewBrowser(threadId);
      return savePreviewBrowser({
        ...prev, mode: 'human_takeover', title: prev.title || '人工接管',
        visible: true, interactive: true, handoff_reason: reason ?? prev.handoff_reason,
        updated_at_ms: Date.now(),
      });
    },
  );
}

export function browserResume(threadId: string): Promise<BrowserSessionSnapshot> {
  return invokeKernel<BrowserSessionSnapshot>('browser_resume', { threadId }, () => {
    return savePreviewBrowser({
      ...previewBrowserSession(threadId), mode: 'agent', interactive: false, handoff_reason: null,
      updated_at_ms: Date.now(),
    });
  });
}

export function browserCaptureToThread(threadId: string): Promise<BrowserCaptureResult> {
  return invokeKernel<BrowserCaptureResult>(
    'browser_capture_to_thread',
    { threadId },
    () => {
      const prev = previewBrowserSession(threadId);
      if (!prev.frame_data_url?.trim()) throw new Error('浏览器尚无可截取的画面');
      return {
        summary: `网页画面（${prev.url}，${prev.frame_width}×${prev.frame_height}）`,
        image_path: `preview://browser/${threadId}/${Date.now()}.png`,
        url: prev.url,
        width: prev.frame_width,
        height: prev.frame_height,
      };
    },
  );
}

export function resolveBrowserApproval(
  threadId: string,
  approvalId: string,
  allow: boolean,
): Promise<BrowserSessionSnapshot> {
  return invokeKernel<BrowserSessionSnapshot>(
    'resolve_browser_approval',
    { threadId, approvalId, allow },
    () => {
      const prev = previewBrowserSession(threadId);
      if (!approvalId.trim() || prev.pending_approval?.approval_id !== approvalId.trim()) {
        throw new Error('审批标识与当前挂起请求不匹配');
      }
      return savePreviewBrowser({
        ...prev, mode: allow ? 'agent' : 'paused_handoff',
        handoff_reason: allow ? null : '已拒绝本次网页访问，等待下一步指示',
        pending_approval: null,
        updated_at_ms: Date.now(),
      });
    },
  );
}

/* ---------- Group D: History Cleanup & Quota Cycle Drill ---------- */

let readSuppliedCleanupRows: (() => CleanupCandidateView[]) | undefined;
const previewStartedAt = Date.now();

function cleanupCatalog(seed: Awaited<ReturnType<typeof loadShellTelemetrySeed>>, suppliedCleanupRows: CleanupCandidateView[]) {
  const rows = new Map(suppliedCleanupRows.map((row) => [row.thread_id, { ...row }]));
  for (const thread of seed.threads) {
    if (thread.archived) {
      rows.delete(thread.id);
      continue;
    }
    const calls = seed.llmCalls.filter((call) => call.thread_id === thread.id);
    const media = seed.mediaJobs.filter((job) => job.thread_id === thread.id);
    const supplied = rows.get(thread.id);
    rows.set(thread.id, {
      thread_id: thread.id, workspace_id: thread.workspace_id, studio_id: thread.studio_id,
      title: thread.title, status: thread.status,
      updated_at_ms: previewStartedAt + (thread.offsetMinutes ?? 0) * 60_000,
      total_tokens: calls.reduce((sum, c) => sum + c.input_tokens + c.output_tokens + c.cache_read_tokens, 0),
      cost_usd: [...calls, ...media].reduce((sum, entry) => sum + (entry.cost_usd ?? 0), 0),
      is_active: !!supplied && (supplied.is_active || supplied.status === 'running' || supplied.status === 'blocked'),
    });
  }
  const pending = new Set(
    getPreviewSession()
      .attentions(false)
      .map((item) => item.thread_id)
      .filter((id): id is string => Boolean(id)),
  );
  for (const [id, row] of rows) {
    if (previewPlatform.cleanupDeletedIds.has(id)) rows.delete(id);
    else row.is_active ||= row.status === 'running' || row.status === 'blocked' || pending.has(id)
      || previewPlatform.browserSessions.get(id)?.mode === 'human_takeover';
  }
  return rows;
}

export function listCleanupCandidates(
  fallback?: () => CleanupCandidateView[],
): Promise<CleanupCandidateView[]> {
  return invokeKernel<CleanupCandidateView[]>('list_cleanup_candidates', {}, async () => {
    const seed = await loadShellTelemetrySeed();
    if (fallback) readSuppliedCleanupRows = fallback;
    const supplied = readSuppliedCleanupRows?.() ?? [];
    const catalog = cleanupCatalog(seed, supplied);
    const requested = fallback && new Set(supplied.map((row) => row.thread_id));
    return [...catalog.values()].filter((row) => !requested || requested.has(row.thread_id))
      .sort((a, b) => b.updated_at_ms - a.updated_at_ms);
  });
}

export function executeSessionCleanup(
  request: ExecuteCleanupRequest,
): Promise<ExecuteCleanupResult> {
  return invokeKernel<ExecuteCleanupResult>(
    'execute_session_cleanup',
    { request },
    async () => {
      const seed = await loadShellTelemetrySeed();
      const rows = cleanupCatalog(seed, readSuppliedCleanupRows?.() ?? []);
      const skipped: string[] = [];
      let deleted = 0;
      for (const id of new Set(request.thread_ids)) {
        const row = rows.get(id);
        if (row?.is_active || previewPlatform.browserSessions.get(id)?.mode === 'human_takeover') {
          skipped.push(id);
          continue;
        }
        if (!row) continue;
        previewPlatform.cleanupDeletedIds.add(id);
        previewPlatform.browserSessions.delete(id);
        deleted++;
      }
      return {
        deleted_threads: deleted,
        preserved_ledger: request.preserve_ledger,
        skipped_active_ids: skipped,
        failed_cleanup_thread_ids: [],
        cleanup_errors: [],
      };
    },
  );
}

export function getQuotaCycleDrill(
  cycleId: string,
  fallback?: () => CycleDrillView | null,
): Promise<CycleDrillView | null> {
  return invokeKernel<CycleDrillView | null>(
    'get_quota_cycle_drill',
    { cycleId },
    () => (fallback ? fallback() : null),
  );
}
