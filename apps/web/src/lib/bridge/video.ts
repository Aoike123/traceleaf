/**
 * Video Studio native bridge helpers: Auto-QA probing, legacy library scan/import,
 * and Remotion export queue control via `studio_call_tool`.
 */
import type { LegacyInventory, QaGateReport, RenderJob } from '../../contracts/os.ts';
import {
  detectBridgeMode,
  fetchBootstrapState,
  getPreviewSession,
  invokeKernel,
} from './core.ts';
import { listAccounts } from './playbooks.ts';

interface QaProbeMetrics {
  exists: boolean;
  width: number | null;
  height: number | null;
  lufsIntegrated: number | null;
  blackFrameRatio: number | null;
  subtitleCoverageRatio: number | null;
  resolutionOk: boolean;
}

interface VideoQaMetrics {
  deliverable_id: string;
  hook_quality_score: number | null;
  integrated_lufs: number | null;
  black_frame_ratio: number | null;
  subtitle_coverage: number | null;
  actual_width: number;
  actual_height: number;
  probe_resolution_ok: boolean;
  metadata_unchecked: boolean;
}

interface VideoToolContext {
  studio_id: 'video';
  workspace_id: string;
  root_path: string;
  thread_id: string;
  role_id: string;
}

interface LegacyScanEntry {
  id: string;
  relPath: string;
  sha256: string;
  kind: 'asset' | 'method';
}

const importedLegacyHashes = new Set<string>();

function mapQaProbeMetrics(projectId: string, probe: QaProbeMetrics): VideoQaMetrics {
  return {
    deliverable_id: projectId,
    hook_quality_score: null,
    integrated_lufs: probe.lufsIntegrated,
    black_frame_ratio: probe.blackFrameRatio,
    subtitle_coverage: probe.subtitleCoverageRatio,
    actual_width: probe.width ?? 0,
    actual_height: probe.height ?? 0,
    probe_resolution_ok: probe.resolutionOk,
    metadata_unchecked: true,
  };
}

async function videoToolContext(write: boolean, workspaceId?: string): Promise<VideoToolContext> {
  const { workspaces, threads } = await fetchBootstrapState();
  const thread = threads.find(
    (t) =>
      t.studio_id === 'video' &&
      !t.archived &&
      (!workspaceId || t.workspace_id === workspaceId),
  );
  const targetId = workspaceId ?? thread?.workspace_id;
  const workspace = workspaces.find(
    (w) => w.studio_id === 'video' && (!targetId || w.id === targetId),
  );
  if (!workspace || (write && !thread)) {
    throw new Error('请先打开已注册的视频工作区与会话');
  }
  return {
    studio_id: 'video',
    workspace_id: workspace.id,
    root_path: workspace.root_path,
    thread_id: thread?.id ?? 'video-inspection',
    role_id: thread?.role_id ?? 'reader',
  };
}

async function callVideoTool<T>(
  ctx: VideoToolContext,
  name: string,
  args: Record<string, unknown>,
) {
  const result = await invokeKernel<{ ok: boolean; content: (T & { error?: string })[] }>(
    'studio_call_tool',
    { studioId: 'video', ctx, call: { call_id: crypto.randomUUID(), name, arguments: args } },
    () => {
      throw new Error('视频内核已断开');
    },
  );
  if (!result.ok || !result.content[0]) {
    throw new Error(result.content[0]?.error ?? '视频工具没有返回结果');
  }
  return result.content[0];
}

async function readLegacyInventory(ctx: VideoToolContext): Promise<LegacyInventory> {
  const scan = await callVideoTool<{
    legacyRootDir: string;
    assets: LegacyScanEntry[];
    methods: LegacyScanEntry[];
  }>(ctx, 'vw_scan_legacy_library', { dedupe_by_hash: true });
  return {
    source: scan.legacyRootDir,
    entries: [...scan.assets, ...scan.methods].map((e) => ({
      id: e.sha256,
      kind: e.kind,
      relative_path: e.relPath,
      imported: importedLegacyHashes.has(e.sha256),
    })),
  };
}

export async function evaluateQaGate(projectId: string, methodId: string, version: number) {
  const args = { projectId, methodId, version };
  const previewReport = () => getPreviewSession().evaluateQa(projectId, methodId, version);
  if (!detectBridgeMode().kernelConnected) return previewReport();

  type Report = QaGateReport & { artifact?: { workspace_id: string; relative_path: string } };
  const lookup = () => invokeKernel<Report>('evaluate_qa_gate', args, previewReport);
  const accounts = await listAccounts().catch(() => []);

  let slot: (typeof accounts)[number]['calendar'][number] | undefined;
  const workspaceSlotCount = new Map<string, number>();
  for (const account of accounts) {
    for (const entry of account.calendar) {
      if (!slot && entry.project_id === projectId) {
        slot = entry;
      }
      const runWs = entry.run?.workspace_id;
      if (runWs) {
        workspaceSlotCount.set(runWs, (workspaceSlotCount.get(runWs) ?? 0) + 1);
      }
    }
  }

  const workspaceId = slot?.run?.workspace_id;
  if (slot?.run && (slot.run.method_id !== methodId || slot.run.version !== version)) {
    return lookup();
  }
  let ctx = await videoToolContext(false, workspaceId).catch(() => undefined);
  if (!ctx) return lookup();

  interface ExportJob {
    workspace_id: string;
    deliverable_id?: string;
    status: string;
    output_rel_path: string;
    finished_at_ms?: number;
  }
  const queue = await callVideoTool<{ jobs: ExportJob[] }>(ctx, 'vw_export_status', {}).catch(
    () => undefined,
  );
  const activeWorkspace = ctx.workspace_id;
  let latestRender: ExportJob | undefined;
  for (const job of queue?.jobs ?? []) {
    if (
      job.workspace_id === activeWorkspace &&
      job.status === 'completed' &&
      (job.deliverable_id ?? job.workspace_id) === projectId &&
      (!latestRender || (job.finished_at_ms ?? 0) > (latestRender.finished_at_ms ?? 0))
    ) {
      latestRender = job;
    }
  }

  let mediaPath = latestRender?.output_rel_path;
  let report: Report | undefined;
  if (!mediaPath) {
    report = await lookup();
    if (report.artifact && (!workspaceId || workspaceId === report.artifact.workspace_id)) {
      if (ctx.workspace_id !== report.artifact.workspace_id) {
        ctx = await videoToolContext(false, report.artifact.workspace_id).catch(() => undefined);
        if (!ctx) return report;
      }
      mediaPath = report.artifact.relative_path;
    }
  }

  if (!mediaPath) {
    const result = await callVideoTool<{ scan: { sample_files: string[] } }>(
      ctx,
      'vw_workspace_scan',
      {},
    ).catch(() => undefined);
    const files =
      result?.scan?.sample_files.filter((p) => /\.(mp4|mov|webm|mkv)$/i.test(p)) ?? [];
    const matches = files.filter((p) => {
      const parts = p.replaceAll('\\', '/').split('/');
      return (
        parts.slice(0, -1).includes(projectId) ||
        parts.at(-1)?.replace(/\.[^.]+$/, '') === projectId
      );
    });
    const singleProject = workspaceId ? workspaceSlotCount.get(workspaceId) === 1 : false;
    if (matches.length === 1) mediaPath = matches[0];
    else if (files.length === 1 && (ctx.workspace_id === projectId || singleProject)) {
      mediaPath = files[0];
    }
  }

  if (mediaPath) {
    const probe = await callVideoTool<QaProbeMetrics>(ctx, 'vw_probe_qa_metrics', {
      media_path: mediaPath,
    }).catch(() => undefined);
    if (probe?.exists) {
      return invokeKernel<QaGateReport>(
        'evaluate_qa_gate',
        { ...args, metrics: mapQaProbeMetrics(projectId, probe) },
        previewReport,
      );
    }
  }
  return report ?? lookup();
}

export async function scanLegacyAssets(): Promise<LegacyInventory> {
  if (!detectBridgeMode().kernelConnected) return getPreviewSession().inventory();
  return readLegacyInventory(await videoToolContext(false));
}

export async function importLegacyAssets(ids: string[]): Promise<LegacyInventory> {
  if (!detectBridgeMode().kernelConnected) return getPreviewSession().importAssets(ids);
  const ctx = await videoToolContext(true);
  for (const sha256 of new Set(ids)) {
    const item = await callVideoTool<{
      imported: boolean;
      skippedDuplicate: boolean;
      sha256: string;
    }>(ctx, 'vw_import_legacy_item', { sha256 });
    if (!item.imported && !item.skippedDuplicate) throw new Error('旧资产导入未完成');
    importedLegacyHashes.add(item.sha256);
  }
  return readLegacyInventory(ctx);
}

export async function listRenderJobs(
  workspaceId: string,
): Promise<{ jobs: RenderJob[]; limit: number }> {
  if (!detectBridgeMode().kernelConnected) {
    return { jobs: getPreviewSession().renderJobs(), limit: 2 };
  }
  const ctx = await videoToolContext(false, workspaceId);
  const queue = await callVideoTool<{
    jobs: { job_id: string; deliverable_id?: string; workspace_id: string; status: RenderJob['state'] }[];
    stats: { limit: number };
  }>(ctx, 'vw_export_status', {});
  return {
    limit: queue.stats.limit,
    jobs: queue.jobs.map((j) => ({
      id: j.job_id,
      project_id: j.deliverable_id ?? j.workspace_id,
      state: j.status,
    })),
  };
}

export async function enqueueRender(projectId: string, workspaceId: string) {
  if (!detectBridgeMode().kernelConnected) {
    getPreviewSession().enqueueRender(projectId);
    return;
  }
  const ctx = await videoToolContext(true, workspaceId);
  const jobId = crypto.randomUUID();
  await callVideoTool(ctx, 'vw_export_render', {
    job_id: jobId,
    deliverable_id: projectId,
    output_rel_path: `exports/${jobId}.mp4`,
    wait: false,
  });
}

export function cancelQueuedRender(id: string) {
  return invokeKernel<RenderJob[]>('cancel_queued_render', { id }, () =>
    getPreviewSession().cancelRender(id),
  );
}
