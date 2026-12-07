/**
 * Native Video Studio Port factory & compatible re-exports.
 */
import type { VideoStudioPort } from '../../../contracts/video-studio.ts';
import { ExternalSeedVideoAdapter, previewVideoStudio } from './previewVideoPort.ts';
import { TauriVideoStudioAdapter } from './tauriVideoPort.ts';
import { UnconnectedVideoStudioAdapter } from './unconnectedVideoPort.ts';

export { inferVideoNodeKind } from './videoPortShared.ts';
export { TauriVideoStudioAdapter } from './tauriVideoPort.ts';
export { ExternalSeedVideoAdapter, previewVideoStudio } from './previewVideoPort.ts';
export { UnconnectedVideoStudioAdapter } from './unconnectedVideoPort.ts';

export function createVideoStudioPort(
  kernelConnected: boolean,
  hasWorkspace = true,
): VideoStudioPort {
  if (kernelConnected) return new TauriVideoStudioAdapter();
  if (hasWorkspace) return previewVideoStudio;
  return new UnconnectedVideoStudioAdapter();
}
