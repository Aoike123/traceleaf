import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import type { RenderJobRecord, RenderJobSpec, RenderQueueStats } from './protocol.ts';
import {
  PathGuardError,
  resolveSafeWorkspacePath,
} from './path-guard.ts';
import {
  chromeExecutable,
  chromiumAttempts,
  getBundle,
  rendererFingerprint,
  type ChromiumOptions,
} from './host/export/remotion/runtime.ts';
import { parseComposition } from '../nodes/composition/shared/document.ts';

export type RenderJobExecutor = (job: RenderJobRecord) => Promise<{ outputPath: string }>;

export interface RemotionCompositionInfo {
  id: string;
  width: number;
  height: number;
  fps: number;
  durationInFrames: number;
  [key: string]: unknown;
}

export interface RemotionRendererModule {
  selectComposition: (opts: {
    serveUrl: string;
    id: string;
    chromiumOptions?: ChromiumOptions;
    browserExecutable?: string;
  }) => Promise<RemotionCompositionInfo>;
  renderMedia: (opts: {
    composition: RemotionCompositionInfo;
    serveUrl: string;
    codec: string;
    outputLocation: string;
    chromiumOptions?: ChromiumOptions;
    browserExecutable?: string;
  }) => Promise<unknown>;
}

export interface RemotionExecutorDeps {
  loadRenderer?: () => Promise<Partial<RemotionRendererModule>>;
  resolveBundle?: (entry?: string, sources?: string[]) => Promise<string>;
}

export class RenderOutputConflictError extends Error {
  readonly code = 'RENDER_OUTPUT_CONFLICT';

  constructor(message: string) {
    super(message);
    this.name = 'RenderOutputConflictError';
  }
}

interface QueueItem {
  record: RenderJobRecord;
  resolvedOutputAbs: string;
  outputKey: string;
  executor: RenderJobExecutor;
  resolve: (record: RenderJobRecord) => void;
}

export function clampRenderLimit(limit: number | undefined): number {
  const n = typeof limit === 'number' && Number.isFinite(limit) ? Math.trunc(limit) : 2;
  return Math.max(1, Math.min(2, n));
}

function outputPathKey(absPath: string): string {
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

function verifyExportParentBeforeWrite(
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

function resolveWorkspaceEntry(
  rootPath: string,
  compositionId: string,
): { kind: 'composition'; abs: string; rel: string } | { kind: 'bundle-entry'; abs: string } | null {
  const candidates = [
    compositionId,
    `${compositionId}.composition.json`,
    'main.composition.json',
    'entry.tsx',
    'src/index.tsx',
    'src/index.ts',
  ];
  for (const candidate of candidates) {
    if (!candidate) continue;
    try {
      const { absPath: abs, relPath: rel } = resolveSafeWorkspacePath(rootPath, candidate);
      if (!fs.existsSync(abs)) continue;
      if (/\.composition\.json$/i.test(abs)) {
        return { kind: 'composition', abs, rel };
      }
      return { kind: 'bundle-entry', abs };
    } catch {
      // Ignore non-existent or out-of-root candidate names like "Main"
    }
  }
  return null;
}

export function createRemotionExecutor(deps: RemotionExecutorDeps = {}): RenderJobExecutor {
  const resolveBundle = deps.resolveBundle ?? getBundle;
  const loadRenderer =
    deps.loadRenderer ??
    (async () => {
      const rendererPkg = '@remotion/renderer';
      return (await import(rendererPkg)) as Partial<RemotionRendererModule>;
    });

  return async (job) => {
    const initial = resolveSafeExportOutput(job.root_path, job.output_rel_path);
    const outAbs = initial.absPath;

    const entry = resolveWorkspaceEntry(job.root_path, job.composition_id);
    if (!entry) {
      throw new Error(
        `Remotion composition or entry not found in workspace for "${job.composition_id}"`,
      );
    }

    let serveUrl: string;
    let targetCompositionId = job.composition_id;

    if (entry.kind === 'composition') {
      const raw = JSON.parse(fs.readFileSync(entry.abs, 'utf8').replace(/^\uFEFF/, '')) as unknown;
      const doc = parseComposition(raw);
      if (!(doc.duration > 0) || doc.layers.length === 0) {
        throw new Error(`Composition "${entry.rel}" has invalid duration or empty layers`);
      }
      targetCompositionId = doc.name || job.composition_id;
      serveUrl = await resolveBundle();
    } else {
      serveUrl = await resolveBundle(entry.abs);
    }

    const fp = rendererFingerprint();
    let renderer: Partial<RemotionRendererModule>;
    try {
      renderer = await loadRenderer();
    } catch (cause) {
      throw new Error(
        `Remotion renderer package "@remotion/renderer" is not installed (gl=${fp.gl}): ${
          cause instanceof Error ? cause.message : String(cause)
        }`,
      );
    }
    if (
      typeof renderer.selectComposition !== 'function' ||
      typeof renderer.renderMedia !== 'function'
    ) {
      throw new Error(
        'Remotion renderer package "@remotion/renderer" missing selectComposition/renderMedia exports',
      );
    }

    verifyExportParentBeforeWrite(job.root_path, job.output_rel_path, outAbs);
    fs.mkdirSync(path.dirname(outAbs), { recursive: true });
    verifyExportParentBeforeWrite(job.root_path, job.output_rel_path, outAbs);

    const browserExecutable = chromeExecutable();
    const attempts = chromiumAttempts();

    let lastError: unknown;
    for (const opts of attempts) {
      try {
        const composition = await renderer.selectComposition({
          serveUrl,
          id: targetCompositionId,
          chromiumOptions: opts,
          ...(browserExecutable ? { browserExecutable } : {}),
        });
        // Re-verify resolved parent & output path immediately before invoking renderer.renderMedia
        verifyExportParentBeforeWrite(job.root_path, job.output_rel_path, outAbs);
        await renderer.renderMedia({
          composition,
          serveUrl,
          codec: 'h264',
          outputLocation: outAbs,
          chromiumOptions: opts,
          ...(browserExecutable ? { browserExecutable } : {}),
        });
        const outStat = fs.lstatSync(outAbs, { throwIfNoEntry: false });
        if (!outStat || outStat.isSymbolicLink() || !outStat.isFile()) {
          throw new Error(`Rendered output missing or unsafe at "${job.output_rel_path}"`);
        }
        return { outputPath: outAbs };
      } catch (err) {
        if (err instanceof PathGuardError) {
          throw err;
        }
        lastError = err;
      }
    }
    throw lastError instanceof Error ? lastError : new Error(String(lastError));
  };
}

export const defaultRemotionExecutor: RenderJobExecutor = createRemotionExecutor();

/**
 * Bounded Semaphore(1..=2) Remotion render queue.
 * Ensures heavy MP4 export never starves concurrent agent I/O or 60fps UI preview.
 */
export class RenderQueue {
  readonly limit: number;
  private readonly defaultExecutor: RenderJobExecutor;
  private active = 0;
  private peakActive = 0;
  private completed = 0;
  private failed = 0;
  private readonly pending: QueueItem[] = [];
  private readonly jobs = new Map<string, RenderJobRecord>();
  private readonly inFlightOutputs = new Map<string, string>();

  constructor(limit = 2, defaultExecutor: RenderJobExecutor = defaultRemotionExecutor) {
    this.limit = clampRenderLimit(limit);
    this.defaultExecutor = defaultExecutor;
  }

  enqueue(
    spec: RenderJobSpec,
    executor: RenderJobExecutor = this.defaultExecutor,
  ): { record: RenderJobRecord; completion: Promise<RenderJobRecord> } {
    const { absPath, relPath } = resolveSafeExportOutput(spec.root_path, spec.output_rel_path);
    const outputKey = outputPathKey(absPath);

    const jobId = spec.job_id?.trim() || `ren_${crypto.randomUUID()}`;
    if (this.jobs.has(jobId)) {
      throw new Error(`duplicate render job_id: ${jobId}`);
    }

    const existingOutputJob = this.inFlightOutputs.get(outputKey);
    if (existingOutputJob) {
      throw new RenderOutputConflictError(
        `concurrent render already queued or running for output path "${relPath}" (job ${existingOutputJob})`,
      );
    }

    const record: RenderJobRecord = {
      job_id: jobId,
      workspace_id: spec.workspace_id,
      root_path: spec.root_path,
      composition_id: spec.composition_id?.trim() || 'Main',
      output_rel_path: relPath,
      deliverable_id: spec.deliverable_id,
      status: 'queued',
      created_at_ms: Date.now(),
    };
    this.jobs.set(jobId, record);
    this.inFlightOutputs.set(outputKey, jobId);

    const completion = new Promise<RenderJobRecord>((resolve) => {
      this.pending.push({
        record,
        resolvedOutputAbs: absPath,
        outputKey,
        executor,
        resolve,
      });
      this.pump();
    });

    return { record: { ...record }, completion };
  }

  get(jobId: string): RenderJobRecord | undefined {
    const rec = this.jobs.get(jobId);
    return rec ? { ...rec } : undefined;
  }

  list(): RenderJobRecord[] {
    return Array.from(this.jobs.values()).map((r) => ({ ...r }));
  }

  stats(): RenderQueueStats {
    return {
      limit: this.limit,
      active: this.active,
      queued: this.pending.length,
      completed: this.completed,
      failed: this.failed,
      peak_active: this.peakActive,
    };
  }

  private pump(): void {
    while (this.active < this.limit && this.pending.length > 0) {
      const next = this.pending.shift();
      if (!next) break;
      this.active += 1;
      if (this.active > this.peakActive) {
        this.peakActive = this.active;
      }
      next.record.status = 'running';
      next.record.started_at_ms = Date.now();
      void this.runItem(next);
    }
  }

  private async runItem(item: QueueItem): Promise<void> {
    try {
      verifyExportParentBeforeWrite(
        item.record.root_path,
        item.record.output_rel_path,
        item.resolvedOutputAbs,
      );
      const res = await item.executor({ ...item.record });
      item.record.status = 'completed';
      item.record.output_path = res.outputPath;
      item.record.finished_at_ms = Date.now();
      this.completed += 1;
    } catch (err) {
      item.record.status = 'failed';
      item.record.error = err instanceof Error ? err.message : String(err);
      item.record.finished_at_ms = Date.now();
      this.failed += 1;
    } finally {
      this.inFlightOutputs.delete(item.outputKey);
      this.active -= 1;
      item.resolve({ ...item.record });
      this.pump();
    }
  }
}
