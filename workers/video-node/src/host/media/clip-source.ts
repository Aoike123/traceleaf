// 源素材探测：本地媒体文件的时长 / 有没有音轨。
// ffprobe 是同步调用的（一次几十毫秒），结果按「路径 + 大小 + mtime」缓存；探测失败返回 null，不抛。
import fs from 'node:fs';
import { createRequire } from 'node:module';
import { execFileSync } from 'node:child_process';
import { errorCode, errorMessage } from '../adapter/errors.ts';

export interface MediaProbeResult {
  dur: number | null;
  audio: boolean | null;
}

const CACHE_MAX = 500;
const NEGATIVE_TTL_MS = 10_000;
const cache = new Map<string, { result: MediaProbeResult | null; expiresAt?: number }>();
const require = createRequire(import.meta.url);
let ffprobeBin = 'ffprobe';

function resolveBundledFfprobe() {
  try {
    const remotion = require('@remotion/renderer');
    const p = remotion?.RenderInternals?.getExecutablePath?.({
      type: 'ffprobe',
      indent: false,
      logLevel: 'error',
      binariesDirectory: null,
    });
    if (typeof p === 'string' && p) return p;
  } catch {}
  return null;
}

function runFfprobe(abs: string): string {
  const args = [
    '-v',
    'error',
    '-show_entries',
    'format=duration:stream=codec_type',
    '-of',
    'json',
    abs,
  ];
  const opts = { timeout: 15000, encoding: 'utf8' as const, maxBuffer: 1 << 20 };
  try {
    return execFileSync(ffprobeBin, args, opts);
  } catch (e: unknown) {
    if (
      ffprobeBin === 'ffprobe' &&
      (errorCode(e) === 'ENOENT' || /ENOENT/i.test(errorMessage(e)))
    ) {
      const bundled = resolveBundledFfprobe();
      if (bundled) {
        ffprobeBin = bundled;
        return execFileSync(ffprobeBin, args, opts);
      }
    }
    throw e;
  }
}

/** 本地媒体文件的 { dur（秒，可能 null）, audio（有没有音轨，探测失败 null） }。 */
export function probeMedia(abs: string): MediaProbeResult | null {
  let st: fs.Stats;
  try {
    st = fs.statSync(abs);
  } catch {
    return null;
  }
  if (!st.isFile()) return null;
  const key = `${abs}|${st.size}|${Math.round(st.mtimeMs)}`;
  const hit = cache.get(key);
  if (hit && (hit.expiresAt === undefined || Date.now() < hit.expiresAt)) return hit.result;
  let result: MediaProbeResult | null;
  try {
    const raw = runFfprobe(abs);
    const j = JSON.parse(raw);
    const v = Number(j?.format?.duration);
    result = {
      dur: Number.isFinite(v) && v > 0 ? Math.round(v * 1000) / 1000 : null,
      audio: Array.isArray(j?.streams)
        ? j.streams.some((s: { codec_type?: unknown }) => s?.codec_type === 'audio')
        : null,
    };
  } catch {
    result = null;
  }
  cache.set(key, result ? { result } : { result, expiresAt: Date.now() + NEGATIVE_TTL_MS });
  while (cache.size > CACHE_MAX) {
    const first = cache.keys().next().value;
    if (first === undefined) break;
    cache.delete(first);
  }
  return result;
}

/** 只要时长（秒）；不知道返回 null。 */
export const probeDuration = (abs: string) => probeMedia(abs)?.dur ?? null;
