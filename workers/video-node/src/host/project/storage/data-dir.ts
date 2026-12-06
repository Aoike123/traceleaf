import os from 'node:os';
import path from 'node:path';

/** Shared machine data, independent of the kernel and shell-private plugin directories. */
export function resolveDataDir(explicitDataDir?: string, hostConfigDir?: string): string {
  return path.resolve(
    explicitDataDir ??
      (process.env.MERIDIAN_DATA_DIR?.trim() ||
        process.env.VW_HOME?.trim() ||
        hostConfigDir?.trim() ||
        path.join(os.homedir(), '.meridian', 'video')),
  );
}
