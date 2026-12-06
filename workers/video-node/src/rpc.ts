import { PathGuardError, resolveSafeWorkspacePath } from './path-guard.ts';
import {
  JSONRPC_VERSION,
  RPC_ERR_INTERNAL,
  RPC_ERR_INVALID_PARAMS,
  RPC_ERR_INVALID_REQUEST,
  RPC_ERR_METHOD_NOT_FOUND,
  type JsonRpcId,
  type JsonRpcRequest,
  type JsonRpcResponse,
  type StudioManifest,
  type StudioSessionCtx,
  type ToolCall,
  type ToolDef,
  type ToolResult,
} from './protocol.ts';
import {
  RenderOutputConflictError,
  RenderQueue,
  type RenderJobExecutor,
} from './render-queue.ts';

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
  renderExecutor?: RenderJobExecutor;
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
  {
    name: 'vw_export_render',
    description:
      'Enqueue a bounded Remotion render job on the isolated RenderQueue (clamped concurrency 1..=2).',
    parameters_schema: {
      type: 'object',
      properties: {
        composition_id: { type: 'string' },
        output_rel_path: { type: 'string' },
        deliverable_id: { type: 'string' },
        job_id: { type: 'string' },
        wait: { type: 'boolean' },
      },
      required: ['output_rel_path'],
      additionalProperties: false,
    },
    is_write: true,
    is_concurrency_safe: false,
  },
];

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
  if (typeof args.node === 'string' && args.node) {
    return [`video:node:${args.node}`];
  }
  if (tool === 'vw_export_render' || tool === 'vw_render_export') {
    const out = typeof args.output_rel_path === 'string' ? args.output_rel_path : '';
    return out ? [`video:export:${out}`] : [];
  }
  return [];
}

export function createWorkerDispatcher(options: WorkerDispatcherOptions = {}) {
  const queue = new RenderQueue(options.renderLimit ?? 2, options.renderExecutor);

  async function dispatchMethod(method: string, params: Record<string, unknown>): Promise<unknown> {
    switch (method) {
      case 'worker/health': {
        return {
          ok: true,
          worker: '@meridian/video-node',
          version: '0.1.0',
          node: process.version,
          driver_ids: [],
          render: queue.stats(),
        };
      }

      case 'studio/manifest': {
        return MANIFEST;
      }

      case 'studio/list_tools': {
        return TOOLS;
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
        for (const target of params.targets) {
          if (typeof target !== 'string') {
            issues.push('non-string target entry');
            continue;
          }
          try {
            resolveSafeWorkspacePath(rootPath, target, {
              allowRoot: false,
              allowSymlinkLeaf: false,
            });
          } catch (err) {
            issues.push(err instanceof Error ? err.message : String(err));
          }
        }
        return issues;
      }

      case 'studio/call_tool': {
        const ctx = asRecord(params.ctx, 'ctx') as unknown as StudioSessionCtx;
        const call = asRecord(params.call, 'call') as unknown as ToolCall;
        const toolName = asString(call.name, 'call.name');
        const rootPath = asString(ctx.root_path, 'ctx.root_path');
        const args = (
          call.arguments && typeof call.arguments === 'object' ? call.arguments : {}
        ) as Record<string, unknown>;

        let resultPayload: Record<string, unknown>;
        let wroteTargets: string[] = [];
        let ok = true;

        switch (toolName) {
          case 'vw_export_status': {
            const jobId = typeof args.job_id === 'string' ? args.job_id : undefined;
            resultPayload = jobId
              ? { job: queue.get(jobId) ?? null, stats: queue.stats() }
              : { jobs: queue.list(), stats: queue.stats() };
            break;
          }
          case 'vw_export_render':
          case 'vw_render_export': {
            const outputRelPath = asString(args.output_rel_path, 'output_rel_path');
            const { relPath } = resolveSafeWorkspacePath(rootPath, outputRelPath, {
              allowRoot: false,
              allowSymlinkLeaf: false,
            });
            const { record, completion } = queue.enqueue({
              job_id: typeof args.job_id === 'string' ? args.job_id : undefined,
              workspace_id:
                typeof ctx.workspace_id === 'string' && ctx.workspace_id
                  ? ctx.workspace_id
                  : 'ws_default',
              root_path: rootPath,
              composition_id:
                typeof args.composition_id === 'string' ? args.composition_id : undefined,
              output_rel_path: relPath,
              deliverable_id:
                typeof args.deliverable_id === 'string' ? args.deliverable_id : undefined,
            });
            if (args.wait === true) {
              const finalJob = await completion;
              ok = finalJob.status === 'completed';
              resultPayload = { job: finalJob, stats: queue.stats() };
              wroteTargets = ok ? [relPath] : [];
            } else {
              resultPayload = { job: record, stats: queue.stats() };
              wroteTargets = [relPath];
            }
            break;
          }
          default:
            throw new RpcError(RPC_ERR_INVALID_PARAMS, `unknown video tool: ${toolName}`);
        }

        const res: ToolResult = {
          ok,
          content: [resultPayload],
          wrote_targets: wroteTargets,
        };
        return res;
      }

      case 'render/enqueue': {
        const workspaceId = asString(params.workspace_id, 'workspace_id');
        const rootPath = asString(params.root_path, 'root_path');
        const outputRelPath = asString(params.output_rel_path, 'output_rel_path');
        const { relPath } = resolveSafeWorkspacePath(rootPath, outputRelPath, {
          allowRoot: false,
          allowSymlinkLeaf: false,
        });
        const { record } = queue.enqueue({
          job_id: typeof params.job_id === 'string' ? params.job_id : undefined,
          workspace_id: workspaceId,
          root_path: rootPath,
          composition_id:
            typeof params.composition_id === 'string' ? params.composition_id : undefined,
          output_rel_path: relPath,
          deliverable_id:
            typeof params.deliverable_id === 'string' ? params.deliverable_id : undefined,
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
      if (err instanceof PathGuardError || err instanceof RenderOutputConflictError) {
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
