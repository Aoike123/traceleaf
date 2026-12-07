export const JSONRPC_VERSION = '2.0' as const;

/** Version of the Rust bridge <-> one-shot Remotion runner contract. */
export const RENDER_PROTOCOL_VERSION = 1 as const;
export const DEFAULT_COMPOSITION_ID = 'Main';

// Preserve existing named bundles when the document label is a valid Remotion ID.
export function documentCompositionId(name?: string): string {
  return name && /^[a-zA-Z0-9\u4e00-\u9fff-]+$/.test(name) ? name : DEFAULT_COMPOSITION_ID;
}

export const RPC_ERR_PARSE = -32700;
export const RPC_ERR_INVALID_REQUEST = -32600;
export const RPC_ERR_METHOD_NOT_FOUND = -32601;
export const RPC_ERR_INVALID_PARAMS = -32602;
export const RPC_ERR_INTERNAL = -32603;

export const RENDER_ENCODINGS = {
  mp4: ['h264', 'h265'],
  mov: ['prores', 'h264'],
  webm: ['vp9', 'vp8'],
} as const;

export type RenderFormat = keyof typeof RENDER_ENCODINGS;
export type RenderCodec = (typeof RENDER_ENCODINGS)[RenderFormat][number];

export interface RenderOptions {
  width?: number;
  height?: number;
  fps?: number;
  format?: RenderFormat;
  codec?: RenderCodec;
}

export function readRenderOptions(
  raw: Partial<Record<keyof RenderOptions, unknown>>,
): RenderOptions {
  function dimension(key: 'width' | 'height') {
    const value = raw[key];
    if (value === undefined) return undefined;
    if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 16) {
      throw new Error(`expected integer >= 16 for \`${key}\``);
    }
    return value;
  }
  function member<T extends string>(key: 'format' | 'codec', allowed: readonly T[]) {
    if (raw[key] === undefined) return undefined;
    const value = allowed.find((entry) => entry === raw[key]);
    if (!value) throw new Error(`unsupported render ${key}: ${String(raw[key])}`);
    return value;
  }
  const fps = raw.fps;
  if (fps !== undefined && (typeof fps !== 'number' || !Number.isFinite(fps) || fps <= 0)) {
    throw new Error('expected positive number for `fps`');
  }
  return {
    width: dimension('width'),
    height: dimension('height'),
    fps,
    format: member('format', Object.keys(RENDER_ENCODINGS) as RenderFormat[]),
    codec: member('codec', Object.values(RENDER_ENCODINGS).flat()),
  };
}

export interface RenderJobSpec extends RenderOptions {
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

export interface RenderJobRecord extends RenderJobSpec {
  job_id: string;
  composition_id: string;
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
