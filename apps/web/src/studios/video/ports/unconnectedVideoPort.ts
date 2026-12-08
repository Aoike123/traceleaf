/**
 * Unconnected Video Studio Adapter: unavailable workspace.
 */
import type { RenderJob } from '../../../contracts/os.ts';
import type {
  MediaDriverDescriptor,
  MediaUrlResolution,
  VideoPortCapabilities,
  VideoStudioPort,
  VoiceDocument,
} from '../../../contracts/video-studio.ts';

export class UnconnectedVideoStudioAdapter implements VideoStudioPort {
  readonly mode = 'unconnected' as const;
  readonly capabilities: VideoPortCapabilities = {
    fsCrud: false,
    compositionWrite: false,
    ttsSynthesis: false,
  };

  async scanWorkspace(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async readCanvas(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async readCanvasWithHash(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async saveCanvas(): Promise<{ hash: string; mtime: number }> {
    throw new Error('未连接到本地视频工作区');
  }

  async readFile(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async writeFile(): Promise<{ path: string; hash: string; mtime: number }> {
    throw new Error('未连接到本地视频工作区');
  }

  async resolveMediaUrl(): Promise<MediaUrlResolution> {
    return { ok: false, reason: 'not_found', message: '未连接工作区媒体' };
  }

  async readComposition(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async saveComposition(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async readVoice(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async updateVoice(): Promise<{ doc: VoiceDocument; revision: string; duration: number }> {
    throw new Error('未连接工作区，无法更新配音文稿');
  }

  async synthesizeVoice() {
    return { supported: false, message: '当前未连接配音驱动' };
  }

  async listDrivers(): Promise<MediaDriverDescriptor[]> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async getExportStatus(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async enqueueExport(): Promise<{ job: RenderJob }> {
    throw new Error('未连接导出渲染引擎');
  }

  async cancelExport(): Promise<RenderJob[]> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async evaluateQa(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async scanLegacyLibrary(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }

  async importLegacyAssets(): Promise<never> {
    throw new Error('Open a registered video workspace to continue.');
  }
}
