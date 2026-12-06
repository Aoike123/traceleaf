import crypto from 'node:crypto';
import type { RenderJobRecord, RenderJobSpec, RenderQueueStats } from './protocol.ts';
import { assertPathWithinRoot } from './path-guard.ts';

export type RenderJobExecutor = (job: RenderJobRecord) => Promise<{ outputPath: string }>;

interface QueueItem {
  record: RenderJobRecord;
  executor: RenderJobExecutor;
  resolve: (record: RenderJobRecord) => void;
}

export function clampRenderLimit(limit: number | undefined): number {
  const n = typeof limit === 'number' && Number.isFinite(limit) ? Math.trunc(limit) : 2;
  return Math.max(1, Math.min(2, n));
}

const defaultExecutor: RenderJobExecutor = async () => {
  throw new Error('remotion_renderer_not_attached');
};

/**
 * Bounded Semaphore(1..=2) Remotion render queue.
 * Ensures heavy MP4 export never starves concurrent agent I/O or 60fps UI preview.
 */
export class RenderQueue {
  readonly limit: number;
  private active = 0;
  private peakActive = 0;
  private completed = 0;
  private failed = 0;
  private readonly pending: QueueItem[] = [];
  private readonly jobs = new Map<string, RenderJobRecord>();

  constructor(limit = 2) {
    this.limit = clampRenderLimit(limit);
  }

  enqueue(
    spec: RenderJobSpec,
    executor: RenderJobExecutor = defaultExecutor,
  ): { record: RenderJobRecord; completion: Promise<RenderJobRecord> } {
    assertPathWithinRoot(spec.root_path, spec.output_rel_path);

    const jobId = spec.job_id?.trim() || `ren_${crypto.randomUUID()}`;
    if (this.jobs.has(jobId)) {
      throw new Error(`duplicate render job_id: ${jobId}`);
    }

    const record: RenderJobRecord = {
      job_id: jobId,
      workspace_id: spec.workspace_id,
      root_path: spec.root_path,
      composition_id: spec.composition_id?.trim() || 'Main',
      output_rel_path: spec.output_rel_path,
      deliverable_id: spec.deliverable_id,
      status: 'queued',
      created_at_ms: Date.now(),
    };
    this.jobs.set(jobId, record);

    const completion = new Promise<RenderJobRecord>((resolve) => {
      this.pending.push({ record, executor, resolve });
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
      this.active -= 1;
      item.resolve({ ...item.record });
      this.pump();
    }
  }
}
