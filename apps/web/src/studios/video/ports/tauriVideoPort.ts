import { isCanvasDocument } from './canvasDocument.ts';
/**
 * Tauri Video Studio Adapter: real `studio_call_tool` IPC + lazy thread hydration.
 */
import type {
  ExecutionTrack,
  LegacyInventory,
  MediaJobTelemetry,
  QaGateReport,
  RenderJob,
  StudioSessionCtx,
} from '../../../contracts/os.ts';
import type {
  CompositionDocument,
  MediaDriverDescriptor,
  MediaImageGenerateRequest,
  MediaToolGenerationResult,
  MediaUrlResolution,
  MediaVideoGenerateRequest,
  RenderQueueStats,
  VideoCanvasDocument,
  VideoExportRequest,
  VideoFileReadResult,
  VideoFileWriteArgs,
  VideoPortCapabilities,
  VideoStudioPort,
  VoiceDocument,
  VoiceUpdateArgs,
  WorkspaceFileEntry,
  WorkspaceFsOp,
  WorkspaceScanResult,
} from '../../../contracts/video-studio.ts';
import {
  cancelQueuedRender,
  convertFileSrc,
  createThread,
  evaluateQaGate,
  importLegacyAssets,
  listRecentMediaJobs as fetchRecentMediaJobs,
  scanLegacyAssets,
  studioCallTool,
} from '../../../lib/bridge.ts';
import {
  buildTreeEntriesFromPaths,
  createEmptyCanvas,
  createEmptyComposition,
  inferVideoNodeKind,
  joinFsPath,
  normalizeRelPath,
  normalizeVoiceDoc,
} from './videoPortShared.ts';

import { resolveDefaultVideoTrack, type TauriVideoAdapterOptions } from './videoSessionTrack.ts';
export { resolveDefaultVideoTrack, type TauriVideoAdapterOptions } from './videoSessionTrack.ts';

export class TauriVideoStudioAdapter implements VideoStudioPort {
  readonly mode = 'tauri' as const;
  readonly capabilities: VideoPortCapabilities = {
    fsCrud: true,
    compositionWrite: true,
    ttsSynthesis: true,
  };

  private readonly threadCache = new Map<string, Promise<string>>();
  private readonly trashIds = new Map<string, string>();
  private readonly options: TauriVideoAdapterOptions;

  constructor(options: TauriVideoAdapterOptions = {}) {
    this.options = options;
  }

  private resolveDefaultTrack(roleId: string): ExecutionTrack {
    return resolveDefaultVideoTrack(this.options, roleId);
  }

  private async ensureSessionCtx(ctx: StudioSessionCtx): Promise<StudioSessionCtx> {
    if (ctx.thread_id) return ctx;
    const roleId = ctx.role_id || 'video_director';
    const employeeId = this.options.activeEmployee?.id;
    const key = JSON.stringify([ctx.workspace_id, ctx.root_path, roleId, employeeId]);
    let pending = this.threadCache.get(key);
    if (!pending) {
      pending = createThread({
        workspace_id: ctx.workspace_id, studio_id: 'video', role_id: roleId,
        employee_id: employeeId, title: '视频导演会话', track: this.resolveDefaultTrack(roleId),
      }).then(handle => handle.thread_id).catch(error => {
        this.threadCache.delete(key);
        throw error;
      });
      this.threadCache.set(key, pending);
    }
    return { ...ctx, role_id: roleId, thread_id: await pending };
  }

  private async callTool<T>(
    ctx: StudioSessionCtx,
    name: string,
    args: Record<string, unknown>,
  ): Promise<T> {
    const resolvedCtx = await this.ensureSessionCtx(ctx);
    const result = await studioCallTool<T & { error?: string }>(
      'video',
      resolvedCtx,
      { name, arguments: args },
    );
    if (!result.ok || !result.content[0]) {
      throw new Error(result.content[0]?.error ?? `工具 ${name} 执行未返回有效结果`);
    }
    return result.content[0];
  }

  async scanWorkspace(ctx: StudioSessionCtx): Promise<WorkspaceScanResult> {
    const [scanRes, listRes] = await Promise.all([
      this.callTool<{ scan: WorkspaceScanResult }>(ctx, 'vw_workspace_scan', {}),
      this.callTool<{
        total_files?: number;
        truncated?: boolean;
        entries?: WorkspaceFileEntry[];
      }>(ctx, 'vw_list_dir', { recursive: true }).catch(() => null),
    ]);
    const scan = scanRes.scan;
    const baseEntries: WorkspaceFileEntry[] =
      Array.isArray(listRes?.entries) && listRes.entries.length > 0
        ? listRes.entries
        : buildTreeEntriesFromPaths(scan.sample_files ?? []);

    const activeSet = new Set(baseEntries.map((e) => normalizeRelPath(e.path)));
    const trashedEntries: WorkspaceFileEntry[] = [];
    for (const [trashKey] of this.trashIds.entries()) {
      const prefix = `${ctx.workspace_id}:`;
      if (!trashKey.startsWith(prefix)) continue;
      const rel = trashKey.slice(prefix.length);
      if (!activeSet.has(rel)) {
        trashedEntries.push({
          path: rel,
          name: rel.split('/').pop() ?? rel,
          dir: false,
          kind: inferVideoNodeKind(rel),
          trashed: true,
        });
      }
    }

    const entries = [...baseEntries, ...trashedEntries];
    const allFilePaths = baseEntries.filter((e) => !e.dir).map((e) => e.path);
    return {
      ...scan,
      total_files: listRes?.total_files ?? scan.total_files,
      truncated: listRes?.truncated ?? scan.truncated,
      sample_files: allFilePaths.length > 0 ? allFilePaths : scan.sample_files,
      entries,
    };
  }

  async readCanvas(ctx: StudioSessionCtx): Promise<VideoCanvasDocument> {
    const { doc } = await this.readCanvasWithHash(ctx);
    return doc;
  }

  async readCanvasWithHash(
    ctx: StudioSessionCtx,
  ): Promise<{ doc: VideoCanvasDocument; hash: string }> {
    const res = await this.callTool<{
      snapshot: { exists: boolean; canvas?: VideoCanvasDocument; hash?: string; error?: string };
    }>(ctx, 'vw_canvas_read', {});
    const snapshot = res.snapshot;
    if (snapshot?.error) throw new Error(snapshot.error);
    if (snapshot?.exists === false) {
      return { doc: createEmptyCanvas(ctx.workspace_id, ctx.workspace_id), hash: 'missing' };
    }
    const doc = snapshot?.canvas;
    if (!snapshot?.exists || !snapshot.hash || !isCanvasDocument(doc)) {
      throw new Error('Invalid canvas.json document or missing revision');
    }
    return { doc, hash: snapshot.hash };
  }

  async saveCanvas(
    ctx: StudioSessionCtx,
    next: VideoCanvasDocument,
    expectedHash?: string,
  ): Promise<{ hash: string; mtime: number }> {
    const payload: VideoCanvasDocument = {
      ...next,
      updatedAt: new Date().toISOString(),
    };
    const res = await this.callTool<{ hash: string; mtime: number }>(
      ctx,
      'vw_node_write',
      {
        path: 'canvas.json',
        text: `${JSON.stringify(payload, null, 2)}\n`,
        create_if_missing: true,
        expected_hash: expectedHash ?? 'missing',
      },
    );
    return { hash: res.hash, mtime: res.mtime };
  }

  async readFile(
    ctx: StudioSessionCtx,
    path: string,
    range?: { start?: number; end?: number },
  ): Promise<VideoFileReadResult> {
    return this.callTool<VideoFileReadResult>(
      ctx,
      'vw_node_read',
      {
        path: normalizeRelPath(path),
        ...(range?.start ? { start: range.start } : {}),
        ...(range?.end ? { end: range.end } : {}),
      },
    );
  }

  async writeFile(
    ctx: StudioSessionCtx,
    args: VideoFileWriteArgs,
  ): Promise<{ path: string; hash: string; mtime: number }> {
    const res = await this.callTool<{ path: string; hash: string; mtime: number }>(
      ctx,
      'vw_node_write',
      {
        path: normalizeRelPath(args.path),
        ...(args.text !== undefined ? { text: args.text } : {}),
        ...(args.patch !== undefined ? { patch: args.patch } : {}),
        ...(args.expected_hash ? { expected_hash: args.expected_hash } : {}),
        ...(args.base_mtime !== undefined ? { base_mtime: args.base_mtime } : {}),
        ...(args.create_if_missing !== undefined ? { create_if_missing: args.create_if_missing } : {}),
      },
    );
    return res;
  }

  async resolveMediaUrl(ctx: StudioSessionCtx, relPath: string): Promise<MediaUrlResolution> {
    const clean = normalizeRelPath(relPath);
    if (!clean || clean.includes('..')) {
      return { ok: false, reason: 'invalid_path', message: '媒体路径不合法' };
    }
    if (ctx.root_path) {
      const abs = joinFsPath(ctx.root_path, clean);
      const url = convertFileSrc(abs);
      if (url) {
        return { ok: true, url };
      }
    }
    return {
      ok: false,
      reason: 'protocol_unavailable',
      message: '本地媒体流协议未启用，暂以占位预览显示',
    };
  }

  async readComposition(
    ctx: StudioSessionCtx,
    path: string,
  ): Promise<{ doc: CompositionDocument; hash: string; persistedWritable: boolean }> {
    const norm = normalizeRelPath(path);
    const read = await this.readFile(ctx, norm);
    const parsed = JSON.parse(read.text) as CompositionDocument;
    return { doc: parsed, hash: read.hash, persistedWritable: true };
  }

  async saveComposition(
    ctx: StudioSessionCtx,
    path: string,
    doc: CompositionDocument,
    expectedHash?: string,
  ): Promise<{ persisted: boolean; hash: string; message?: string }> {
    const norm = normalizeRelPath(path);
    const res = await this.callTool<{ hash: string }>(
      ctx,
      'vw_composition_write',
      {
        path: norm,
        composition: doc,
        expected_hash: expectedHash ?? 'missing',
        create_if_missing: true,
      },
    );
    return {
      persisted: true,
      hash: res.hash,
      message: '成片合成已保存',
    };
  }

  async mutateTree(ctx: StudioSessionCtx, op: WorkspaceFsOp): Promise<void> {
    if (op.op === 'mkdir') {
      await this.callTool(
        ctx,
        'vw_file_ops',
        { action: 'mkdir', path: normalizeRelPath(op.path) },
      );
      return;
    }
    if (op.op === 'create') {
      const norm = normalizeRelPath(op.path);
      if (norm.toLowerCase().endsWith('.composition.json')) {
        await this.callTool(
          ctx,
          'vw_composition_write',
          {
            path: norm,
            composition: createEmptyComposition(norm.split('/').pop() ?? '新建合成'),
            expected_hash: 'missing', create_if_missing: true,
          },
        );
      } else if (norm.toLowerCase().endsWith('.voice.json')) {
        const title = norm.split('/').pop()?.replace(/\.voice\.json$/i, '') || '新建配音';
        const emptyVoice: VoiceDocument = {
          version: 1,
          title,
          voice: null,
          sentences: [],
          audio: null,
          updatedAt: new Date().toISOString(),
        };
        await this.callTool(
          ctx,
          'vw_node_write',
          {
            path: norm,
            text: `${JSON.stringify(emptyVoice, null, 2)}\n`,
            expected_hash: 'missing', create_if_missing: true,
          },
        );
      } else {
        await this.callTool(
          ctx,
          'vw_node_write',
          { path: norm, text: op.text ?? '', expected_hash: 'missing', create_if_missing: true },
        );
      }
      return;
    }
    if (op.op === 'rename') {
      const src = normalizeRelPath(op.path);
      const parent = src.includes('/') ? `${src.slice(0, src.lastIndexOf('/'))}/` : '';
      const targetPath = normalizeRelPath(`${parent}${op.name}`);
      await this.callTool(
        ctx,
        'vw_file_ops',
        { action: 'rename', path: src, target_path: targetPath },
      );
      return;
    }
    if (op.op === 'move') {
      await this.callTool(
        ctx,
        'vw_file_ops',
        {
          action: 'move',
          path: normalizeRelPath(op.from),
          target_path: normalizeRelPath(op.to),
        },
      );
      return;
    }
    if (op.op === 'remove') {
      const norm = normalizeRelPath(op.path);
      const res = await this.callTool<{ trash_id?: string }>(
        ctx,
        'vw_file_ops',
        { action: 'delete', path: norm },
      );
      if (res.trash_id) {
        this.trashIds.set(`${ctx.workspace_id}:${norm}`, res.trash_id);
      }
      return;
    }
    if (op.op === 'restore') {
      const norm = normalizeRelPath(op.path);
      const key = `${ctx.workspace_id}:${norm}`;
      const trashId = this.trashIds.get(key);
      await this.callTool(
        ctx,
        'vw_file_ops',
        {
          action: 'restore',
          path: norm,
          ...(trashId ? { trash_id: trashId } : {}),
        },
      );
      this.trashIds.delete(key);
    }
  }

  async readVoice(ctx: StudioSessionCtx, path: string): Promise<{ doc: VoiceDocument; revision: string }> {
    const norm = normalizeRelPath(path);
    const res = await this.readFile(ctx, norm);
    const parsed = JSON.parse(res.text);
    const doc = normalizeVoiceDoc(parsed, norm.split('/').pop() ?? '旁白配音');
    return { doc, revision: res.hash };
  }

  async updateVoice(
    ctx: StudioSessionCtx,
    args: VoiceUpdateArgs,
  ): Promise<{ doc: VoiceDocument; revision: string; duration: number }> {
    const strictPatch: VoiceUpdateArgs['patch'] = {
      ...(args.patch.title !== undefined ? { title: args.patch.title } : {}),
      ...(args.patch.voice !== undefined ? { voice: args.patch.voice } : {}),
      ...(args.patch.sentences !== undefined
        ? {
            sentences: args.patch.sentences.map((s) => ({
              id: s.id,
              text: s.text,
              ...(s.voice ? { voice: s.voice } : {}),
              ...(s.gapAfter !== undefined ? { gapAfter: s.gapAfter } : {}),
            })),
          }
        : {}),
    };
    const res = await this.callTool<{
      revision: string;
      duration: number;
      document: VoiceDocument;
    }>(
      ctx,
      'vw_voice_update',
      {
        path: normalizeRelPath(args.path),
        ...(args.revision ? { revision: args.revision } : {}),
        patch: strictPatch,
      },
    );
    return {
      doc: res.document,
      revision: res.revision,
      duration: res.duration,
    };
  }

  async synthesizeVoice(
    ctx: StudioSessionCtx,
    path: string,
    sentenceIds?: string[],
  ): Promise<{ supported: boolean; message: string; doc?: VoiceDocument }> {
    const norm = normalizeRelPath(path);
    const res = await this.callTool<{
      message?: string;
      synthesized_count?: number;
      document?: VoiceDocument;
      doc?: VoiceDocument;
    }>(
      ctx,
      'vw_synthesize_voice',
      {
        path: norm,
        ...(sentenceIds && sentenceIds.length > 0 ? { sentence_ids: sentenceIds } : {}),
      },
    );
    const doc = res.document ?? res.doc;
    return {
      supported: true,
      message:
        res.message ??
        (typeof res.synthesized_count === 'number'
          ? `已完成 ${res.synthesized_count} 句配音合成`
          : '已完成逐句配音合成'),
      ...(doc ? { doc: normalizeVoiceDoc(doc, norm.split('/').pop() ?? '旁白配音') } : {}),
    };
  }

  async generateImage(
    ctx: StudioSessionCtx,
    req: MediaImageGenerateRequest,
  ): Promise<MediaToolGenerationResult> {
    const outputRelPath = normalizeRelPath(req.outputRelPath);
    const res = await this.callTool<Record<string, unknown>>(
      ctx,
      'vw_generate_image',
      {
        output_rel_path: outputRelPath,
        prompt: req.prompt,
        ...(req.poolId ? { pool_id: req.poolId } : {}),
        ...(req.model ? { model: req.model } : {}),
        ...(req.aspectRatio ? { aspect_ratio: req.aspectRatio } : {}),
        ...(req.width !== undefined ? { width: req.width } : {}),
        ...(req.height !== undefined ? { height: req.height } : {}),
        ...(req.referencePaths?.length
          ? { reference_paths: req.referencePaths.map(normalizeRelPath) }
          : {}),
        ...(req.extraArgs ?? {}),
      },
    );
    return {
      jobId: typeof res.job_id === 'string' ? res.job_id : undefined,
      outputRelPath:
        typeof res.output_rel_path === 'string' ? res.output_rel_path : outputRelPath,
      status: typeof res.status === 'string' ? res.status : 'completed',
      message: typeof res.message === 'string' ? res.message : undefined,
      raw: res,
    };
  }

  async generateVideo(
    ctx: StudioSessionCtx,
    req: MediaVideoGenerateRequest,
  ): Promise<MediaToolGenerationResult> {
    const outputRelPath = normalizeRelPath(req.outputRelPath);
    const res = await this.callTool<Record<string, unknown>>(
      ctx,
      'vw_generate_video',
      {
        output_rel_path: outputRelPath,
        prompt: req.prompt,
        ...(req.poolId ? { pool_id: req.poolId } : {}),
        ...(req.model ? { model: req.model } : {}),
        ...(req.durationSec !== undefined ? { duration_sec: req.durationSec } : {}),
        ...(req.fps !== undefined ? { fps: req.fps } : {}),
        ...(req.aspectRatio ? { aspect_ratio: req.aspectRatio } : {}),
        ...(req.referencePaths?.length
          ? { reference_paths: req.referencePaths.map(normalizeRelPath) }
          : {}),
        ...(req.extraArgs ?? {}),
      },
    );
    return {
      jobId: typeof res.job_id === 'string' ? res.job_id : undefined,
      outputRelPath:
        typeof res.output_rel_path === 'string' ? res.output_rel_path : outputRelPath,
      status: typeof res.status === 'string' ? res.status : 'completed',
      message: typeof res.message === 'string' ? res.message : undefined,
      raw: res,
    };
  }

  listRecentMediaJobs(
    workspaceId?: string | null,
    limit?: number,
  ): Promise<MediaJobTelemetry[]> {
    return fetchRecentMediaJobs(workspaceId ?? null, limit ?? null);
  }

  async listDrivers(ctx: StudioSessionCtx): Promise<MediaDriverDescriptor[]> {
    const res = await this.callTool<{ drivers?: MediaDriverDescriptor[] }>(
      ctx,
      'vw_drivers_list',
      {},
    );
    return Array.isArray(res.drivers) ? res.drivers : [];
  }

  async getExportStatus(
    ctx: StudioSessionCtx,
    jobId?: string,
  ): Promise<{ jobs: RenderJob[]; stats: RenderQueueStats }> {
    type RawExportJob = {
      job_id: string;
      deliverable_id?: string;
      workspace_id: string;
      status: RenderJob['state'];
      output_rel_path?: string | null;
      progress?: number;
      stage?: string;
      error?: string | null;
    };
    const res = await this.callTool<{
      job?: RawExportJob | null;
      jobs?: RawExportJob[];
      stats: RenderQueueStats;
    }>(ctx, 'vw_export_status', jobId ? { job_id: jobId } : {},
    );
    const rawList = Array.isArray(res.jobs)
      ? res.jobs
      : res.job
        ? [res.job]
        : [];
    return {
      stats: res.stats ?? { limit: 2, active: 0, queued: 0, completed: 0 },
      jobs: rawList.map((j) => ({
        id: j.job_id,
        project_id: j.deliverable_id ?? j.workspace_id,
        state: j.status,
        deliverable_id: j.deliverable_id,
        output_rel_path: j.output_rel_path ?? null,
        progress: j.progress,
        stage: j.stage,
        error: j.error ?? null,
      })),
    };
  }

  async enqueueExport(ctx: StudioSessionCtx, req: VideoExportRequest): Promise<{ job: RenderJob }> {
    const jobId = crypto.randomUUID();
    const safeOut =
      req.outputRelPath && req.outputRelPath.trim()
        ? normalizeRelPath(req.outputRelPath)
        : `exports/${req.deliverableId || 'output'}.${req.format || 'mp4'}`;
    const compositionId =
      normalizeRelPath(req.compositionPath).replace(/\.composition\.json$/i, '') || 'main';
    await this.callTool(
      ctx,
      'vw_export_render',
      {
        job_id: jobId,
        deliverable_id: req.deliverableId,
        composition_id: compositionId,
        output_rel_path: safeOut,
        ...(Number.isFinite(req.width) && req.width >= 16 ? { width: Math.round(req.width) } : {}),
        ...(Number.isFinite(req.height) && req.height >= 16 ? { height: Math.round(req.height) } : {}),
        ...(Number.isFinite(req.fps) && req.fps > 0 ? { fps: req.fps } : {}),
        ...(req.format ? { format: req.format } : {}),
        wait: false,
      },
    );
    return {
      job: {
        id: jobId,
        project_id: req.deliverableId,
        state: 'queued',
        deliverable_id: req.deliverableId,
        output_rel_path: safeOut,
      },
    };
  }

  async cancelExport(
    ctx: StudioSessionCtx,
    jobId: string,
    state: RenderJob['state'],
  ): Promise<RenderJob[]> {
    if (state === 'queued') {
      return cancelQueuedRender(jobId);
    }
    await this.callTool(ctx, 'vw_export_cancel', { job_id: jobId });
    const updated = await this.getExportStatus(ctx);
    return updated.jobs;
  }

  evaluateQa(projectId: string, methodId: string, version: number): Promise<QaGateReport> {
    return evaluateQaGate(projectId, methodId, version);
  }

  scanLegacyLibrary(ctx: StudioSessionCtx): Promise<LegacyInventory> {
    return scanLegacyAssets(ctx.workspace_id, ctx.thread_id || undefined);
  }

  importLegacyAssets(ids: string[], ctx?: StudioSessionCtx): Promise<LegacyInventory> {
    return importLegacyAssets(ids, ctx?.workspace_id, ctx?.thread_id || undefined);
  }
}
