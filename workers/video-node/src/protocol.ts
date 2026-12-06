export const JSONRPC_VERSION = '2.0' as const;

export const RPC_ERR_PARSE = -32700;
export const RPC_ERR_INVALID_REQUEST = -32600;
export const RPC_ERR_METHOD_NOT_FOUND = -32601;
export const RPC_ERR_INVALID_PARAMS = -32602;
export const RPC_ERR_INTERNAL = -32603;

export type JsonRpcId = string | number | null;

export interface JsonRpcRequest {
  jsonrpc: '2.0';
  id?: JsonRpcId;
  method: string;
  params?: Record<string, unknown>;
}

export interface JsonRpcErrorObject {
  code: number;
  message: string;
  data?: unknown;
}

export interface JsonRpcSuccess<T = unknown> {
  jsonrpc: '2.0';
  id: JsonRpcId;
  result: T;
}

export interface JsonRpcFailure {
  jsonrpc: '2.0';
  id: JsonRpcId;
  error: JsonRpcErrorObject;
}

export type JsonRpcResponse<T = unknown> = JsonRpcSuccess<T> | JsonRpcFailure;

export interface StudioManifest {
  id: 'video';
  label: string;
  icon: string;
  concurrency_mode: 'resource_lease';
  cost_unit_label: string;
}

export interface StudioSessionCtx {
  studio_id: string;
  workspace_id: string;
  root_path: string;
  thread_id: string;
  role_id: string;
  focus_json?: unknown;
}

export interface ToolDef {
  name: string;
  description: string;
  parameters_schema: Record<string, unknown>;
  is_write: boolean;
  is_concurrency_safe: boolean;
}

export interface ToolCall {
  call_id: string;
  name: string;
  arguments: Record<string, unknown>;
}

export interface ToolResult {
  ok: boolean;
  content: Array<Record<string, unknown>>;
  wrote_targets: string[];
}

export interface StudioContextBlock {
  guide: string;
  state: string;
  state_hash: string;
}

export interface DriverSummary {
  id: string;
  label: string;
  description?: string;
  categories: string[];
  supports: Record<string, string[]>;
  fields: Array<{
    key: string;
    label: string;
    type?: string;
    optional?: boolean;
  }>;
  default_models: Record<string, string[]>;
  supports_managed_voice: boolean;
  inline_assets: boolean;
}

export interface RenderJobSpec {
  job_id?: string;
  workspace_id: string;
  root_path: string;
  composition_id?: string;
  output_rel_path: string;
  deliverable_id?: string;
}

export type RenderJobStatus = 'queued' | 'running' | 'completed' | 'failed';

export interface RenderJobRecord {
  job_id: string;
  workspace_id: string;
  root_path: string;
  composition_id: string;
  output_rel_path: string;
  deliverable_id?: string;
  status: RenderJobStatus;
  created_at_ms: number;
  started_at_ms?: number;
  finished_at_ms?: number;
  error?: string;
  output_path?: string;
}

export interface RenderQueueStats {
  limit: number;
  active: number;
  queued: number;
  completed: number;
  failed: number;
  peak_active: number;
}

export type LegacyItemKind = 'asset' | 'method';

export interface LegacyAssetManifestEntry {
  id: string;
  kind: 'asset';
  label: string;
  description?: string;
  category: string;
  pack?: string;
  type?: string;
  tags?: string[];
  rel_path: string;
  payload_rel_path?: string;
  sha256: string;
  size_bytes: number;
  content?: unknown;
  metadata?: Record<string, unknown>;
}

export interface LegacySopMethodEntry {
  id: string;
  studio_id: 'video';
  title: string;
  version: number;
  method: Record<string, unknown>;
  gates: unknown;
  method_json: string;
  gates_json: string;
  source_rel_path: string;
  sha256: string;
}

export interface LegacyScannedAsset {
  id: string;
  kind: 'asset';
  relPath: string;
  label: string;
  category: string;
  sha256: string;
  sizeBytes: number;
  duplicateOf?: string;
  strippedMetadataKeys: string[];
  manifestEntry: LegacyAssetManifestEntry;
}

export interface LegacyScannedMethod {
  id: string;
  kind: 'method';
  relPath: string;
  title: string;
  sha256: string;
  sizeBytes: number;
  duplicateOf?: string;
  strippedMetadataKeys: string[];
  sopMethod: LegacySopMethodEntry;
}

export type LegacyScannedItem = LegacyScannedAsset | LegacyScannedMethod;

export interface LegacyLibraryScanResult {
  legacyRootDir: string;
  exists: boolean;
  assetsDirExists: boolean;
  methodsDirExists: boolean;
  dedupeByHash: boolean;
  totalScanned: number;
  uniqueCount: number;
  duplicatesSkipped: number;
  duplicateHashes: string[];
  assets: LegacyScannedAsset[];
  methods: LegacyScannedMethod[];
}

export interface LegacyImportItemResult {
  imported: boolean;
  skippedDuplicate: boolean;
  reason?: string;
  sha256: string;
  targetDir: string;
  targetPath: string;
  manifestPath: string;
  strippedMetadataKeys: string[];
  item: LegacyScannedItem;
}

export type QaProbeSource = 'ffprobe' | 'sidecar' | 'header_fallback' | 'missing';

export interface QaProbeMetrics {
  mediaPath: string;
  exists: boolean;
  sizeBytes: number;
  durationSec: number | null;
  width: number | null;
  height: number | null;
  fps: number | null;
  lufsIntegrated: number | null;
  peakDb: number | null;
  blackFrameRatio: number | null;
  subtitleCoverageRatio: number | null;
  resolutionOk: boolean;
  probeSource: QaProbeSource;
  warnings?: string[];
}
