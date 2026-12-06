declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
    };
  }
}

export interface RuntimeBridgeInfo {
  kernelConnected: boolean;
  mode: 'tauri' | 'preview';
}

export function detectBridgeMode(): RuntimeBridgeInfo {
  const hasTauri =
    typeof window !== 'undefined' &&
    typeof window.__TAURI_INTERNALS__?.invoke === 'function';
  return {
    kernelConnected: hasTauri,
    mode: hasTauri ? 'tauri' : 'preview',
  };
}

export async function invokeKernel<T>(
  command: string,
  args: Record<string, unknown>,
  previewFallback: () => T | Promise<T>,
): Promise<T> {
  const tauriInvoke =
    typeof window !== 'undefined' ? window.__TAURI_INTERNALS__?.invoke : undefined;
  if (typeof tauriInvoke === 'function') {
    return tauriInvoke<T>(command, args);
  }
  return previewFallback();
}
