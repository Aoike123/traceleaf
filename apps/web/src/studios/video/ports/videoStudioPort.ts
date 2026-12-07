/**
 * Native Video Studio Port factory & compatible re-exports.
 */
import type { VideoStudioPort } from '../../../contracts/video-studio.ts';
import { ExternalSeedVideoAdapter, previewVideoStudio } from './previewVideoPort.ts';
import { resolveDefaultVideoTrack, TauriVideoStudioAdapter, type TauriVideoAdapterOptions } from './tauriVideoPort.ts';
import { UnconnectedVideoStudioAdapter } from './unconnectedVideoPort.ts';

export { inferVideoNodeKind } from './videoPortShared.ts';
export { resolveDefaultVideoTrack, TauriVideoStudioAdapter, type TauriVideoAdapterOptions } from './tauriVideoPort.ts';
export { ExternalSeedVideoAdapter, previewVideoStudio } from './previewVideoPort.ts';
export { UnconnectedVideoStudioAdapter } from './unconnectedVideoPort.ts';

export function createVideoStudioPort(
  kernelConnected: boolean,
  hasWorkspace = true,
  options: TauriVideoAdapterOptions = {},
): VideoStudioPort {
  if (kernelConnected) return new TauriVideoStudioAdapter(options);
  if (hasWorkspace) return previewVideoStudio;
  return new UnconnectedVideoStudioAdapter();
}
