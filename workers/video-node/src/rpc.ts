import { BUILTIN_DRIVERS } from '../drivers/index.ts';
import type { ProtocolDriver } from '../drivers/shared/types.ts';
import {
  JSONRPC_VERSION,
  RPC_ERR_INTERNAL,
  RPC_ERR_INVALID_PARAMS,
  RPC_ERR_INVALID_REQUEST,
  RPC_ERR_METHOD_NOT_FOUND,
  type DriverSummary,
  type JsonRpcId,
  type JsonRpcRequest,
  type JsonRpcResponse,
  type StudioContextBlock,
  type StudioManifest,
  type StudioSessionCtx,
  type ToolCall,
  type ToolDef,
  type ToolResult,
} from './protocol.ts';
import { assertPathWithinRoot, PathGuardError } from './path-guard.ts';
import { RenderQueue } from './render-queue.ts';
import {
  readCanvasSnapshot,
  scanLegacyVideoWorkbenchHome,
  scanVideoWorkspace,
} from './workspace-scanner.ts';

export class RpcError extends Error {
  readonly code: number;
  readonly data?: unknown;

  constructor(code: number, message: string, data?: unknown) {
    super(message);
    this.code = code;
    this.data = data;
  }
}

export interface WorkerDispatcherOptions {
  renderLimit?: number;
  legacyHome?: string;
}

const MANIFEST: StudioManifest = {
  id: 'video',
  label: 'Video Studio',
  icon: 'film',
  concurrency_mode: 'resource_lease',
  cost_unit_label: '成片导出',
};

const TOOLS: ToolDef[] = [
  {
    name: 'vw_drivers_list',
    description: 'List built-in media protocol drivers migrated into Meridian video-node.',
    parameters_schema: { type: 'object', properties: {}, additionalProperties: false },
    is_write: false,
    is_concurrency_safe: true,
  },
  {
    name: 'vw_workspace_scan',
    description: 'Read-only scan of the Video Studio workspace files and state hash.',
    parameters_schema: { type: 'object', properties: {}, additionalProperties: false },
    is_write: false,
    is_concurrency_safe: true,
  },
  {
    name: 'vw_canvas_read',
    description: 'Read canvas.json inside the Video Studio workspace if present.',
    parameters_schema: { type: 'object', properties: {}, additionalProperties: false },
    is_write: false,
    is_concurrency_safe: true,
  },
  {
    name: 'vw_legacy_scan',
    description: 'Read-only scan of ~/.video-workbench assets and methods for optional import.',
    parameters_schema: {
      type: 'object',
      properties: { home_dir: { type: 'string' } },
      additionalProperties: false,
    },
    is_write: false,
    is_concurrency_safe: true,
  },
  {
    name: 'vw_export_status',
    description: 'Inspect isolated Remotion render queue stats or a specific job status.',
    parameters_schema: {
      type: 'object',
      properties: { job_id: { type: 'string' } },
      additionalProperties: false,
    },
    is_write: false,
    is_concurrency_safe: true,
  },
];

function summarizeDriver(driver: ProtocolDriver): DriverSummary {
  const categories = driver.supports ? Object.keys(driver.supports) : [];
  const defaultModels: Record<string, string[]> = {};
  if (driver.models) {
    for (const [cat, list] of Object.entries(driver.models)) {
      if (Array.isArray(list)) {
        defaultModels[cat] = list.map((m) => m.id);
      }
    }
  }
  return {
    id: driver.id,
    label: driver.label,
    description: driver.description,
    categories,
    supports: driver.supports ?? {},
    fields: (driver.fields ?? []).map((f) => ({
      key: f.key,
      label: f.label,
      type: f.type,
      optional: f.optional,
    })),
    default_models: defaultModels,
    supports_managed_voice: Boolean(driver.supportsManagedVoice),
    inline_assets: Boolean(driver.inlineAssets),
  };
}

function asRecord(value: unknown, field: string): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new RpcError(RPC_ERR_INVALID_PARAMS, `expected object for \`${field}\``);
  }
  return value as Record<string, unknown>;
}

function asString(value: unknown, field: string): string {
  if (typeof value !== 'string' || value.trim().length === 0) {
    throw new RpcError(RPC_ERR_INVALID_PARAMS, `expected non-empty string for \`${field}\``);
  }
  return value;
}

export function resolveVideoLeaseKeys(tool: string, args: Record<string, unknown>): string[] {
  if (typeof args.node === 'string' && args.node.length > 0) {
    return [`video:node:${args.node}`];
  }
  if (tool === 'vw_node_write' || tool === 'vw_voice_update') {
    if (typeof args.path === 'string' && args.path.length > 0) {
      return [`video:file:${args.path}`];
    }
  }
  return [];
}

export function createWorkerDispatcher(options: WorkerDispatcherOptions = {}) {
  const queue = new RenderQueue(options.renderLimit ?? 2);
  const driverMap = new Map<string, ProtocolDriver>(BUILTIN_DRIVERS.map((d) => [d.id, d]));

  async function dispatchMethod(method: string, params: Record<string, unknown>): Promise<unknown> {
    switch (method) {
      case 'worker/health': {
        return {
          ok: true,
          worker: '@meridian/video-node',
          version: '0.1.0',
          node: process.version,
          driver_ids: BUILTIN_DRIVERS.map((d) => d.id),
          render: queue.stats(),
        };
      }

      case 'studio/manifest': {
        return MANIFEST;
      }

      case 'studio/list_tools': {
        return TOOLS;
      }

      case 'studio/call_tool': {
        const ctx = asRecord(params.ctx, 'ctx') as unknown as StudioSessionCtx;
        const call = asRecord(params.call, 'call') as unknown as ToolCall;
        const toolName = asString(call.name, 'call.name');
        const rootPath = asString(ctx.root_path, 'ctx.root_path');
        const args = (call.arguments && typeof call.arguments === 'object' ? call.arguments : {}) as Record<
          string,
          unknown
        >;

        let resultPayload: Record<string, unknown>;
        switch (toolName) {
          case 'vw_drivers_list':
            resultPayload = { drivers: BUILTIN_DRIVERS.map(summarizeDriver) };
            break;
          case 'vw_workspace_scan':
            resultPayload = { scan: scanVideoWorkspace(rootPath) };
            break;
          case 'vw_canvas_read':
            resultPayload = { snapshot: readCanvasSnapshot(rootPath) };
            break;
          case 'vw_legacy_scan': {
            const override = typeof args.home_dir === 'string' ? args.home_dir : options.legacyHome;
            resultPayload = { legacy: scanLegacyVideoWorkbenchHome(override) };
            break;
          }
          case 'vw_export_status': {
            const jobId = typeof args.job_id === 'string' ? args.job_id : undefined;
            resultPayload = jobId
              ? { job: queue.get(jobId) ?? null, stats: queue.stats() }
              : { jobs: queue.list(), stats: queue.stats() };
            break;
          }
          default:
            throw new RpcError(RPC_ERR_INVALID_PARAMS, `unknown video tool: ${toolName}`);
        }

        const res: ToolResult = {
          ok: true,
          content: [resultPayload],
          wrote_targets: [],
        };
        return res;
      }

      case 'studio/render_context': {
        const ctx = asRecord(params.ctx, 'ctx') as unknown as StudioSessionCtx;
        const rootPath = asString(ctx.root_path, 'ctx.root_path');
        const scan = scanVideoWorkspace(rootPath);
        const block: StudioContextBlock = {
          guide: 'Video Studio: pure project files only; coordinate node edits via ResourceLease.',
          state: `workspace=${scan.root_path} files=${scan.total_files} has_canvas=${scan.has_canvas}`,
          state_hash: scan.state_hash,
        };
        return block;
      }

      case 'studio/resolve_lease_keys': {
        const tool = asString(params.tool, 'tool');
        const args = asRecord(params.args ?? {}, 'args');
        return resolveVideoLeaseKeys(tool, args);
      }

      case 'studio/verify_edits': {
        const ctx = asRecord(params.ctx, 'ctx') as unknown as StudioSessionCtx;
        const rootPath = asString(ctx.root_path, 'ctx.root_path');
        if (!Array.isArray(params.targets)) {
          throw new RpcError(RPC_ERR_INVALID_PARAMS, 'expected array for `targets`');
        }
        const issues: string[] = [];
        for (const t of params.targets) {
          if (typeof t !== 'string') {
            issues.push('non-string target entry');
            continue;
          }
          try {
            assertPathWithinRoot(rootPath, t);
          } catch (err) {
            issues.push(err instanceof Error ? err.message : String(err));
          }
        }
        return issues;
      }

      case 'drivers/list': {
        return BUILTIN_DRIVERS.map(summarizeDriver);
      }

      case 'drivers/describe': {
        const id = asString(params.id ?? params.kind, 'id');
        const driver = driverMap.get(id);
        if (!driver) {
          throw new RpcError(RPC_ERR_INVALID_PARAMS, `unknown driver: ${id}`);
        }
        return {
          ...summarizeDriver(driver),
          modes: driver.modes ?? {},
          extras: driver.extras ?? [],
          asset_transport: driver.assetTransport ?? null,
          owns_parameter_policy: Boolean(driver.ownsParameterPolicy),
          options_doc: driver.optionsDoc ?? {},
          provider_options_schema: driver.providerOptionsSchema ?? null,
        };
      }

      case 'legacy/scan_home': {
        const homeDir = typeof params.home_dir === 'string' ? params.home_dir : options.legacyHome;
        return scanLegacyVideoWorkbenchHome(homeDir);
      }

      case 'render/enqueue': {
        const workspaceId = asString(params.workspace_id, 'workspace_id');
        const rootPath = asString(params.root_path, 'root_path');
        const outputRelPath = asString(params.output_rel_path, 'output_rel_path');
        const { record } = queue.enqueue({
          job_id: typeof params.job_id === 'string' ? params.job_id : undefined,
          workspace_id: workspaceId,
          root_path: rootPath,
          composition_id: typeof params.composition_id === 'string' ? params.composition_id : undefined,
          output_rel_path: outputRelPath,
          deliverable_id: typeof params.deliverable_id === 'string' ? params.deliverable_id : undefined,
        });
        return { job: record, stats: queue.stats() };
      }

      case 'render/status': {
        const jobId = typeof params.job_id === 'string' ? params.job_id : undefined;
        return {
          job: jobId ? queue.get(jobId) ?? null : undefined,
          jobs: jobId ? undefined : queue.list(),
          stats: queue.stats(),
        };
      }

      default:
        throw new RpcError(RPC_ERR_METHOD_NOT_FOUND, `method not found: ${method}`);
    }
  }

  async function handleRequest(raw: unknown): Promise<JsonRpcResponse> {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
      return {
        jsonrpc: JSONRPC_VERSION,
        id: null,
        error: { code: RPC_ERR_INVALID_REQUEST, message: 'request must be a JSON object' },
      };
    }

    const req = raw as Partial<JsonRpcRequest>;
    const id: JsonRpcId =
      typeof req.id === 'string' || typeof req.id === 'number' || req.id === null ? req.id : null;

    if (req.jsonrpc !== JSONRPC_VERSION || typeof req.method !== 'string' || req.method.length === 0) {
      return {
        jsonrpc: JSONRPC_VERSION,
        id,
        error: { code: RPC_ERR_INVALID_REQUEST, message: 'invalid JSON-RPC 2.0 request envelope' },
      };
    }

    const params =
      req.params && typeof req.params === 'object' && !Array.isArray(req.params)
        ? req.params
        : {};

    try {
      const result = await dispatchMethod(req.method, params);
      return { jsonrpc: JSONRPC_VERSION, id, result };
    } catch (err) {
      if (err instanceof RpcError) {
        return {
          jsonrpc: JSONRPC_VERSION,
          id,
          error: { code: err.code, message: err.message, data: err.data },
        };
      }
      if (err instanceof PathGuardError) {
        return {
          jsonrpc: JSONRPC_VERSION,
          id,
          error: { code: RPC_ERR_INVALID_PARAMS, message: err.message },
        };
      }
      return {
        jsonrpc: JSONRPC_VERSION,
        id,
        error: {
          code: RPC_ERR_INTERNAL,
          message: err instanceof Error ? err.message : String(err),
        },
      };
    }
  }

  return {
    handleRequest,
    queue,
  };
}
