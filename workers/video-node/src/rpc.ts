import fs from 'node:fs';
import path from 'node:path';
import { BUILTIN_DRIVERS } from '../drivers/index.ts';
import type { ProtocolDriver } from '../drivers/shared/types.ts';
import { editVoice, timing, validateVoice, type VoiceDocument } from '../nodes/voice/shared/voice.ts';
import { loadTypes } from './host/packages/nodepacks.ts';
import { hashOf } from './host/project/storage/fsops.ts';
import { atomicWrite, withTargetFileLock } from './host/project/storage/store.ts';
import { voiceHash } from './host/project/storage/voice-revision.ts';
import { resolveType, type NodeTypeDef } from './host/shared/nodetypes.ts';
import { importLegacyItem, scanLegacyLibrary } from './legacy-importer.ts';
import {
  isSameResolvedPath,
  PathGuardError,
  resolveCanonicalPath,
  resolveSafeWorkspacePath,
} from './path-guard.ts';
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
  type LegacyImportItemResult,
  type LegacyLibraryScanResult,
  type QaProbeMetrics,
  type StudioContextBlock,
  type StudioManifest,
  type StudioSessionCtx,
  type ToolCall,
  type ToolDef,
  type ToolResult,
} from './protocol.ts';
import { probeQaMetrics, type ProbeCommandRunner } from './qa-probe.ts';
import {
  RenderOutputConflictError,
  RenderQueue,
  type RenderJobExecutor,
} from './render-queue.ts';
import {
  readCanvasSnapshot,
  scanLegacyVideoWorkbenchHome,
  scanVideoWorkspace,
} from './workspace-scanner.ts';

const MAX_NODE_READ_BYTES = 4 * 1024 * 1024;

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
  renderExecutor?: RenderJobExecutor;
  qaProbeRunner?: ProbeCommandRunner;
  dataDir?: string;
  projectRootDir?: string;
  rootPath?: string;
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
  {
    name: 'vw_node_read',
    description:
      'Read an editable or text project file inside the workspace with SHA1 hash, mtime, and resolved node type.',
    parameters_schema: {
      type: 'object',
      properties: {
        path: { type: 'string' },
        start: { type: 'integer', minimum: 1 },
        end: { type: 'integer', minimum: 1 },
      },
      required: ['path'],
      additionalProperties: false,
    },
    is_write: false,
    is_concurrency_safe: true,
  },
  {
    name: 'vw_node_write',
    description:
      'Create or update an editable project node file atomically with optional SHA1 expected_hash / base_mtime concurrency check.',
    parameters_schema: {
      type: 'object',
      properties: {
        path: { type: 'string' },
        text: { type: 'string' },
        patch: {
          type: 'array',
          items: {
            type: 'object',
            properties: {
              oldText: { type: 'string' },
              newText: { type: 'string' },
            },
            required: ['oldText', 'newText'],
            additionalProperties: false,
          },
        },
        expected_hash: { type: 'string' },
        base_mtime: { type: 'number' },
        revision: { type: 'string' },
        create_if_missing: { type: 'boolean' },
      },
      required: ['path'],
      additionalProperties: false,
    },
    is_write: true,
    is_concurrency_safe: false,
  },
  {
    name: 'vw_voice_update',
    description:
      'Create or update a *.voice.json voice script document using migrated voice validation and revision hashing.',
    parameters_schema: {
      type: 'object',
      properties: {
        path: { type: 'string' },
        text: { type: 'string' },
        expected_hash: { type: 'string' },
        base_mtime: { type: 'number' },
        revision: { type: 'string' },
        create_if_missing: { type: 'boolean' },
        patch: {
          oneOf: [
            {
              type: 'object',
              properties: {
                title: { type: 'string' },
                voice: { type: ['string', 'null'] },
                sentences: {
                  type: 'array',
                  items: {
                    type: 'object',
                    properties: {
                      id: { type: 'string' },
                      text: { type: 'string' },
                      voice: { type: 'string' },
                      gapAfter: { type: 'number' },
                    },
                    required: ['id', 'text'],
                    additionalProperties: false,
                  },
                },
              },
              additionalProperties: false,
            },
            {
              type: 'array',
              items: {
                type: 'object',
                properties: {
                  oldText: { type: 'string' },
                  newText: { type: 'string' },
                },
                required: ['oldText', 'newText'],
                additionalProperties: false,
              },
            },
          ],
        },
      },
      required: ['path'],
      additionalProperties: false,
    },
    is_write: true,
    is_concurrency_safe: false,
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
  {
    name: 'vw_scan_legacy_library',
    description:
      'Strictly read-only scan of ~/.video-workbench/assets and methods with SHA-256 deduplication and DSH metadata stripping.',
    parameters_schema: {
      type: 'object',
      properties: {
        legacy_root_dir: { type: 'string' },
        legacyRootDir: { type: 'string' },
        home_dir: { type: 'string' },
        dedupe_by_hash: { type: 'boolean' },
        dedupeByHash: { type: 'boolean' },
      },
      additionalProperties: false,
    },
    is_write: false,
    is_concurrency_safe: true,
  },
  {
    name: 'vw_import_legacy_item',
    description:
      'Safely copy a validated, metadata-stripped legacy asset or method into Meridian dedicated import storage (never inside project directories), skipping SHA-256 duplicates.',
    parameters_schema: {
      type: 'object',
      properties: {
        legacy_root_dir: { type: 'string' },
        legacyRootDir: { type: 'string' },
        home_dir: { type: 'string' },
        item_id: { type: 'string' },
        itemId: { type: 'string' },
        rel_path: { type: 'string' },
        relPath: { type: 'string' },
        sha256: { type: 'string' },
        target_dir: { type: 'string' },
        targetDir: { type: 'string' },
        project_root_dir: { type: 'string' },
        projectRootDir: { type: 'string' },
        dedupe_by_hash: { type: 'boolean' },
        dedupeByHash: { type: 'boolean' },
      },
      additionalProperties: false,
    },
    is_write: true,
    is_concurrency_safe: false,
  },
  {
    name: 'vw_probe_qa_metrics',
    description:
      'Probe rendered or source media file for Auto-QA metrics (duration, resolution, fps, loudness, black frames, subtitle coverage) with offline fallback.',
    parameters_schema: {
      type: 'object',
      properties: {
        media_path: { type: 'string' },
        mediaPath: { type: 'string' },
        root_path: { type: 'string' },
        rootPath: { type: 'string' },
        min_width: { type: 'number' },
        minWidth: { type: 'number' },
        min_height: { type: 'number' },
        minHeight: { type: 'number' },
        expected_width: { type: 'number' },
        expectedWidth: { type: 'number' },
        expected_height: { type: 'number' },
        expectedHeight: { type: 'number' },
        sidecar_path: { type: 'string' },
        sidecarPath: { type: 'string' },
        use_ffprobe: { type: 'boolean' },
        useFfprobe: { type: 'boolean' },
      },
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

function resolveSafeWorkspaceRel(
  rootPath: string,
  rawTarget: string,
): { absPath: string; relPath: string } {
  const { absPath, relPath } = resolveSafeWorkspacePath(rootPath, rawTarget, {
    allowRoot: false,
    allowSymlinkLeaf: false,
  });
  return { absPath, relPath };
}

function assertSafeWriteTarget(
  rootPath: string,
  rawTarget: string,
  expectedAbsPath: string,
): void {
  const parent = resolveSafeWorkspacePath(rootPath, path.dirname(expectedAbsPath), {
    allowRoot: true,
    allowSymlinkLeaf: false,
  });
  const current = resolveSafeWorkspaceRel(rootPath, rawTarget);
  if (current.absPath !== expectedAbsPath || path.dirname(current.absPath) !== parent.absPath) {
    throw new PathGuardError(`target path changed before write (TOCTOU blocked): ${rawTarget}`);
  }
}

function applyTextPatches(curText: string, rawPatches: unknown[], relPath: string): string {
  let working = curText.replace(/\r\n/g, '\n');
  for (const rawItem of rawPatches) {
    const item = asRecord(rawItem, 'patch[]');
    const oldText = asString(item.oldText, 'patch[].oldText').replace(/\r\n/g, '\n');
    const newText =
      typeof item.newText === 'string'
        ? item.newText.replace(/\r\n/g, '\n')
        : (() => {
            throw new RpcError(RPC_ERR_INVALID_PARAMS, 'expected string for `patch[].newText`');
          })();
    const idx = working.indexOf(oldText);
    if (idx < 0) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, `patch oldText not found in "${relPath}"`);
    }
    working = working.slice(0, idx) + newText + working.slice(idx + oldText.length);
  }
  return working;
}

function parseConcurrencyGuards(args: Record<string, unknown>): {
  expectedHash?: string;
  revision?: string;
  baseMtime?: number;
} {
  const expectedHash =
    args.expected_hash !== undefined
      ? asString(args.expected_hash, 'expected_hash').trim().toLowerCase()
      : undefined;
  const revision =
    args.revision !== undefined ? asString(args.revision, 'revision').trim().toLowerCase() : undefined;
  let baseMtime: number | undefined;
  if (args.base_mtime !== undefined) {
    if (typeof args.base_mtime !== 'number' || !Number.isFinite(args.base_mtime)) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, 'expected finite number for `base_mtime`');
    }
    baseMtime = Math.round(args.base_mtime);
  }
  return { expectedHash, revision, baseMtime };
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
  if (tool === 'vw_export_render' || tool === 'vw_render_export') {
    if (typeof args.output_rel_path === 'string' && args.output_rel_path.length > 0) {
      return [`video:export:${args.output_rel_path}`];
    }
  }
  if (tool === 'vw_import_legacy_item') {
    const key =
      (typeof args.item_id === 'string' && args.item_id) ||
      (typeof args.itemId === 'string' && args.itemId) ||
      (typeof args.rel_path === 'string' && args.rel_path) ||
      (typeof args.relPath === 'string' && args.relPath) ||
      (typeof args.sha256 === 'string' && args.sha256);
    if (key) {
      return [`video:import:${key}`];
    }
  }
  return [];
}

function pickOptionalString(...values: unknown[]): string | undefined {
  for (const val of values) {
    if (typeof val === 'string' && val.trim().length > 0) {
      return val;
    }
  }
  return undefined;
}

function pickOptionalBoolean(...values: unknown[]): boolean | undefined {
  for (const val of values) {
    if (typeof val === 'boolean') {
      return val;
    }
  }
  return undefined;
}

function pickOptionalFiniteNumber(field: string, ...values: unknown[]): number | undefined {
  for (const val of values) {
    if (val === undefined) continue;
    if (typeof val !== 'number' || !Number.isFinite(val)) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, `expected finite number for \`${field}\``);
    }
    return val;
  }
  return undefined;
}

export function createWorkerDispatcher(options: WorkerDispatcherOptions = {}) {
  const queue = new RenderQueue(options.renderLimit ?? 2, options.renderExecutor);
  const driverMap = new Map<string, ProtocolDriver>(BUILTIN_DRIVERS.map((d) => [d.id, d]));
  let cachedNodeTypes: Map<string, NodeTypeDef> | undefined;
  let registeredSessionRootPath: string | undefined = pickOptionalString(
    options.rootPath,
    options.projectRootDir,
  );
  const registeredProjectRoots = new Set<string>();
  if (registeredSessionRootPath) {
    registeredProjectRoots.add(resolveCanonicalPath(registeredSessionRootPath));
  }

  function registerSessionRoot(rawRoot: string): string {
    const canonical = resolveCanonicalPath(rawRoot);
    registeredSessionRootPath = rawRoot;
    registeredProjectRoots.add(canonical);
    return rawRoot;
  }

  function parseOptionalNonEmptyString(value: unknown, field: string): string | undefined {
    if (value === undefined) return undefined;
    if (typeof value !== 'string' || value.trim().length === 0) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, `expected non-empty string for \`${field}\``);
    }
    return value;
  }

  function getNodeTypes(): Map<string, NodeTypeDef> {
    if (!cachedNodeTypes) {
      cachedNodeTypes = loadTypes().types;
    }
    return cachedNodeTypes;
  }

  function handleNodeRead(
    rootPath: string,
    args: Record<string, unknown>,
  ): { payload: Record<string, unknown>; wroteTargets: string[] } {
    const rawPath = asString(args.path, 'path');
    const { absPath, relPath } = resolveSafeWorkspaceRel(rootPath, rawPath);
    const stat = fs.lstatSync(absPath, { throwIfNoEntry: false });
    if (!stat) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, `file not found: ${relPath}`);
    }
    if (stat.isSymbolicLink() || !stat.isFile()) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, `target is not a regular file: ${relPath}`);
    }
    if (stat.size > MAX_NODE_READ_BYTES) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, `file exceeds 4 MiB read limit: ${relPath}`);
    }

    const buf = fs.readFileSync(absPath);
    const fullText = buf.toString('utf8');
    const hash = hashOf(buf);
    const mtime = Math.round(stat.mtimeMs);
    const nodeType = resolveType(getNodeTypes(), relPath);

    const lines = fullText.split(/\r?\n/);
    const totalLines = lines.length;
    const startRaw = typeof args.start === 'number' ? Math.trunc(args.start) : 1;
    const endRaw = typeof args.end === 'number' ? Math.trunc(args.end) : totalLines;
    if (startRaw < 1 || endRaw < startRaw) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, `invalid line range: start=${startRaw}, end=${endRaw}`);
    }
    const clampedEnd = Math.min(totalLines, endRaw);
    const text =
      args.start !== undefined || args.end !== undefined
        ? lines.slice(startRaw - 1, clampedEnd).join('\n')
        : fullText;

    return {
      payload: {
        path: relPath,
        text,
        total_lines: totalLines,
        start: startRaw,
        end: clampedEnd,
        hash,
        mtime,
        node_type: nodeType.id,
        editable: nodeType.editable,
      },
      wroteTargets: [],
    };
  }

  function handleNodeWrite(
    rootPath: string,
    args: Record<string, unknown>,
  ): { payload: Record<string, unknown>; wroteTargets: string[] } {
    const rawPath = asString(args.path, 'path');
    const initial = resolveSafeWorkspaceRel(rootPath, rawPath);
    const nodeType = resolveType(getNodeTypes(), initial.relPath);
    if (!nodeType.editable) {
      throw new RpcError(
        RPC_ERR_INVALID_PARAMS,
        `node type "${nodeType.id}" for "${initial.relPath}" is not editable`,
      );
    }

    const hasText = args.text !== undefined;
    const hasPatch = Array.isArray(args.patch) && args.patch.length > 0;
    if (!hasText && !hasPatch) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, 'expected `text` or non-empty `patch` array');
    }
    if (hasText && args.patch !== undefined) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, '`text` and `patch` cannot both be provided');
    }
    if (hasText && typeof args.text !== 'string') {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, 'expected string for `text`');
    }

    const guards = parseConcurrencyGuards(args);

    return withTargetFileLock(
      initial.absPath,
      () => new RpcError(RPC_ERR_INVALID_PARAMS, `file lock busy (409) for "${initial.relPath}"`),
      (assertOwned) => {
        const { absPath, relPath } = resolveSafeWorkspaceRel(rootPath, rawPath);
        if (absPath !== initial.absPath) {
          throw new PathGuardError(`target path changed while acquiring lock: ${rawPath}`);
        }

        const existingStat = fs.lstatSync(absPath, { throwIfNoEntry: false });
        if (existingStat) {
          if (existingStat.isSymbolicLink() || !existingStat.isFile()) {
            throw new RpcError(RPC_ERR_INVALID_PARAMS, `target is not a regular file: ${relPath}`);
          }
          const curBuf = fs.readFileSync(absPath);
          const curHash = hashOf(curBuf);
          const curMtime = Math.round(existingStat.mtimeMs);
          if (guards.expectedHash !== undefined && guards.expectedHash !== curHash.toLowerCase()) {
            throw new RpcError(
              RPC_ERR_INVALID_PARAMS,
              `hash conflict (409) for "${relPath}": expected ${guards.expectedHash}, actual ${curHash}`,
            );
          }
          if (guards.revision !== undefined && guards.revision !== curHash.toLowerCase()) {
            throw new RpcError(
              RPC_ERR_INVALID_PARAMS,
              `revision conflict (409) for "${relPath}": expected ${guards.revision}, actual ${curHash}`,
            );
          }
          if (guards.baseMtime !== undefined && guards.baseMtime !== curMtime) {
            throw new RpcError(
              RPC_ERR_INVALID_PARAMS,
              `mtime conflict (409) for "${relPath}": expected ${guards.baseMtime}, actual ${curMtime}`,
            );
          }

          const curText = curBuf.toString('utf8');
          const eol = curText.includes('\r\n') ? '\r\n' : '\n';
          const nextRaw = hasText
            ? (args.text as string)
            : applyTextPatches(curText, args.patch as unknown[], relPath);

          const finalText = nextRaw.replace(/\r?\n/g, eol);
          atomicWrite(absPath, finalText, () => {
            assertOwned();
            assertSafeWriteTarget(rootPath, rawPath, absPath);
          });
          const nextStat = fs.statSync(absPath);
          const nextHash = hashOf(finalText);
          return {
            payload: {
              path: relPath,
              hash: nextHash,
              mtime: Math.round(nextStat.mtimeMs),
              bytes: Buffer.byteLength(finalText, 'utf8'),
              node_type: nodeType.id,
            },
            wroteTargets: [relPath],
          };
        }

        if (
          guards.expectedHash !== undefined ||
          guards.baseMtime !== undefined ||
          guards.revision !== undefined
        ) {
          throw new RpcError(
            RPC_ERR_INVALID_PARAMS,
            `conflict (409) for "${relPath}": target file no longer exists on disk`,
          );
        }
        if (args.create_if_missing === false) {
          throw new RpcError(RPC_ERR_INVALID_PARAMS, `file not found: ${relPath}`);
        }
        if (!hasText) {
          throw new RpcError(RPC_ERR_INVALID_PARAMS, `cannot apply patch to missing file: ${relPath}`);
        }

        fs.mkdirSync(path.dirname(absPath), { recursive: true });
        const finalText = args.text as string;
        atomicWrite(absPath, finalText, () => {
          assertOwned();
          assertSafeWriteTarget(rootPath, rawPath, absPath);
        });
        const nextStat = fs.statSync(absPath);
        const nextHash = hashOf(finalText);
        return {
          payload: {
            path: relPath,
            hash: nextHash,
            mtime: Math.round(nextStat.mtimeMs),
            bytes: Buffer.byteLength(finalText, 'utf8'),
            node_type: nodeType.id,
            created: true,
          },
          wroteTargets: [relPath],
        };
      },
      options.dataDir,
    );
  }

  function handleVoiceUpdate(
    rootPath: string,
    args: Record<string, unknown>,
  ): { payload: Record<string, unknown>; wroteTargets: string[] } {
    const rawPath = asString(args.path, 'path');
    const initial = resolveSafeWorkspaceRel(rootPath, rawPath);
    if (!/\.voice\.json$/i.test(initial.relPath)) {
      throw new RpcError(
        RPC_ERR_INVALID_PARAMS,
        `voice script path must end with .voice.json: ${initial.relPath}`,
      );
    }

    const hasText = args.text !== undefined;
    const hasPatchArray = Array.isArray(args.patch);
    const hasPatchObject =
      !hasPatchArray && args.patch !== undefined && typeof args.patch === 'object' && args.patch !== null;
    if (!hasText && !hasPatchArray && !hasPatchObject) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, 'expected `text` or `patch` for `vw_voice_update`');
    }
    if (hasText && args.patch !== undefined) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, '`text` and `patch` cannot both be provided');
    }
    if (hasText && typeof args.text !== 'string') {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, 'expected string for `text`');
    }
    if (hasPatchArray && (args.patch as unknown[]).length === 0) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, 'expected non-empty `patch` array');
    }

    const guards = parseConcurrencyGuards(args);

    return withTargetFileLock(
      initial.absPath,
      () => new RpcError(RPC_ERR_INVALID_PARAMS, `file lock busy (409) for "${initial.relPath}"`),
      (assertOwned) => {
        const { absPath, relPath } = resolveSafeWorkspaceRel(rootPath, rawPath);
        if (absPath !== initial.absPath) {
          throw new PathGuardError(`target path changed while acquiring lock: ${rawPath}`);
        }

        const existingStat = fs.lstatSync(absPath, { throwIfNoEntry: false });
        let nextDoc: VoiceDocument;
        let created = false;

        if (existingStat) {
          if (existingStat.isSymbolicLink() || !existingStat.isFile()) {
            throw new RpcError(RPC_ERR_INVALID_PARAMS, `target is not a regular file: ${relPath}`);
          }
          const curBuf = fs.readFileSync(absPath);
          const rawText = curBuf.toString('utf8');
          const curHash = hashOf(curBuf);
          const curRev = voiceHash(rawText);
          const curMtime = Math.round(existingStat.mtimeMs);

          if (guards.revision !== undefined && guards.revision !== curRev.toLowerCase()) {
            throw new RpcError(
              RPC_ERR_INVALID_PARAMS,
              `voice revision conflict (409) for "${relPath}": expected ${guards.revision}, actual ${curRev}`,
            );
          }
          if (guards.expectedHash !== undefined && guards.expectedHash !== curHash.toLowerCase()) {
            throw new RpcError(
              RPC_ERR_INVALID_PARAMS,
              `hash conflict (409) for "${relPath}": expected ${guards.expectedHash}, actual ${curHash}`,
            );
          }
          if (guards.baseMtime !== undefined && guards.baseMtime !== curMtime) {
            throw new RpcError(
              RPC_ERR_INVALID_PARAMS,
              `mtime conflict (409) for "${relPath}": expected ${guards.baseMtime}, actual ${curMtime}`,
            );
          }

          if (hasText) {
            let parsed: unknown;
            try {
              parsed = JSON.parse((args.text as string).replace(/^\uFEFF/, ''));
            } catch (err) {
              throw new RpcError(
                RPC_ERR_INVALID_PARAMS,
                `invalid voice JSON in \`text\`: ${err instanceof Error ? err.message : String(err)}`,
              );
            }
            nextDoc = validateVoice(parsed);
          } else if (hasPatchArray) {
            const patchedRaw = applyTextPatches(rawText, args.patch as unknown[], relPath);
            let parsed: unknown;
            try {
              parsed = JSON.parse(patchedRaw.replace(/^\uFEFF/, ''));
            } catch (err) {
              throw new RpcError(
                RPC_ERR_INVALID_PARAMS,
                `invalid voice JSON after patch in "${relPath}": ${
                  err instanceof Error ? err.message : String(err)
                }`,
              );
            }
            nextDoc = validateVoice(parsed);
          } else {
            const patch = asRecord(args.patch, 'patch');
            let parsed: unknown;
            try {
              parsed = JSON.parse(rawText.replace(/^\uFEFF/, ''));
            } catch (err) {
              throw new RpcError(
                RPC_ERR_INVALID_PARAMS,
                `invalid voice JSON in "${relPath}": ${err instanceof Error ? err.message : String(err)}`,
              );
            }
            const currentDoc = validateVoice(parsed);
            nextDoc = editVoice(currentDoc, patch);
          }
        } else {
          if (
            guards.revision !== undefined ||
            guards.expectedHash !== undefined ||
            guards.baseMtime !== undefined
          ) {
            throw new RpcError(
              RPC_ERR_INVALID_PARAMS,
              `conflict (409) for "${relPath}": target voice file no longer exists on disk`,
            );
          }
          if (args.create_if_missing === false) {
            throw new RpcError(RPC_ERR_INVALID_PARAMS, `file not found: ${relPath}`);
          }
          if (hasPatchArray) {
            throw new RpcError(
              RPC_ERR_INVALID_PARAMS,
              `cannot apply text patch to missing voice file: ${relPath}`,
            );
          }
          created = true;
          if (hasText) {
            let parsed: unknown;
            try {
              parsed = JSON.parse((args.text as string).replace(/^\uFEFF/, ''));
            } catch (err) {
              throw new RpcError(
                RPC_ERR_INVALID_PARAMS,
                `invalid voice JSON in \`text\`: ${err instanceof Error ? err.message : String(err)}`,
              );
            }
            nextDoc = validateVoice(parsed);
          } else {
            const patch = asRecord(args.patch, 'patch');
            const fallbackTitle =
              typeof patch.title === 'string' && patch.title.trim()
                ? patch.title
                : path.basename(relPath, '.voice.json');
            const currentDoc = validateVoice({
              version: 1,
              title: fallbackTitle,
              voice: null,
              sentences: [],
              updatedAt: new Date().toISOString(),
            });
            nextDoc = editVoice(currentDoc, patch);
          }
        }

        const serialized = `${JSON.stringify(nextDoc, null, 2)}\n`;
        fs.mkdirSync(path.dirname(absPath), { recursive: true });
        atomicWrite(absPath, serialized, () => {
          assertOwned();
          assertSafeWriteTarget(rootPath, rawPath, absPath);
        });
        const nextStat = fs.statSync(absPath);
        const nextRevision = voiceHash(serialized);
        const timed = timing(nextDoc);

        return {
          payload: {
            path: relPath,
            revision: nextRevision,
            hash: nextRevision,
            mtime: Math.round(nextStat.mtimeMs),
            duration: timed.duration,
            sentences: timed.sentences.length,
            document: nextDoc,
            ...(created ? { created: true } : {}),
          },
          wroteTargets: [relPath],
        };
      },
      options.dataDir,
    );
  }

  function handleScanLegacyLibrary(args: Record<string, unknown>): LegacyLibraryScanResult {
    const legacyRootDir =
      pickOptionalString(args.legacy_root_dir, args.legacyRootDir, args.home_dir) ??
      options.legacyHome;
    const dedupeByHash = pickOptionalBoolean(args.dedupe_by_hash, args.dedupeByHash);
    return scanLegacyLibrary({
      legacyRootDir,
      dedupeByHash,
    });
  }

  function handleImportLegacyItem(
    args: Record<string, unknown>,
    explicitCtxRoot?: string,
  ): LegacyImportItemResult {
    const legacyRootDir =
      pickOptionalString(args.legacy_root_dir, args.legacyRootDir, args.home_dir) ??
      options.legacyHome;
    const itemId = pickOptionalString(args.item_id, args.itemId);
    const relPath = pickOptionalString(args.rel_path, args.relPath);
    const sha256 = pickOptionalString(args.sha256);
    if (!itemId && !relPath && !sha256) {
      throw new RpcError(
        RPC_ERR_INVALID_PARAMS,
        'expected one of `item_id`, `rel_path`, or `sha256` for `vw_import_legacy_item`',
      );
    }

    const targetDirSnake = parseOptionalNonEmptyString(args.target_dir, 'target_dir');
    const targetDirCamel = parseOptionalNonEmptyString(args.targetDir, 'targetDir');
    if (
      targetDirSnake &&
      targetDirCamel &&
      !isSameResolvedPath(resolveCanonicalPath(targetDirSnake), resolveCanonicalPath(targetDirCamel))
    ) {
      throw new RpcError(RPC_ERR_INVALID_PARAMS, 'conflicting `target_dir` and `targetDir`');
    }
    const targetDir = targetDirSnake ?? targetDirCamel;

    const boundCtxRoot = explicitCtxRoot ?? registeredSessionRootPath;
    const canonicalBoundRoot =
      boundCtxRoot !== undefined ? resolveCanonicalPath(boundCtxRoot) : undefined;

    const callerRootCandidates: Array<{ field: string; raw: string; canonical: string }> = [];
    for (const [field, rawVal] of [
      ['project_root_dir', args.project_root_dir],
      ['projectRootDir', args.projectRootDir],
      ['root_path', args.root_path],
      ['rootPath', args.rootPath],
    ] as const) {
      const parsed = parseOptionalNonEmptyString(rawVal, field);
      if (parsed !== undefined) {
        callerRootCandidates.push({
          field,
          raw: parsed,
          canonical: resolveCanonicalPath(parsed),
        });
      }
    }

    if (canonicalBoundRoot !== undefined) {
      for (const candidate of callerRootCandidates) {
        if (!isSameResolvedPath(candidate.canonical, canonicalBoundRoot)) {
          throw new PathGuardError(
            `caller \`${candidate.field}\` conflicts with registered session \`ctx.root_path\``,
          );
        }
      }
    } else if (callerRootCandidates.length > 1) {
      const first = callerRootCandidates[0];
      for (const candidate of callerRootCandidates.slice(1)) {
        if (!isSameResolvedPath(candidate.canonical, first.canonical)) {
          throw new PathGuardError(
            `conflicting project root parameters: \`${first.field}\` vs \`${candidate.field}\``,
          );
        }
      }
    }

    const projectRootDir = boundCtxRoot ?? callerRootCandidates[0]?.raw;
    const projectRootDirs = Array.from(
      new Set([...(projectRootDir ? [projectRootDir] : []), ...registeredProjectRoots]),
    );
    const dedupeByHash = pickOptionalBoolean(args.dedupe_by_hash, args.dedupeByHash);

    try {
      return importLegacyItem({
        legacyRootDir,
        itemId,
        relPath,
        sha256,
        targetDir,
        dataDir: options.dataDir,
        projectRootDir,
        projectRootDirs,
        dedupeByHash,
      });
    } catch (err) {
      if (err instanceof PathGuardError || err instanceof RpcError) {
        throw err;
      }
      throw new RpcError(RPC_ERR_INVALID_PARAMS, err instanceof Error ? err.message : String(err));
    }
  }

  async function handleProbeQaMetrics(
    args: Record<string, unknown>,
    fallbackRootPath?: string,
  ): Promise<QaProbeMetrics> {
    const mediaPath = asString(args.media_path ?? args.mediaPath, 'media_path');
    const rootPath = pickOptionalString(args.root_path, args.rootPath) ?? fallbackRootPath;
    const minWidth = pickOptionalFiniteNumber('min_width', args.min_width, args.minWidth);
    const minHeight = pickOptionalFiniteNumber('min_height', args.min_height, args.minHeight);
    const expectedWidth = pickOptionalFiniteNumber(
      'expected_width',
      args.expected_width,
      args.expectedWidth,
    );
    const expectedHeight = pickOptionalFiniteNumber(
      'expected_height',
      args.expected_height,
      args.expectedHeight,
    );
    const sidecarPath = pickOptionalString(args.sidecar_path, args.sidecarPath);
    const useFfprobe = pickOptionalBoolean(args.use_ffprobe, args.useFfprobe);

    return probeQaMetrics(mediaPath, {
      rootPath,
      minWidth,
      minHeight,
      expectedWidth,
      expectedHeight,
      sidecarPath,
      useFfprobe,
      probeRunner: options.qaProbeRunner,
    });
  }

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
        const rootPath = registerSessionRoot(asString(ctx.root_path, 'ctx.root_path'));
        const args = (call.arguments && typeof call.arguments === 'object' ? call.arguments : {}) as Record<
          string,
          unknown
        >;

        let resultPayload: Record<string, unknown>;
        let wroteTargets: string[] = [];
        let ok = true;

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
          case 'vw_node_read': {
            const out = handleNodeRead(rootPath, args);
            resultPayload = out.payload;
            wroteTargets = out.wroteTargets;
            break;
          }
          case 'vw_node_write': {
            const out = handleNodeWrite(rootPath, args);
            resultPayload = out.payload;
            wroteTargets = out.wroteTargets;
            break;
          }
          case 'vw_voice_update': {
            const out = handleVoiceUpdate(rootPath, args);
            resultPayload = out.payload;
            wroteTargets = out.wroteTargets;
            break;
          }
          case 'vw_export_render':
          case 'vw_render_export': {
            const outputRelPath = asString(args.output_rel_path, 'output_rel_path');
            const { relPath } = resolveSafeWorkspaceRel(rootPath, outputRelPath);
            const { record, completion } = queue.enqueue({
              job_id: typeof args.job_id === 'string' ? args.job_id : undefined,
              workspace_id: typeof ctx.workspace_id === 'string' && ctx.workspace_id ? ctx.workspace_id : 'ws_default',
              root_path: rootPath,
              composition_id: typeof args.composition_id === 'string' ? args.composition_id : undefined,
              output_rel_path: relPath,
              deliverable_id: typeof args.deliverable_id === 'string' ? args.deliverable_id : undefined,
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
          case 'vw_scan_legacy_library': {
            resultPayload = { ...handleScanLegacyLibrary(args) };
            break;
          }
          case 'vw_import_legacy_item': {
            resultPayload = { ...handleImportLegacyItem(args, rootPath) };
            break;
          }
          case 'vw_probe_qa_metrics': {
            resultPayload = { ...(await handleProbeQaMetrics(args, rootPath)) };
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

      case 'studio/render_context': {
        const ctx = asRecord(params.ctx, 'ctx') as unknown as StudioSessionCtx;
        const rootPath = registerSessionRoot(asString(ctx.root_path, 'ctx.root_path'));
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
        const rootPath = registerSessionRoot(asString(ctx.root_path, 'ctx.root_path'));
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
            resolveSafeWorkspaceRel(rootPath, t);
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

      case 'vw_scan_legacy_library': {
        return handleScanLegacyLibrary(params);
      }

      case 'vw_import_legacy_item': {
        let explicitCtxRoot: string | undefined;
        if (params.ctx !== undefined) {
          const ctx = asRecord(params.ctx, 'ctx') as unknown as StudioSessionCtx;
          explicitCtxRoot = registerSessionRoot(asString(ctx.root_path, 'ctx.root_path'));
        }
        return handleImportLegacyItem(params, explicitCtxRoot);
      }

      case 'vw_probe_qa_metrics': {
        return handleProbeQaMetrics(params);
      }

      case 'render/enqueue': {
        const workspaceId = asString(params.workspace_id, 'workspace_id');
        const rootPath = asString(params.root_path, 'root_path');
        const outputRelPath = asString(params.output_rel_path, 'output_rel_path');
        const { relPath } = resolveSafeWorkspaceRel(rootPath, outputRelPath);
        const { record } = queue.enqueue({
          job_id: typeof params.job_id === 'string' ? params.job_id : undefined,
          workspace_id: workspaceId,
          root_path: rootPath,
          composition_id: typeof params.composition_id === 'string' ? params.composition_id : undefined,
          output_rel_path: relPath,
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
