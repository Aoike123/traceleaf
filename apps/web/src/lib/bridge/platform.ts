/**
 * Kernel IPC wrappers:
 * - Global AssetHub (`list_global_assets`, `upsert_global_asset`, `trash/restore`, `apply_asset_to_project`)
 * - Workshop Method CRUD, Project Method Binding & Execution Guardrails
 * - In-Thread Browser Collaboration Session (`get_browser_session`, `navigate/takeover/resume/capture/approval`)
 * - Session Cleanup (`list_cleanup_candidates`, `execute_session_cleanup`) & Quota Cycle Drill (`get_quota_cycle_drill`)
 */
import type { BrowserCaptureResult, RoleOverrideSpec, StudioId, UnifiedMethod } from '../../contracts/os.ts';
import { invokeKernel } from './core.ts';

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

/* ---------- Group A: Global AssetHub ---------- */

export function listGlobalAssets<Metadata extends AssetMetadata = Record<string, unknown>>(
  query?: ListGlobalAssetsQuery,
): Promise<GlobalAssetRecord<Metadata>[]>;
export function listGlobalAssets(
  query?: ListGlobalAssetsQuery,
): Promise<GlobalAssetRecord<AssetMetadata>[]> {
  return invokeKernel<GlobalAssetRecord<AssetMetadata>[]>('list_global_assets', { query: query ?? null });
}

export function upsertGlobalAsset<Metadata extends AssetMetadata = Record<string, unknown>>(
  request: UpsertGlobalAssetRequest<Metadata>,
): Promise<GlobalAssetRecord<NonNullable<Metadata> | Record<string, unknown>>> {
  return invokeKernel('upsert_global_asset', { request });
}

export function trashGlobalAsset(assetId: string, permanent = false): Promise<void> {
  return invokeKernel<void>('trash_global_asset', { assetId, permanent });
}

export function restoreGlobalAsset<Metadata extends AssetMetadata = Record<string, unknown>>(
  assetId: string,
): Promise<GlobalAssetRecord<Metadata>>;
export function restoreGlobalAsset(assetId: string): Promise<GlobalAssetRecord<AssetMetadata>> {
  return invokeKernel('restore_global_asset', { assetId });
}

export function applyAssetToProject(
  assetId: string,
  workspaceId: string,
): Promise<ApplyAssetResult> {
  return invokeKernel<ApplyAssetResult>('apply_asset_to_project', { assetId, workspaceId });
}

export function upsertUnifiedMethod(
  request: UpsertUnifiedMethodRequest,
): Promise<UnifiedMethod> {
  return invokeKernel<UnifiedMethod>('upsert_unified_method', { request });
}

export function deleteUnifiedMethod(methodId: string): Promise<void> {
  return invokeKernel<void>('delete_unified_method', { methodId });
}

export function getProjectMethodBinding(
  workspaceId: string,
): Promise<ProjectMethodBinding> {
  return invokeKernel<ProjectMethodBinding>('get_project_method_binding', { workspaceId });
}

export function bindProjectMethod(
  workspaceId: string,
  methodId: string | null,
): Promise<ProjectMethodBinding> {
  return invokeKernel<ProjectMethodBinding>('bind_project_method', { workspaceId, methodId });
}

export function getExecutionGuardrails(): Promise<ExecutionGuardrails> {
  return invokeKernel<ExecutionGuardrails>('get_execution_guardrails', {});
}

export function updateExecutionGuardrails(
  guardrails: ExecutionGuardrails,
): Promise<ExecutionGuardrails> {
  return invokeKernel<ExecutionGuardrails>('update_execution_guardrails', { guardrails });
}

export function getBrowserSession(
  threadId: string,
): Promise<BrowserSessionSnapshot | null> {
  return invokeKernel<BrowserSessionSnapshot | null>('get_browser_session', { threadId });
}

export function browserNavigate(
  threadId: string,
  url: string,
): Promise<BrowserSessionSnapshot> {
  return invokeKernel<BrowserSessionSnapshot>('browser_navigate', { threadId, url });
}

export function browserTakeover(
  threadId: string,
  reason?: string,
): Promise<BrowserSessionSnapshot> {
  return invokeKernel<BrowserSessionSnapshot>('browser_takeover', { threadId, reason: reason ?? null });
}

export function browserResume(threadId: string): Promise<BrowserSessionSnapshot> {
  return invokeKernel<BrowserSessionSnapshot>('browser_resume', { threadId });
}

export function browserCaptureToThread(threadId: string): Promise<BrowserCaptureResult> {
  return invokeKernel<BrowserCaptureResult>('browser_capture_to_thread', { threadId });
}

export function resolveBrowserApproval(
  threadId: string,
  approvalId: string,
  allow: boolean,
): Promise<BrowserSessionSnapshot> {
  return invokeKernel<BrowserSessionSnapshot>('resolve_browser_approval', { threadId, approvalId, allow });
}

export function listCleanupCandidates(): Promise<CleanupCandidateView[]> {
  return invokeKernel<CleanupCandidateView[]>('list_cleanup_candidates', {});
}

export function executeSessionCleanup(
  request: ExecuteCleanupRequest,
): Promise<ExecuteCleanupResult> {
  return invokeKernel<ExecuteCleanupResult>('execute_session_cleanup', { request });
}

export function getQuotaCycleDrill(cycleId: string): Promise<CycleDrillView | null> {
  return invokeKernel<CycleDrillView | null>('get_quota_cycle_drill', { cycleId });
}
