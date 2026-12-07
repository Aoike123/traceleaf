/**
 * Native Video Studio Port & Adapters:
 * - `TauriVideoStudioAdapter`: real `studio_call_tool` IPC + lazy thread hydration + honest capability guards
 * - `ExternalSeedVideoAdapter`: loads `src/lib/seeds/*.json` with full in-memory FS CRUD & WebAudio WAV synthesis
 * - `UnconnectedVideoStudioAdapter`: clean empty fallback when neither Tauri nor matching seed is present
 */
import type {
  LegacyInventory,
  QaGateReport,
  RenderJob,
  StudioSessionCtx,
  StudioToolCallResult,
} from '../../../contracts/os.ts';
import type {
  CompositionDocument,
  MediaDriverDescriptor,
  MediaUrlResolution,
  RenderQueueStats,
  VideoCanvasDocument,
  VideoExportRequest,
  VideoFileReadResult,
  VideoFileWriteArgs,
  VideoNodeKind,
  VideoPortCapabilities,
  VideoProjectSeed,
  VideoStudioPort,
  VoiceDocument,
  VoiceSentence,
  VoiceTimbreId,
  VoiceUpdateArgs,
  WorkspaceFileEntry,
  WorkspaceFsOp,
  WorkspaceScanResult,
} from '../../../contracts/video-studio.ts';
import {
  cancelQueuedRender,
  createThread,
  evaluateQaGate,
  importLegacyAssets,
  invokeKernel,
  scanLegacyAssets,
} from '../../../lib/bridge.ts';
import { loadVideoProjectSeed, loadVideoWorkspacesSeed } from '../../../lib/external-seeds.ts';

function getTauriConvertFileSrc(): ((filePath: string, protocol?: string) => string) | undefined {
  if (typeof window === 'undefined') return undefined;
  const internals = (
    window as unknown as {
      __TAURI_INTERNALS__?: {
        convertFileSrc?: (filePath: string, protocol?: string) => string;
      };
    }
  ).__TAURI_INTERNALS__;
  return typeof internals?.convertFileSrc === 'function' ? internals.convertFileSrc : undefined;
}

export function inferVideoNodeKind(relPath: string): VideoNodeKind {
  const lower = relPath.toLowerCase();
  if (lower.endsWith('.composition.json')) return 'composition';
  if (lower.endsWith('.voice.json')) return 'voice';
  const ext = lower.split('.').pop() ?? '';
  if (['png', 'jpg', 'jpeg', 'webp', 'gif', 'svg', 'avif'].includes(ext)) return 'image';
  if (['mp4', 'webm', 'mov', 'mkv'].includes(ext)) return 'video';
  if (['wav', 'mp3', 'flac', 'm4a', 'ogg', 'aac'].includes(ext)) return 'audio';
  if (['md', 'markdown'].includes(ext)) return 'md';
  if (['srt', 'vtt', 'ass', 'ssa'].includes(ext)) return 'subtitle';
  if (['txt', 'json', 'yaml', 'yml', 'toml', 'ini', 'log'].includes(ext)) return 'text';
  return 'file';
}

function normalizeRelPath(p: string): string {
  return p.replace(/\\/g, '/').replace(/^\/+/, '').replace(/\/+/g, '/');
}

function joinFsPath(root: string, rel: string): string {
  const cleanRel = normalizeRelPath(rel);
  if (root.includes('\\')) {
    return `${root.replace(/[\\\/]+$/, '')}\\${cleanRel.replace(/\//g, '\\')}`;
  }
  return `${root.replace(/\/+$/, '')}/${cleanRel}`;
}

async function computeHashHex(text: string): Promise<string> {
  if (typeof crypto !== 'undefined' && crypto.subtle && typeof TextEncoder !== 'undefined') {
    const buf = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
    return Array.from(new Uint8Array(buf))
      .map((b) => b.toString(16).padStart(2, '0'))
      .join('');
  }
  let h = 2166136261;
  for (let i = 0; i < text.length; i += 1) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0).toString(16).padStart(64, '0');
}

function synthesizeWavBlobUrl(text: string, timbreId?: VoiceTimbreId | null): {
  url: string;
  duration: number;
  sampleRate: number;
} {
  const sampleRate = 24000;
  const chars = Math.max(4, text.trim().length);
  const duration = Math.min(24, Math.max(1.4, Number((chars * 0.22).toFixed(2))));
  const totalSamples = Math.floor(sampleRate * duration);
  const dataBytes = totalSamples * 2;
  const buffer = new ArrayBuffer(44 + dataBytes);
  const view = new DataView(buffer);

  const writeStr = (offset: number, s: string) => {
    for (let i = 0; i < s.length; i += 1) {
      view.setUint8(offset + i, s.charCodeAt(i));
    }
  };
  writeStr(0, 'RIFF');
  view.setUint32(4, 36 + dataBytes, true);
  writeStr(8, 'WAVE');
  writeStr(12, 'fmt ');
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  writeStr(36, 'data');
  view.setUint32(40, dataBytes, true);

  const seed = timbreId ? timbreId.charCodeAt(2) + timbreId.charCodeAt(3) : 110;
  const baseFreq = 130 + (seed % 7) * 24;
  for (let i = 0; i < totalSamples; i += 1) {
    const t = i / sampleRate;
    const syllablePulse = 0.45 + 0.55 * Math.max(0, Math.sin(t * Math.PI * 3.8));
    const fadeIn = Math.min(1, t / 0.04);
    const fadeOut = Math.min(1, (duration - t) / 0.08);
    const carrier =
      0.55 * Math.sin(2 * Math.PI * baseFreq * t) +
      0.28 * Math.sin(2 * Math.PI * (baseFreq * 1.98) * t) +
      0.12 * Math.sin(2 * Math.PI * (baseFreq * 3.02) * t);
    const sample = Math.max(-0.9, Math.min(0.9, carrier * syllablePulse * fadeIn * fadeOut * 0.28));
    view.setInt16(44 + i * 2, Math.round(sample * 32767), true);
  }

  const blob = new Blob([buffer], { type: 'audio/wav' });
  const url = typeof URL !== 'undefined' && typeof URL.createObjectURL === 'function'
    ? URL.createObjectURL(blob)
    : '';
  return { url, duration, sampleRate };
}

function createEmptyCanvas(projectId: string, title: string): VideoCanvasDocument {
  return {
    version: 1,
    projectId,
    title,
    rootComposition: 'main.composition.json',
    viewport: { x: 40, y: 40, k: 1 },
    nodes: [],
    edges: [],
    groups: [],
    comments: [],
    references: [],
    productSources: {},
    updatedAt: new Date().toISOString(),
  };
}

function createEmptyComposition(name = '主成片'): CompositionDocument {
  return {
    version: 1,
    id: `comp_${Date.now()}`,
    name,
    width: 1920,
    height: 1080,
    fps: 30,
    duration: 30,
    sources: {},
    tracks: [
      { id: 'trk_v1', label: '主画面 V1', kind: 'video', color: '#8E96A4', order: 1 },
      { id: 'trk_voice', label: '旁白配音 A1', kind: 'voice', color: '#38A39D', order: 2 },
    ],
    layers: [],
  };
}

function normalizeVoiceDoc(raw: unknown, fallbackTitle: string): VoiceDocument {
  const obj = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  const rawSentences = Array.isArray(obj.sentences) ? obj.sentences : [];
  const sentences: VoiceSentence[] = rawSentences.map((s, idx) => {
    const r = s && typeof s === 'object' ? (s as Record<string, unknown>) : {};
    const state =
      r.state === 'ready' || r.state === 'stale' || r.state === 'failed' ? r.state : 'empty';
    return {
      id: typeof r.id === 'string' && r.id ? r.id : `s_${idx + 1}`,
      text: typeof r.text === 'string' ? r.text : '',
      ...(typeof r.voice === 'string' && /^m_[0-9a-f]{32}$/.test(r.voice)
        ? { voice: r.voice as VoiceTimbreId }
        : {}),
      ...(typeof r.gapAfter === 'number' && Number.isFinite(r.gapAfter)
        ? { gapAfter: Math.max(0, Math.min(60, r.gapAfter)) }
        : {}),
      state,
      ...(typeof r.error === 'string' ? { error: r.error } : {}),
      audio: (r.audio as VoiceSentence['audio']) ?? null,
      ...(typeof r.recognized === 'string' ? { recognized: r.recognized } : {}),
      ...(Array.isArray(r.diff) ? { diff: r.diff as VoiceSentence['diff'] } : {}),
      ...(Array.isArray(r.words) ? { words: r.words as VoiceSentence['words'] } : {}),
    };
  });
  return {
    version: 1,
    title: typeof obj.title === 'string' && obj.title.trim() ? obj.title : fallbackTitle,
    voice:
      typeof obj.voice === 'string' && /^m_[0-9a-f]{32}$/.test(obj.voice)
        ? (obj.voice as VoiceTimbreId)
        : null,
    sentences,
    audio: (obj.audio as VoiceDocument['audio']) ?? null,
    updatedAt:
      typeof obj.updatedAt === 'string' && obj.updatedAt ? obj.updatedAt : new Date().toISOString(),
  };
}

function buildTreeEntriesFromPaths(paths: string[]): WorkspaceFileEntry[] {
  const dirs = new Set<string>();
  const entries: WorkspaceFileEntry[] = [];
  const seenFiles = new Set<string>();
  for (const raw of paths) {
    const rel = normalizeRelPath(raw);
    if (!rel || seenFiles.has(rel)) continue;
    seenFiles.add(rel);
    const parts = rel.split('/');
    for (let i = 1; i < parts.length; i += 1) {
      const dirPath = parts.slice(0, i).join('/');
      if (!dirs.has(dirPath)) {
        dirs.add(dirPath);
        entries.push({
          path: dirPath,
          name: parts[i - 1],
          dir: true,
        });
      }
    }
    entries.push({
      path: rel,
      name: parts[parts.length - 1],
      dir: false,
      kind: inferVideoNodeKind(rel),
    });
  }
  return entries.sort((a, b) => {
    if (a.dir !== b.dir) return a.dir ? -1 : 1;
    return a.path.localeCompare(b.path, 'zh-Hans-CN');
  });
}

/* ---------- 1. TauriVideoStudioAdapter ---------- */

export class TauriVideoStudioAdapter implements VideoStudioPort {
  readonly mode = 'tauri' as const;
  readonly capabilities: VideoPortCapabilities = {
    fsCrud: true,
    compositionWrite: true,
    ttsSynthesis: false,
  };

  private readonly threadCache = new Map<string, string>();
  private readonly trashIds = new Map<string, string>();

  private async ensureSessionCtx(ctx: StudioSessionCtx, write: boolean): Promise<StudioSessionCtx> {
    const roleId = ctx.role_id || 'director';
    const normalizedCtx: StudioSessionCtx = { ...ctx, role_id: roleId };
    if (!write) return normalizedCtx;
    const cacheKey = `${normalizedCtx.workspace_id}:${roleId}`;
    const cached = this.threadCache.get(cacheKey);
    if (cached) {
      return { ...normalizedCtx, thread_id: cached };
    }
    if (
      normalizedCtx.thread_id &&
      !normalizedCtx.thread_id.startsWith('video-inspection') &&
      !normalizedCtx.thread_id.startsWith('thr_preview_')
    ) {
      this.threadCache.set(cacheKey, normalizedCtx.thread_id);
      return normalizedCtx;
    }
    const created = await createThread({
      workspace_id: normalizedCtx.workspace_id,
      studio_id: 'video',
      role_id: roleId,
      title: '视频导演会话',
      track: {
        track: 'native',
        pool_id: 'pool_api_sticky',
        model: 'gpt-5.4',
        reasoning_effort: null,
      },
    });
    this.threadCache.set(cacheKey, created.thread_id);
    return { ...normalizedCtx, thread_id: created.thread_id };
  }

  private async callTool<T>(
    ctx: StudioSessionCtx,
    name: string,
    args: Record<string, unknown>,
    write: boolean,
  ): Promise<T> {
    const resolvedCtx = await this.ensureSessionCtx(ctx, write);
    const result = await invokeKernel<StudioToolCallResult<T & { error?: string }>>(
      'studio_call_tool',
      {
        studioId: 'video',
        ctx: resolvedCtx,
        call: {
          call_id: crypto.randomUUID(),
          name,
          arguments: args,
        },
      },
      () => {
        throw new Error('视频内核未连接');
      },
    );
    if (!result.ok || !result.content[0]) {
      throw new Error(result.content[0]?.error ?? `工具 ${name} 执行未返回有效结果`);
    }
    return result.content[0];
  }

  async scanWorkspace(ctx: StudioSessionCtx): Promise<WorkspaceScanResult> {
    const [scanRes, listRes] = await Promise.all([
      this.callTool<{ scan: WorkspaceScanResult }>(ctx, 'vw_workspace_scan', {}, false),
      this.callTool<{
        total_files?: number;
        truncated?: boolean;
        entries?: WorkspaceFileEntry[];
      }>(ctx, 'vw_list_dir', { recursive: true }, false).catch(() => null),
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
    const res = await this.callTool<{
      snapshot: { exists: boolean; canvas?: VideoCanvasDocument; error?: string };
    }>(ctx, 'vw_canvas_read', {}, false);
    if (res.snapshot?.exists && res.snapshot.canvas) {
      return res.snapshot.canvas;
    }
    return createEmptyCanvas(ctx.workspace_id, ctx.workspace_id);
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
        ...(expectedHash ? { expected_hash: expectedHash } : {}),
      },
      true,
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
      false,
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
      true,
    );
    return res;
  }

  async resolveMediaUrl(ctx: StudioSessionCtx, relPath: string): Promise<MediaUrlResolution> {
    const clean = normalizeRelPath(relPath);
    if (!clean || clean.includes('..')) {
      return { ok: false, reason: 'invalid_path', message: '媒体路径不合法' };
    }
    const converter = getTauriConvertFileSrc();
    if (converter && ctx.root_path) {
      const abs = joinFsPath(ctx.root_path, clean);
      return { ok: true, url: converter(abs) };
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
        ...(expectedHash ? { expected_hash: expectedHash } : {}),
        create_if_missing: true,
      },
      true,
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
        true,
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
            create_if_missing: true,
          },
          true,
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
            create_if_missing: true,
          },
          true,
        );
      } else {
        await this.callTool(
          ctx,
          'vw_node_write',
          { path: norm, text: op.text ?? '', create_if_missing: true },
          true,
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
        true,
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
        true,
      );
      return;
    }
    if (op.op === 'remove') {
      const norm = normalizeRelPath(op.path);
      const res = await this.callTool<{ trash_id?: string }>(
        ctx,
        'vw_file_ops',
        { action: 'delete', path: norm },
        true,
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
        true,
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
      true,
    );
    return {
      doc: res.document,
      revision: res.revision,
      duration: res.duration,
    };
  }

  async synthesizeVoice(): Promise<{ supported: boolean; message: string }> {
    return {
      supported: false,
      message: '配音合成需通过右侧「助手」派发，或等待媒体驱动直连工具接入',
    };
  }

  async listDrivers(ctx: StudioSessionCtx): Promise<MediaDriverDescriptor[]> {
    try {
      const res = await this.callTool<{ drivers?: MediaDriverDescriptor[] }>(
        ctx,
        'vw_drivers_list',
        {},
        false,
      );
      if (Array.isArray(res.drivers) && res.drivers.length > 0) {
        return res.drivers;
      }
    } catch {
      // Fallback to catalog descriptors if driver listing fails
    }
    const catalog = await loadVideoWorkspacesSeed().catch(() => null);
    return catalog?.drivers ?? [];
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
    }>(ctx, 'vw_export_status', jobId ? { job_id: jobId } : {}, false);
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
        wait: false,
      },
      true,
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
    await this.callTool(ctx, 'vw_export_cancel', { job_id: jobId }, true);
    const updated = await this.getExportStatus(ctx);
    return updated.jobs;
  }

  evaluateQa(projectId: string, methodId: string, version: number): Promise<QaGateReport> {
    return evaluateQaGate(projectId, methodId, version);
  }

  scanLegacyLibrary(): Promise<LegacyInventory> {
    return scanLegacyAssets();
  }

  importLegacyAssets(ids: string[]): Promise<LegacyInventory> {
    return importLegacyAssets(ids);
  }
}

/* ---------- 2. ExternalSeedVideoAdapter (Browser Standalone Mode) ---------- */

interface SeedStoreState {
  seed: VideoProjectSeed;
  hashes: Map<string, string>;
  jobs: RenderJob[];
  blobUrls: Map<string, string>;
  assetPreviewUrls: Map<string, string>;
  legacy: LegacyInventory | null;
}

export class ExternalSeedVideoAdapter implements VideoStudioPort {
  readonly mode = 'standalone-seed' as const;
  readonly capabilities: VideoPortCapabilities = {
    fsCrud: true,
    compositionWrite: true,
    ttsSynthesis: true,
  };

  private readonly projects = new Map<string, Promise<SeedStoreState>>();

  private async ensureProject(ctx: StudioSessionCtx): Promise<SeedStoreState> {
    const key = ctx.workspace_id || ctx.root_path || 'default';
    const existing = this.projects.get(key);
    if (existing) return existing;
    const project = this.loadProject(ctx);
    this.projects.set(key, project);
    try {
      return await project;
    } catch (error) {
      this.projects.delete(key);
      throw error;
    }
  }

  private async loadProject(ctx: StudioSessionCtx): Promise<SeedStoreState> {
    const catalog = await loadVideoWorkspacesSeed().catch(() => null);
    const matched = catalog?.projects.find(
      (p) => p.workspaceId === ctx.workspace_id || p.id === ctx.workspace_id || p.rootPath === ctx.root_path,
    );
    const projectId = matched?.id ?? (ctx.workspace_id.includes('brief') ? 'ai-brief-main' : 'spring-launch-60s');
    const seed = await loadVideoProjectSeed(projectId);
    const hashes = new Map<string, string>();
    for (const [path, text] of Object.entries(seed.textFiles)) {
      hashes.set(normalizeRelPath(path), await computeHashHex(text));
    }
    for (const [path, comp] of Object.entries(seed.compositions)) {
      hashes.set(normalizeRelPath(path), await computeHashHex(JSON.stringify(comp)));
    }
    for (const [path, voice] of Object.entries(seed.voiceDocs)) {
      hashes.set(normalizeRelPath(path), await computeHashHex(JSON.stringify(voice)));
    }
    hashes.set('canvas.json', await computeHashHex(JSON.stringify(seed.canvas)));

    return {
      seed,
      hashes,
      jobs: [],
      blobUrls: new Map(),
      assetPreviewUrls: new Map(),
      legacy: catalog?.legacyInventory ? structuredClone(catalog.legacyInventory) : null,
    };
  }

  async placeLibraryAsset(
    workspaceId: string,
    path: string,
    kind: VideoNodeKind,
    manifest: Record<string, unknown>,
    preview: string | undefined,
  ): Promise<void> {
    const ctx: StudioSessionCtx = {
      studio_id: 'video', workspace_id: workspaceId, root_path: '', thread_id: '', role_id: 'reader',
    };
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(path);
    await this.writeFile(ctx, { path: norm, text: JSON.stringify(manifest, null, 2) });
    const file = store.seed.files.find((item) => item.path === norm);
    if (file) {
      file.kind = kind;
      file.trashed = false;
    }
    if (preview) store.assetPreviewUrls.set(norm, preview);
    else store.assetPreviewUrls.delete(norm);
  }

  async scanWorkspace(ctx: StudioSessionCtx): Promise<WorkspaceScanResult> {
    const store = await this.ensureProject(ctx);
    const byExt: Record<string, number> = {};
    const activeFiles = store.seed.files.filter((f) => !f.dir && !f.trashed);
    for (const f of activeFiles) {
      const dot = f.name.lastIndexOf('.');
      const ext = dot > 0 ? f.name.slice(dot).toLowerCase() : '(no_ext)';
      byExt[ext] = (byExt[ext] ?? 0) + 1;
    }
    return {
      root_path: store.seed.workspace.rootPath,
      has_canvas: true,
      total_files: activeFiles.length,
      truncated: false,
      by_extension: byExt,
      sample_files: activeFiles.map((f) => f.path),
      state_hash: store.hashes.get('canvas.json')?.slice(0, 16) ?? 'seed_state',
      entries: structuredClone(store.seed.files),
    };
  }

  async readCanvas(ctx: StudioSessionCtx): Promise<VideoCanvasDocument> {
    const store = await this.ensureProject(ctx);
    return structuredClone(store.seed.canvas);
  }

  async saveCanvas(
    ctx: StudioSessionCtx,
    next: VideoCanvasDocument,
  ): Promise<{ hash: string; mtime: number }> {
    const store = await this.ensureProject(ctx);
    const updated: VideoCanvasDocument = {
      ...structuredClone(next),
      updatedAt: new Date().toISOString(),
    };
    store.seed.canvas = updated;
    const hash = await computeHashHex(JSON.stringify(updated));
    store.hashes.set('canvas.json', hash);
    return { hash, mtime: Date.now() };
  }

  async readFile(ctx: StudioSessionCtx, path: string): Promise<VideoFileReadResult> {
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(path);
    let text = store.seed.textFiles[norm];
    if (text === undefined && store.seed.compositions[norm]) {
      text = JSON.stringify(store.seed.compositions[norm], null, 2);
    }
    if (text === undefined && store.seed.voiceDocs[norm]) {
      text = JSON.stringify(store.seed.voiceDocs[norm], null, 2);
    }
    if (text === undefined) {
      throw new Error(`未找到文件：${norm}`);
    }
    const kind = inferVideoNodeKind(norm);
    const lines = text.split('\n');
    const hash = store.hashes.get(norm) ?? (await computeHashHex(text));
    store.hashes.set(norm, hash);
    return {
      path: norm,
      text,
      total_lines: lines.length,
      start: 1,
      end: lines.length,
      hash,
      mtime: Date.now(),
      node_type: kind,
      editable: kind !== 'composition' && kind !== 'image' && kind !== 'video' && kind !== 'audio',
    };
  }

  async writeFile(
    ctx: StudioSessionCtx,
    args: VideoFileWriteArgs,
  ): Promise<{ path: string; hash: string; mtime: number }> {
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(args.path);
    const currentHash = store.hashes.get(norm);
    if (args.expected_hash && currentHash && args.expected_hash !== currentHash) {
      throw new Error(`写入冲突：${norm} 已被其他操作更新`);
    }
    let nextText = args.text ?? store.seed.textFiles[norm] ?? '';
    if (args.patch?.length) {
      for (const p of args.patch) {
        nextText = nextText.replace(p.oldText, p.newText);
      }
    }
    store.seed.textFiles[norm] = nextText;
    if (!store.seed.files.some((f) => f.path === norm)) {
      store.seed.files.push({
        path: norm,
        name: norm.split('/').pop() ?? norm,
        dir: false,
        kind: inferVideoNodeKind(norm),
        sizeBytes: nextText.length,
      });
    }
    const hash = await computeHashHex(nextText);
    store.hashes.set(norm, hash);
    return { path: norm, hash, mtime: Date.now() };
  }

  async resolveMediaUrl(ctx: StudioSessionCtx, relPath: string): Promise<MediaUrlResolution> {
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(relPath);
    const assetPreview = store.assetPreviewUrls.get(norm);
    if (assetPreview) return { ok: true, url: assetPreview };
    const cachedBlob = store.blobUrls.get(norm);
    if (cachedBlob) {
      return { ok: true, url: cachedBlob, mimeType: 'audio/wav' };
    }
    const preview = store.seed.mediaPreviews[norm];
    if (preview?.svgMarkup) {
      const url = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(preview.svgMarkup)}`;
      return { ok: true, url, mimeType: 'image/svg+xml' };
    }
    if (preview?.kind === 'audio' || norm.endsWith('.wav')) {
      const synth = synthesizeWavBlobUrl(preview?.title || norm, null);
      if (synth.url) {
        store.blobUrls.set(norm, synth.url);
        return { ok: true, url: synth.url, mimeType: 'audio/wav' };
      }
    }
    if (preview) {
      return {
        ok: false,
        reason: 'protocol_unavailable',
        message: '本地示例媒体文件使用矢量缩略预览',
      };
    }
    return { ok: false, reason: 'not_found', message: `未找到媒体预览：${norm}` };
  }

  async readComposition(
    ctx: StudioSessionCtx,
    path: string,
  ): Promise<{ doc: CompositionDocument; hash: string; persistedWritable: boolean }> {
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(path);
    const doc = store.seed.compositions[norm] ?? createEmptyComposition(norm);
    const hash = store.hashes.get(norm) ?? (await computeHashHex(JSON.stringify(doc)));
    return { doc: structuredClone(doc), hash, persistedWritable: true };
  }

  async saveComposition(
    ctx: StudioSessionCtx,
    path: string,
    doc: CompositionDocument,
  ): Promise<{ persisted: boolean; hash: string; message?: string }> {
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(path);
    store.seed.compositions[norm] = structuredClone(doc);
    const hash = await computeHashHex(JSON.stringify(doc));
    store.hashes.set(norm, hash);
    return { persisted: true, hash, message: '成片合成已保存' };
  }

  async readVoice(ctx: StudioSessionCtx, path: string): Promise<{ doc: VoiceDocument; revision: string }> {
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(path);
    const raw = store.seed.voiceDocs[norm];
    const doc = normalizeVoiceDoc(raw, norm.split('/').pop()?.replace('.voice.json', '') ?? '旁白配音');
    store.seed.voiceDocs[norm] = doc;
    const revision = await computeHashHex(JSON.stringify(doc));
    return { doc: structuredClone(doc), revision };
  }

  async updateVoice(
    ctx: StudioSessionCtx,
    args: VoiceUpdateArgs,
  ): Promise<{ doc: VoiceDocument; revision: string; duration: number }> {
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(args.path);
    const prev = store.seed.voiceDocs[norm] ?? normalizeVoiceDoc({}, norm);
    const prevById = new Map(prev.sentences.map((s) => [s.id, s]));
    const nextVoice = args.patch.voice !== undefined ? args.patch.voice : prev.voice;
    const nextSentences: VoiceSentence[] = (args.patch.sentences ?? prev.sentences).map((row) => {
      const old = prevById.get(row.id);
      if (!old) {
        return {
          id: row.id,
          text: row.text,
          ...(row.voice ? { voice: row.voice } : {}),
          ...(row.gapAfter !== undefined ? { gapAfter: row.gapAfter } : {}),
          state: 'empty',
          audio: null,
        };
      }
      const changed =
        old.text !== row.text || (old.voice ?? prev.voice) !== (row.voice ?? nextVoice);
      return {
        ...old,
        text: row.text,
        ...(row.voice ? { voice: row.voice } : {}),
        ...(row.gapAfter !== undefined ? { gapAfter: row.gapAfter } : {}),
        state: changed && old.state === 'ready' ? 'stale' : old.state,
      };
    });
    const nextDoc: VoiceDocument = {
      version: 1,
      title: args.patch.title ?? prev.title,
      voice: nextVoice ?? null,
      sentences: nextSentences,
      audio: prev.audio ?? null,
      updatedAt: new Date().toISOString(),
    };
    store.seed.voiceDocs[norm] = nextDoc;
    const revision = await computeHashHex(JSON.stringify(nextDoc));
    const duration = nextSentences.reduce(
      (sum, s, i) =>
        sum + (s.audio?.duration ?? 0) + (i < nextSentences.length - 1 ? s.gapAfter ?? 0 : 0),
      0,
    );
    return { doc: structuredClone(nextDoc), revision, duration };
  }

  async synthesizeVoice(
    ctx: StudioSessionCtx,
    path: string,
    sentenceIds?: string[],
  ): Promise<{ supported: boolean; message: string; doc?: VoiceDocument }> {
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(path);
    const current = store.seed.voiceDocs[norm] ?? normalizeVoiceDoc({}, norm);
    const targetSet = sentenceIds?.length ? new Set(sentenceIds) : null;
    const nextSentences: VoiceSentence[] = [];

    for (const s of current.sentences) {
      const shouldSynth =
        s.text.trim().length > 0 && (!targetSet ? s.state !== 'ready' : targetSet.has(s.id));
      if (!shouldSynth) {
        nextSentences.push(s);
        continue;
      }
      const timbre = s.voice ?? current.voice;
      const wav = synthesizeWavBlobUrl(s.text, timbre);
      const audioRel = `audio/${s.id}.wav`;
      if (wav.url) {
        store.blobUrls.set(audioRel, wav.url);
      }
      const sha256 = await computeHashHex(`${s.id}:${s.text}:${timbre ?? 'default'}`);
      nextSentences.push({
        ...s,
        state: 'ready',
        error: undefined,
        audio: {
          file: audioRel,
          duration: wav.duration,
          sha256,
          sampleRate: wav.sampleRate,
        },
      });
    }

    const updated: VoiceDocument = {
      ...current,
      sentences: nextSentences,
      updatedAt: new Date().toISOString(),
    };
    store.seed.voiceDocs[norm] = updated;
    return {
      supported: true,
      message: '已完成逐句配音波形合成',
      doc: structuredClone(updated),
    };
  }

  async mutateTree(ctx: StudioSessionCtx, op: WorkspaceFsOp): Promise<void> {
    const store = await this.ensureProject(ctx);
    const files = store.seed.files;
    if (op.op === 'mkdir') {
      const p = normalizeRelPath(op.path);
      if (!files.some((f) => f.path === p)) {
        files.push({ path: p, name: p.split('/').pop() ?? p, dir: true });
      }
      return;
    }
    if (op.op === 'create') {
      const p = normalizeRelPath(op.path);
      if (files.some((f) => f.path === p && !f.trashed)) {
        throw new Error(`文件已存在：${p}`);
      }
      const kind = inferVideoNodeKind(p);
      files.push({
        path: p,
        name: p.split('/').pop() ?? p,
        dir: false,
        kind,
        sizeBytes: op.text?.length ?? 0,
      });
      if (kind === 'voice') {
        store.seed.voiceDocs[p] = normalizeVoiceDoc({}, p.split('/').pop() ?? '新配音');
      } else if (kind === 'composition') {
        store.seed.compositions[p] = createEmptyComposition(p.split('/').pop());
      } else {
        store.seed.textFiles[p] = op.text ?? '';
      }
      return;
    }
    const relocateSeedKey = (fromPath: string, toPath: string) => {
      if (store.seed.textFiles[fromPath] !== undefined) {
        store.seed.textFiles[toPath] = store.seed.textFiles[fromPath];
        delete store.seed.textFiles[fromPath];
      }
      if (store.seed.voiceDocs[fromPath] !== undefined) {
        store.seed.voiceDocs[toPath] = store.seed.voiceDocs[fromPath];
        delete store.seed.voiceDocs[fromPath];
      }
      if (store.seed.compositions[fromPath] !== undefined) {
        store.seed.compositions[toPath] = store.seed.compositions[fromPath];
        delete store.seed.compositions[fromPath];
      }
      if (store.seed.mediaPreviews[fromPath] !== undefined) {
        store.seed.mediaPreviews[toPath] = store.seed.mediaPreviews[fromPath];
        delete store.seed.mediaPreviews[fromPath];
      }
      const preview = store.assetPreviewUrls.get(fromPath);
      if (preview !== undefined) {
        store.assetPreviewUrls.set(toPath, preview);
        store.assetPreviewUrls.delete(fromPath);
      }
      const prevHash = store.hashes.get(fromPath);
      if (prevHash !== undefined) {
        store.hashes.set(toPath, prevHash);
        store.hashes.delete(fromPath);
      }
      for (const node of store.seed.canvas.nodes) {
        if (normalizeRelPath(node.asset) === fromPath) {
          node.asset = toPath;
        }
      }
      if (normalizeRelPath(store.seed.canvas.rootComposition) === fromPath) {
        store.seed.canvas.rootComposition = toPath;
      }
      for (const link of Object.values(store.seed.canvas.productSources)) {
        if (normalizeRelPath(link.compositionPath) === fromPath) {
          link.compositionPath = toPath;
        }
      }
    };

    if (op.op === 'rename') {
      const p = normalizeRelPath(op.path);
      const entry = files.find((f) => f.path === p);
      if (!entry) return;
      const parent = p.includes('/') ? `${p.slice(0, p.lastIndexOf('/'))}/` : '';
      const nextPath = `${parent}${op.name}`;
      if (entry.dir) {
        entry.path = nextPath;
        entry.name = op.name;
        for (const f of files) {
          if (f.path.startsWith(`${p}/`)) {
            const subFrom = f.path;
            const subTo = `${nextPath}${f.path.slice(p.length)}`;
            f.path = subTo;
            if (!f.dir) relocateSeedKey(subFrom, subTo);
          }
        }
      } else {
        entry.path = nextPath;
        entry.name = op.name;
        relocateSeedKey(p, nextPath);
      }
      return;
    }
    if (op.op === 'move') {
      const from = normalizeRelPath(op.from);
      const to = normalizeRelPath(op.to);
      const entry = files.find((f) => f.path === from);
      if (!entry) return;
      if (entry.dir) {
        entry.path = to;
        entry.name = to.split('/').pop() ?? to;
        for (const f of files) {
          if (f.path.startsWith(`${from}/`)) {
            const subFrom = f.path;
            const subTo = `${to}${f.path.slice(from.length)}`;
            f.path = subTo;
            if (!f.dir) relocateSeedKey(subFrom, subTo);
          }
        }
      } else {
        entry.path = to;
        entry.name = to.split('/').pop() ?? to;
        relocateSeedKey(from, to);
      }
      return;
    }
    if (op.op === 'remove') {
      const p = normalizeRelPath(op.path);
      for (const f of files) {
        if (f.path === p || f.path.startsWith(`${p}/`)) {
          f.trashed = true;
        }
      }
      return;
    }
    if (op.op === 'restore') {
      const p = normalizeRelPath(op.path);
      for (const f of files) {
        if (f.path === p || f.path.startsWith(`${p}/`)) {
          f.trashed = false;
        }
      }
    }
  }

  async listDrivers(): Promise<MediaDriverDescriptor[]> {
    const catalog = await loadVideoWorkspacesSeed();
    return catalog.drivers;
  }

  async getExportStatus(ctx: StudioSessionCtx): Promise<{ jobs: RenderJob[]; stats: RenderQueueStats }> {
    const store = await this.ensureProject(ctx);
    let active = 0;
    let queued = 0;
    let completed = 0;
    for (const j of store.jobs) {
      if (j.state === 'running') active += 1;
      else if (j.state === 'queued') queued += 1;
      else if (j.state === 'completed') completed += 1;
    }
    return {
      jobs: structuredClone(store.jobs),
      stats: { limit: 2, active, queued, completed },
    };
  }

  async enqueueExport(ctx: StudioSessionCtx, req: VideoExportRequest): Promise<{ job: RenderJob }> {
    const store = await this.ensureProject(ctx);
    const id = `exp_${Date.now()}`;
    const job: RenderJob = {
      id,
      project_id: req.deliverableId,
      state: 'running',
      cancellable: true,
      deliverable_id: req.deliverableId,
      output_rel_path: req.outputRelPath || `exports/${req.deliverableId}.${req.format}`,
      progress: 0.18,
      stage: '正在合成视频帧与混音轨',
    };
    store.jobs.unshift(job);
    window.setTimeout(() => {
      const found = store.jobs.find((j) => j.id === id);
      if (found && found.state === 'running') {
        found.state = 'completed';
        found.progress = 1;
        found.stage = '已导出成片';
      }
    }, 1800);
    return { job: structuredClone(job) };
  }

  async cancelExport(ctx: StudioSessionCtx, jobId: string): Promise<RenderJob[]> {
    const store = await this.ensureProject(ctx);
    const job = store.jobs.find((j) => j.id === jobId);
    if (job && (job.state === 'queued' || job.state === 'running')) {
      job.state = 'cancelled';
      job.stage = '已取消导出';
    }
    return structuredClone(store.jobs);
  }

  async evaluateQa(): Promise<QaGateReport> {
    const catalog = await loadVideoWorkspacesSeed();
    return structuredClone(catalog.qaReport);
  }

  async scanLegacyLibrary(ctx: StudioSessionCtx): Promise<LegacyInventory> {
    const store = await this.ensureProject(ctx);
    return (
      structuredClone(store.legacy) ?? {
        source: '~/.video-workbench',
        entries: [],
      }
    );
  }

  async importLegacyAssets(ids: string[]): Promise<LegacyInventory> {
    const set = new Set(ids);
    for (const project of this.projects.values()) {
      const store = await project;
      if (store.legacy) {
        for (const entry of store.legacy.entries) {
          if (set.has(entry.id)) entry.imported = true;
        }
        return structuredClone(store.legacy);
      }
    }
    const catalog = await loadVideoWorkspacesSeed();
    return {
      source: catalog.legacyInventory.source,
      entries: catalog.legacyInventory.entries.map((e) =>
        set.has(e.id) ? { ...e, imported: true } : e,
      ),
    };
  }
}

/* ---------- 3. UnconnectedVideoStudioAdapter (Honest Empty Fallback) ---------- */

export class UnconnectedVideoStudioAdapter implements VideoStudioPort {
  readonly mode = 'unconnected' as const;
  readonly capabilities: VideoPortCapabilities = {
    fsCrud: false,
    compositionWrite: false,
    ttsSynthesis: false,
  };

  async scanWorkspace(ctx: StudioSessionCtx): Promise<WorkspaceScanResult> {
    return {
      root_path: ctx.root_path,
      has_canvas: false,
      total_files: 0,
      truncated: false,
      by_extension: {},
      sample_files: [],
      state_hash: 'empty',
      entries: [],
    };
  }

  async readCanvas(ctx: StudioSessionCtx): Promise<VideoCanvasDocument> {
    return createEmptyCanvas(ctx.workspace_id, '未连接工作区');
  }

  async saveCanvas(): Promise<{ hash: string; mtime: number }> {
    throw new Error('未连接到本地视频工作区或种子工程');
  }

  async readFile(_ctx: StudioSessionCtx, path: string): Promise<VideoFileReadResult> {
    return {
      path,
      text: '',
      total_lines: 0,
      start: 1,
      end: 1,
      hash: '',
      mtime: 0,
      node_type: inferVideoNodeKind(path),
      editable: false,
    };
  }

  async writeFile(): Promise<{ path: string; hash: string; mtime: number }> {
    throw new Error('未连接到本地视频工作区');
  }

  async resolveMediaUrl(): Promise<MediaUrlResolution> {
    return { ok: false, reason: 'not_found', message: '未连接工作区媒体' };
  }

  async readComposition(_ctx: StudioSessionCtx, path: string) {
    return { doc: createEmptyComposition(path), hash: 'empty', persistedWritable: false };
  }

  async saveComposition() {
    return { persisted: false, hash: 'empty', message: '未连接工作区，无法写入成片' };
  }

  async readVoice(_ctx: StudioSessionCtx, path: string) {
    return { doc: normalizeVoiceDoc({}, path), revision: 'empty' };
  }

  async updateVoice(): Promise<{ doc: VoiceDocument; revision: string; duration: number }> {
    throw new Error('未连接工作区，无法更新配音文稿');
  }

  async synthesizeVoice() {
    return { supported: false, message: '当前未连接配音驱动' };
  }

  async listDrivers(): Promise<MediaDriverDescriptor[]> {
    return [];
  }

  async getExportStatus() {
    return { jobs: [], stats: { limit: 2, active: 0, queued: 0, completed: 0 } };
  }

  async enqueueExport(): Promise<{ job: RenderJob }> {
    throw new Error('未连接导出渲染引擎');
  }

  async cancelExport(): Promise<RenderJob[]> {
    return [];
  }

  async evaluateQa(): Promise<QaGateReport> {
    return { score: 0, threshold: 80, decision: 'needs_review', rubric: [] };
  }

  async scanLegacyLibrary(): Promise<LegacyInventory> {
    return { source: '~/.video-workbench', entries: [] };
  }

  async importLegacyAssets(): Promise<LegacyInventory> {
    return { source: '~/.video-workbench', entries: [] };
  }
}

export const previewVideoStudio = new ExternalSeedVideoAdapter();

export function createVideoStudioPort(
  kernelConnected: boolean,
  hasWorkspace = true,
): VideoStudioPort {
  if (kernelConnected) return new TauriVideoStudioAdapter();
  if (hasWorkspace) return previewVideoStudio;
  return new UnconnectedVideoStudioAdapter();
}
