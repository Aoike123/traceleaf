export const JSONRPC_VERSION = '2.0' as const;

/** Version of the Rust bridge <-> one-shot Remotion runner contract. */
export const RENDER_PROTOCOL_VERSION = 1 as const;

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

export interface RenderJobSpec {
  job_id?: string;
  workspace_id: string;
  root_path: string;
  composition_id?: string;
  output_rel_path: string;
  deliverable_id?: string;
  /**
   * Host-owned staging file. When present the executor renders there and the
   * Rust bridge publishes it to `output_rel_path` atomically.
   */
  staging_output_path?: string;
}

export type RenderJobStatus = 'queued' | 'running' | 'completed' | 'failed' | 'cancelled';

export interface RenderJobRecord {
  job_id: string;
  workspace_id: string;
  root_path: string;
  composition_id: string;
  output_rel_path: string;
  deliverable_id?: string;
  /** Host-owned staging file consumed by the one-shot runner. */
  staging_output_path?: string;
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
