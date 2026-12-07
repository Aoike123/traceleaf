/**
 * Unconnected Video Studio Adapter: honest empty fallback when neither Tauri nor seed is present.
 */
import type {
  LegacyInventory,
  QaGateReport,
  RenderJob,
  StudioSessionCtx,
} from '../../../contracts/os.ts';
import type {
  MediaDriverDescriptor,
  MediaUrlResolution,
  VideoCanvasDocument,
  VideoFileReadResult,
  VideoPortCapabilities,
  VideoStudioPort,
  VoiceDocument,
} from '../../../contracts/video-studio.ts';
import {
  createEmptyCanvas,
  createEmptyComposition,
  inferVideoNodeKind,
  normalizeVoiceDoc,
} from './videoPortShared.ts';

export class UnconnectedVideoStudioAdapter implements VideoStudioPort {
  readonly mode = 'unconnected' as const;
  readonly capabilities: VideoPortCapabilities = {
    fsCrud: false,
    compositionWrite: false,
    ttsSynthesis: false,
  };

  async scanWorkspace(ctx: StudioSessionCtx) {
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
