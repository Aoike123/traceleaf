/**
 * Native Video Studio Port factory & compatible re-exports.
 */
import type { VideoStudioPort } from '../../../contracts/video-studio.ts';
import { TauriVideoStudioAdapter, type TauriVideoAdapterOptions } from './tauriVideoPort.ts';
import { UnconnectedVideoStudioAdapter } from './unconnectedVideoPort.ts';

export { inferVideoNodeKind } from './videoPortShared.ts';
export { resolveDefaultVideoTrack, TauriVideoStudioAdapter, type TauriVideoAdapterOptions } from './tauriVideoPort.ts';
export { UnconnectedVideoStudioAdapter } from './unconnectedVideoPort.ts';

export function createVideoStudioPort(
  kernelConnected: boolean,
  hasWorkspace = true,
  options: TauriVideoAdapterOptions = {},
): VideoStudioPort {
  if (kernelConnected && hasWorkspace) return new TauriVideoStudioAdapter(options);
  return new UnconnectedVideoStudioAdapter();
}
