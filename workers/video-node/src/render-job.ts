// Render job records, path validation, and encoding resolution. Output handling
// reserved/queued by the RenderQueue lives in ./render-queue.ts; the Remotion-backed
// executor lives in ./remotion-executor.ts.
import crypto from 'node:crypto';
import path from 'node:path';
import {
  DEFAULT_COMPOSITION_ID,
  RENDER_ENCODINGS,
  type RenderCodec,
  type RenderFormat,
  type RenderJobRecord,
  type RenderJobSpec,
} from './protocol.ts';
import { PathGuardError, resolveSafeWorkspacePath } from './path-guard.ts';

export type RenderJobExecutor = (job: RenderJobRecord) => Promise<{ outputPath: string }>;

export class RenderOutputConflictError extends Error {
  readonly code = 'RENDER_OUTPUT_CONFLICT';

  constructor(message: string) {
    super(message);
    this.name = 'RenderOutputConflictError';
  }
}

export function clampRenderLimit(limit: number | undefined): number {
  const n = typeof limit === 'number' && Number.isFinite(limit) ? Math.trunc(limit) : 2;
  return Math.max(1, Math.min(2, n));
}

export function resolveEncoding(spec: Pick<RenderJobSpec, 'format' | 'codec' | 'output_rel_path'>) {
  const formats = Object.keys(RENDER_ENCODINGS) as RenderFormat[];
  const extension = path.extname(spec.output_rel_path).slice(1).toLowerCase();
  const supports = (format: RenderFormat, codec: RenderCodec) =>
    (RENDER_ENCODINGS[format] as readonly RenderCodec[]).includes(codec);
  const format =
    spec.format ??
    formats.find((f) => f === extension) ??
    formats.find((f) => spec.codec && supports(f, spec.codec)) ??
    'mp4';
  if (!Object.hasOwn(RENDER_ENCODINGS, format))
    throw new Error(`unsupported render format: ${format}`);
  const codec = spec.codec ?? RENDER_ENCODINGS[format][0];
  if (!supports(format, codec)) throw new Error(`unsupported codec "${codec}" for ${format}`);
  return { format, codec };
}

export function createJobRecord(spec: RenderJobSpec, relPath: string): RenderJobRecord {
  return {
    ...spec,
    job_id: spec.job_id?.trim() || `ren_${crypto.randomUUID()}`,
    composition_id: spec.composition_id?.trim() || DEFAULT_COMPOSITION_ID,
    output_rel_path: relPath,
    status: 'queued',
    created_at_ms: Date.now(),
  };
}

export async function executeRecord(
  record: RenderJobRecord,
  resolvedOutput: string,
  executor: RenderJobExecutor,
) {
  record.status = 'running';
  record.started_at_ms = Date.now();
  try {
    verifyExportParentBeforeWrite(record.root_path, record.output_rel_path, resolvedOutput);
    record.output_path = (await executor({ ...record })).outputPath;
    record.status = 'completed';
  } catch (error) {
    record.status = 'failed';
    record.error = error instanceof Error && error.message ? error.message : String(error);
  }
  record.finished_at_ms = Date.now();
  return record;
}

export function outputPathKey(absPath: string): string {
  const normalized = path.resolve(absPath);
  return process.platform === 'win32' || process.platform === 'darwin'
    ? normalized.toLowerCase()
    : normalized;
}

export function resolveSafeExportOutput(
  rootPath: string,
  outputRelPath: string,
): { realRoot: string; absPath: string; relPath: string } {
  return resolveSafeWorkspacePath(rootPath, outputRelPath, {
    allowRoot: false,
    allowSymlinkLeaf: false,
  });
}

export function verifyExportParentBeforeWrite(
  rootPath: string,
  outputRelPath: string,
  expectedAbsPath: string,
): void {
  const parentDir = path.dirname(expectedAbsPath);
  const verifiedParent = resolveSafeWorkspacePath(rootPath, parentDir, {
    allowRoot: true,
    allowSymlinkLeaf: false,
  });
  const verifiedOut = resolveSafeExportOutput(rootPath, outputRelPath);
  if (
    verifiedOut.absPath !== expectedAbsPath ||
    path.dirname(verifiedOut.absPath) !== verifiedParent.absPath
  ) {
    throw new PathGuardError(
      `export path changed after validation (TOCTOU blocked): ${outputRelPath}`,
    );
  }
}
