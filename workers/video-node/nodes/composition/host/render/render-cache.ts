import crypto from 'node:crypto';
import { workspaceStorage, type WorkspaceStoragePort } from '../storage/workspace.ts';
import { checkedPath } from '../storage/files.ts';
import fs from 'node:fs';
import path from 'node:path';
export interface RendererFingerprint {
  remotion: string;
  renderer: string;
  cacheKeyVersion: number;
  chrome: string;
  gl: string;
  cpus: number;
}

export interface RenderCacheKeyInput {
  compositionPath: string;
  bundleHash: string;
  width: number;
  height: number;
  fps: number;
  startFrame: number;
  endFrame: number;
  fingerprint: RendererFingerprint;
}

export interface CachedRenderSegment {
  key: string;
  videoPath: string;
  durationSec: number;
  frameCount: number;
  createdAt: number;
}

export interface CompositionRenderCache {
  keyOf(input: RenderCacheKeyInput): string;
  get(key: string): Promise<CachedRenderSegment | null>;
  put(
    key: string,
    tempVideoPath: string,
    meta: Omit<CachedRenderSegment, 'key' | 'videoPath'>,
  ): Promise<CachedRenderSegment>;
  invalidate?(key: string): Promise<void>;
}

const normalizeKey = (k: string) => {
  const clean = String(k || '')
    .replace(/[^a-f0-9]/gi, '')
    .toLowerCase();
  if (!clean || clean.length !== 64) {
    throw new Error(`无效的渲染缓存键：${k}`);
  }
  return clean;
};

function canonicalize(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(canonicalize);
  if (value && typeof value === 'object') {
    const out: Record<string, unknown> = {};
    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      out[key] = canonicalize((value as Record<string, unknown>)[key]);
    }
    return out;
  }
  return value;
}

export function computeSegmentCacheKey(input: RenderCacheKeyInput): string {
  const normPath = String(input.compositionPath || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/)+/, '');
  const payload = canonicalize({
    v: 1,
    compositionPath: normPath,
    bundleHash: String(input.bundleHash || ''),
    width: Math.round(Number(input.width) || 0),
    height: Math.round(Number(input.height) || 0),
    fps: Number(input.fps) || 0,
    startFrame: Math.round(Number(input.startFrame) || 0),
    endFrame: Math.round(Number(input.endFrame) || 0),
    fingerprint: input.fingerprint,
  });
  return crypto.createHash('sha256').update(JSON.stringify(payload)).digest('hex');
}

export function createNoopRenderCache(): CompositionRenderCache {
  return {
    keyOf: computeSegmentCacheKey,
    async get() {
      return null;
    },
    async put(key, tempVideoPath, meta) {
      return {
        key: normalizeKey(key),
        videoPath: tempVideoPath,
        durationSec: meta.durationSec,
        frameCount: meta.frameCount,
        createdAt: meta.createdAt,
      };
    },
    async invalidate() {},
  };
}

const pruning = new Map<string, boolean>();

async function pruneSegments(dir: string) {
  const segments = [];
  let bytes = 0;
  for (const file of await fs.promises.readdir(dir, { withFileTypes: true })) {
    if (!file.isFile() || !/^[a-f0-9]{64}\.mp4$/.test(file.name)) continue;
    const video = path.join(dir, file.name);
    const meta = video.slice(0, -4) + '.json';
    const [videoStat, metaStat] = await Promise.all([
      fs.promises.lstat(video).catch(() => null),
      fs.promises.lstat(meta).catch(() => null),
    ]);
    if (
      !videoStat?.isFile() ||
      videoStat.nlink !== 1 ||
      (metaStat && (!metaStat.isFile() || metaStat.nlink !== 1))
    )
      continue;
    const size = videoStat.size + (metaStat?.size ?? 0);
    bytes += size;
    segments.push({ video, meta, size, metaStat, used: metaStat?.mtimeMs ?? videoStat.mtimeMs });
  }
  let count = segments.length;
  for (const segment of segments.sort((a, b) => a.used - b.used)) {
    if ((count <= 64 && bytes <= 2 * 1024 ** 3) || pruning.get(dir)) break;
    const current = await fs.promises.lstat(segment.meta).catch(() => null);
    if (current?.ino !== segment.metaStat?.ino || current?.mtimeMs !== segment.metaStat?.mtimeMs)
      continue;
    try {
      await fs.promises.rm(segment.video, { force: true });
      if (current) await fs.promises.rm(segment.meta, { force: true });
    } catch {
      continue; // A reader can still have the segment open on Windows.
    }
    bytes -= segment.size;
    count--;
  }
}

function schedulePrune(dir: string) {
  if (pruning.has(dir)) {
    pruning.set(dir, true);
    return;
  }
  void (async () => {
    try {
      do {
        pruning.set(dir, false);
        await pruneSegments(dir);
      } while (pruning.get(dir));
    } finally {
      pruning.delete(dir);
    }
  })().catch(() => {}); // Cache maintenance must not fail an export.
}

export function createDiskRenderCache(
  dir: string,
  storage?: WorkspaceStoragePort,
): CompositionRenderCache {
  const locator = workspaceStorage(storage);
  const lookup = () => {
    const state = locator.lookupStateDir(dir);
    return state && checkedPath(state, 'cache/composition-render');
  };

  return {
    keyOf: computeSegmentCacheKey,
    async get(rawKey: string): Promise<CachedRenderSegment | null> {
      const cacheDir = lookup();
      if (!cacheDir) return null;
      const key = normalizeKey(rawKey);
      const videoPath = path.join(cacheDir, `${key}.mp4`);
      const metaPath = path.join(cacheDir, `${key}.json`);
      try {
        const metaStat = fs.lstatSync(metaPath);
        const vidStat = fs.lstatSync(videoPath);
        if (
          !metaStat.isFile() ||
          metaStat.isSymbolicLink() ||
          metaStat.nlink !== 1 ||
          !vidStat.isFile() ||
          vidStat.isSymbolicLink() ||
          vidStat.nlink !== 1 ||
          vidStat.size <= 0
        ) {
          return null;
        }
        const meta = JSON.parse(fs.readFileSync(metaPath, 'utf8'));
        if (
          meta?.key !== key ||
          !Number.isFinite(meta?.durationSec) ||
          !Number.isFinite(meta?.frameCount)
        ) {
          return null;
        }
        const now = new Date();
        await fs.promises.lutimes(metaPath, now, now).catch(() => {});
        return {
          key,
          videoPath,
          durationSec: meta.durationSec,
          frameCount: meta.frameCount,
          createdAt: Number(meta.createdAt) || vidStat.mtimeMs,
        };
      } catch {
        return null;
      }
    },
    async put(rawKey, tempVideoPath, meta): Promise<CachedRenderSegment> {
      const key = normalizeKey(rawKey);
      const cacheDir = checkedPath(locator.resolveStateDir(dir), 'cache/composition-render');
      fs.mkdirSync(cacheDir, { recursive: true });
      const videoPath = path.join(cacheDir, `${key}.mp4`);
      const metaPath = path.join(cacheDir, `${key}.json`);
      const tmpVid = path.join(
        cacheDir,
        `.${key}.${process.pid}.${crypto.randomBytes(3).toString('hex')}.mp4.tmp`,
      );
      const tmpMeta = path.join(
        cacheDir,
        `.${key}.${process.pid}.${crypto.randomBytes(3).toString('hex')}.json.tmp`,
      );
      const record: CachedRenderSegment = {
        key,
        videoPath,
        durationSec: meta.durationSec,
        frameCount: meta.frameCount,
        createdAt: meta.createdAt,
      };
      try {
        await fs.promises.copyFile(tempVideoPath, tmpVid);
        fs.renameSync(tmpVid, videoPath);
        fs.writeFileSync(
          tmpMeta,
          JSON.stringify(
            {
              key,
              durationSec: record.durationSec,
              frameCount: record.frameCount,
              createdAt: record.createdAt,
            },
            null,
            2,
          ),
        );
        fs.renameSync(tmpMeta, metaPath);
      } catch (err) {
        try {
          fs.rmSync(tmpVid, { force: true });
        } catch {
          /* ignore */
        }
        try {
          fs.rmSync(tmpMeta, { force: true });
        } catch {
          /* ignore */
        }
        throw err;
      }
      schedulePrune(cacheDir);
      return record;
    },
    async invalidate(rawKey: string): Promise<void> {
      const cacheDir = lookup();
      if (!cacheDir) return;
      const key = normalizeKey(rawKey);
      try {
        fs.rmSync(path.join(cacheDir, `${key}.mp4`), { force: true });
      } catch {
        /* ignore */
      }
      try {
        fs.rmSync(path.join(cacheDir, `${key}.json`), { force: true });
      } catch {
        /* ignore */
      }
    },
  };
}
