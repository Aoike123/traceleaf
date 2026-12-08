/**
 * External Seed Video Adapter (Browser Standalone Preview Mode):
 * loads `src/lib/seeds/*.json` with in-memory FS CRUD and WebAudio WAV synthesis.
 */
import type {
  LegacyInventory,
  QaGateReport,
  RenderJob,
  StudioSessionCtx,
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
  WorkspaceFsOp,
  WorkspaceScanResult,
} from '../../../contracts/video-studio.ts';
import { loadVideoProjectSeed, loadVideoWorkspacesSeed } from '../../../lib/external-seeds.ts';
import {
  computeHashHex,
  createEmptyComposition,
  inferVideoNodeKind,
  normalizeRelPath,
  normalizeVoiceDoc,
} from './videoPortShared.ts';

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

interface SeedStoreState {
  seed: VideoProjectSeed;
  hashes: Map<string, string>;
  jobs: RenderJob[];
  blobUrls: Map<string, string>;
  assetPreviewUrls: Map<string, string>;
  legacy: LegacyInventory | null;
}

interface PreviewVideoSimulationConfig {
  latencyMs: number;
  rejectOps: Record<string, string>;
}

const previewVideoSim: PreviewVideoSimulationConfig = {
  latencyMs: 0,
  rejectOps: {},
};

export function configurePreviewVideoPort(next: Partial<PreviewVideoSimulationConfig>): void {
  if (next.latencyMs !== undefined) previewVideoSim.latencyMs = next.latencyMs;
  if (next.rejectOps !== undefined) previewVideoSim.rejectOps = { ...next.rejectOps };
}

export function resetPreviewVideoPort(): void {
  previewVideoSim.latencyMs = 0;
  previewVideoSim.rejectOps = {};
}

async function applyPreviewVideoSim(opName: string): Promise<void> {
  if (previewVideoSim.latencyMs > 0) {
    await new Promise((resolve) => setTimeout(resolve, previewVideoSim.latencyMs));
  }
  const err = previewVideoSim.rejectOps[opName];
  if (err) {
    throw new Error(err);
  }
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
    const { doc } = await this.readCanvasWithHash(ctx);
    return doc;
  }

  async readCanvasWithHash(
    ctx: StudioSessionCtx,
  ): Promise<{ doc: VideoCanvasDocument; hash?: string }> {
    await applyPreviewVideoSim('readCanvas');
    const store = await this.ensureProject(ctx);
    const doc = structuredClone(store.seed.canvas);
    const hash = store.hashes.get('canvas.json') ?? (await computeHashHex(JSON.stringify(doc)));
    store.hashes.set('canvas.json', hash);
    return { doc, hash };
  }

  async saveCanvas(
    ctx: StudioSessionCtx,
    next: VideoCanvasDocument,
    expectedHash?: string,
  ): Promise<{ hash: string; mtime: number }> {
    await applyPreviewVideoSim('saveCanvas');
    const store = await this.ensureProject(ctx);
    const currentHash = store.hashes.get('canvas.json');
    if (expectedHash && currentHash && currentHash !== expectedHash) {
      throw new Error(`CAS conflict: canvas.json 版本已变更 (${expectedHash} !== ${currentHash})`);
    }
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
    await applyPreviewVideoSim('readComposition');
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(path);
    const doc = store.seed.compositions[norm] ?? createEmptyComposition(norm);
    const hash = store.hashes.get(norm) ?? (await computeHashHex(JSON.stringify(doc)));
    store.hashes.set(norm, hash);
    return { doc: structuredClone(doc), hash, persistedWritable: true };
  }

  async saveComposition(
    ctx: StudioSessionCtx,
    path: string,
    doc: CompositionDocument,
    expectedHash?: string,
  ): Promise<{ persisted: boolean; hash: string; message?: string }> {
    await applyPreviewVideoSim('saveComposition');
    const store = await this.ensureProject(ctx);
    const norm = normalizeRelPath(path);
    const currentHash = store.hashes.get(norm);
    if (expectedHash && currentHash && currentHash !== expectedHash) {
      throw new Error(`CAS conflict: ${norm} 版本已变更 (${expectedHash} !== ${currentHash})`);
    }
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

export const previewVideoStudio = new ExternalSeedVideoAdapter();
