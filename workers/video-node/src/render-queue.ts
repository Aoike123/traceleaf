// Bounded RenderQueue plus the stable public surface of the render module.
// Job records/path guards live in ./render-job.ts, asset staging and atomic output
// publication in ./render-assets.ts, and the Remotion executor in ./remotion-executor.ts.
import {
  readRenderOptions,
  type RenderJobRecord,
  type RenderJobSpec,
  type RenderQueueStats,
} from './protocol.ts';
import {
  clampRenderLimit,
  createJobRecord,
  executeRecord,
  outputPathKey,
  RenderOutputConflictError,
  resolveEncoding,
  resolveSafeExportOutput,
  type RenderJobExecutor,
} from './render-job.ts';
import { createRemotionExecutor, defaultRemotionExecutor } from './remotion-executor.ts';

export type { RenderJobExecutor };
export {
  RenderOutputConflictError,
  clampRenderLimit,
  createJobRecord,
  executeRecord,
  resolveEncoding,
  resolveSafeExportOutput,
};
export {
  ASSET_COPY_CHUNK_BYTES,
  MAX_ASSET_FILE_BYTES,
  MAX_JOB_STAGING_BYTES,
  copyFileChunkedCancellable,
  publishDirectOutputDurable,
  validateRenderedOutputFile,
  validateStagingOutputPath,
} from './render-assets.ts';
export { createRemotionExecutor, defaultRemotionExecutor };
export type {
  RemotionCompositionInfo,
  RemotionExecutorDeps,
  RemotionRendererModule,
} from './remotion-executor.ts';

interface QueueItem {
  record: RenderJobRecord;
  resolvedOutputAbs: string;
  outputKey: string;
  executor: RenderJobExecutor;
  resolve: (record: RenderJobRecord) => void;
}

/**
 * Bounded Semaphore(1..=2) Remotion render queue.
 * Reserves output paths for queued and running renders.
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
    readRenderOptions(spec);
    resolveEncoding(spec);
    const { absPath, relPath } = resolveSafeExportOutput(spec.root_path, spec.output_rel_path);
    const outputKey = outputPathKey(absPath);

    const record = createJobRecord(spec, relPath);
    const jobId = record.job_id;
    if (this.jobs.has(jobId)) {
      throw new Error(`duplicate render job_id: ${jobId}`);
    }

    const existingOutputJob = this.inFlightOutputs.get(outputKey);
    if (existingOutputJob) {
      throw new RenderOutputConflictError(
        `concurrent render already queued or running for output path "${relPath}" (job ${existingOutputJob})`,
      );
    }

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
      void this.runItem(next);
    }
  }

  private async runItem(item: QueueItem): Promise<void> {
    await executeRecord(item.record, item.resolvedOutputAbs, item.executor);
    if (item.record.status === 'completed') this.completed += 1;
    else this.failed += 1;
    this.inFlightOutputs.delete(item.outputKey);
    this.active -= 1;
    item.resolve({ ...item.record });
    this.pump();
  }
}
