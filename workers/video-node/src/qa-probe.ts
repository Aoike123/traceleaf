import { execFile } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { promisify } from 'node:util';
import { PathGuardError, resolveSafeWorkspacePath } from './path-guard.ts';
import type { QaProbeMetrics, QaProbeSource } from './protocol.ts';

const execFileAsync = promisify(execFile);

const MAX_HEADER_INSPECT_BYTES = 512 * 1024;
const MAX_SIDECAR_BYTES = 1024 * 1024;
const DEFAULT_MIN_WIDTH = 720;
const DEFAULT_MIN_HEIGHT = 720;

export type ProbeCommandRunner = (
  mediaPath: string,
  args: string[],
) =>
  | Promise<{ exitCode: number; stdout: string; stderr: string }>
  | { exitCode: number; stdout: string; stderr: string };

export interface QaProbeOptions {
  rootPath?: string;
  minWidth?: number;
  minHeight?: number;
  expectedWidth?: number;
  expectedHeight?: number;
  probeRunner?: ProbeCommandRunner;
  ffprobeBin?: string;
  useFfprobe?: boolean;
  sidecarPath?: string;
}

interface ParsedQaPartial {
  durationSec?: number | null;
  width?: number | null;
  height?: number | null;
  fps?: number | null;
  lufsIntegrated?: number | null;
  peakDb?: number | null;
  blackFrameRatio?: number | null;
  subtitleCoverageRatio?: number | null;
  warnings?: string[];
}

function containsUncOrNul(raw: string): boolean {
  return !raw || raw.includes('\0') || raw.startsWith('\\\\') || raw.startsWith('//');
}

function finiteNumberOrNull(value: unknown): number | null {
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  if (typeof value === 'string' && value.trim().length > 0) {
    const n = Number(value.trim());
    if (Number.isFinite(n)) return n;
  }
  return null;
}

function parseFrameRate(raw: unknown): number | null {
  if (typeof raw === 'number' && Number.isFinite(raw) && raw > 0) {
    return Number(raw.toFixed(3));
  }
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed === '0/0') return null;
  if (trimmed.includes('/')) {
    const [numStr, denStr] = trimmed.split('/');
    const num = Number(numStr);
    const den = Number(denStr);
    if (Number.isFinite(num) && Number.isFinite(den) && den > 0 && num > 0) {
      return Number((num / den).toFixed(3));
    }
    return null;
  }
  const parsed = Number(trimmed);
  return Number.isFinite(parsed) && parsed > 0 ? Number(parsed.toFixed(3)) : null;
}

function evaluateResolutionOk(
  width: number | null,
  height: number | null,
  options: QaProbeOptions,
): boolean {
  if (width === null || height === null || width <= 0 || height <= 0) {
    return false;
  }
  if (options.expectedWidth !== undefined && options.expectedHeight !== undefined) {
    return width === options.expectedWidth && height === options.expectedHeight;
  }
  const minWidth = options.minWidth ?? DEFAULT_MIN_WIDTH;
  const minHeight = options.minHeight ?? DEFAULT_MIN_HEIGHT;
  return width >= minWidth && height >= minHeight;
}

function extractQaFieldsFromObject(raw: Record<string, unknown>): ParsedQaPartial {
  const pick = (...keys: string[]): number | null => {
    for (const k of keys) {
      const val = finiteNumberOrNull(raw[k]);
      if (val !== null) return val;
    }
    return null;
  };
  return {
    durationSec: pick('durationSec', 'duration_sec', 'duration'),
    width: pick('width'),
    height: pick('height'),
    fps: parseFrameRate(raw.fps ?? raw.frameRate ?? raw.frame_rate),
    lufsIntegrated: pick('lufsIntegrated', 'lufs_integrated', 'integratedLufs'),
    peakDb: pick('peakDb', 'peak_db', 'truePeakDb', 'true_peak_db'),
    blackFrameRatio: pick('blackFrameRatio', 'black_frame_ratio'),
    subtitleCoverageRatio: pick('subtitleCoverageRatio', 'subtitle_coverage_ratio'),
  };
}

function readSidecarMetadata(mediaAbsPath: string, options: QaProbeOptions): ParsedQaPartial | null {
  const candidates: string[] = [];
  if (options.sidecarPath?.trim()) {
    if (containsUncOrNul(options.sidecarPath)) {
      throw new PathGuardError(`invalid sidecarPath: ${options.sidecarPath}`);
    }
    const resolved = options.rootPath
      ? resolveSafeWorkspacePath(options.rootPath, options.sidecarPath, {
          allowRoot: false,
          allowSymlinkLeaf: false,
        }).absPath
      : path.resolve(options.sidecarPath);
    candidates.push(resolved);
  }
  candidates.push(`${mediaAbsPath}.qa.json`, `${mediaAbsPath}.meta.json`);

  for (const candidate of candidates) {
    const stat = fs.lstatSync(candidate, { throwIfNoEntry: false });
    if (!stat) continue;
    if (stat.isSymbolicLink() || !stat.isFile() || stat.size > MAX_SIDECAR_BYTES) continue;
    try {
      const parsed = JSON.parse(fs.readFileSync(candidate, 'utf8').replace(/^\uFEFF/, ''));
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        return extractQaFieldsFromObject(parsed as Record<string, unknown>);
      }
    } catch {
      // Ignore malformed sidecar and continue fallback chain.
    }
  }
  return null;
}

function parseFfprobeJson(stdout: string): ParsedQaPartial | null {
  if (!stdout.trim()) return null;
  let parsed: Record<string, unknown>;
  try {
    const json = JSON.parse(stdout);
    if (!json || typeof json !== 'object' || Array.isArray(json)) return null;
    parsed = json as Record<string, unknown>;
  } catch {
    return null;
  }

  const format =
    parsed.format && typeof parsed.format === 'object' && !Array.isArray(parsed.format)
      ? (parsed.format as Record<string, unknown>)
      : {};
  const streams = Array.isArray(parsed.streams) ? parsed.streams : [];
  const videoStream = streams.find(
    (s): s is Record<string, unknown> =>
      Boolean(s) && typeof s === 'object' && (s as Record<string, unknown>).codec_type === 'video',
  );

  const qaBlock =
    parsed.qa && typeof parsed.qa === 'object' && !Array.isArray(parsed.qa)
      ? extractQaFieldsFromObject(parsed.qa as Record<string, unknown>)
      : {};
  const tagsBlock =
    format.tags && typeof format.tags === 'object' && !Array.isArray(format.tags)
      ? extractQaFieldsFromObject(format.tags as Record<string, unknown>)
      : {};
  const topBlock = extractQaFieldsFromObject(parsed);

  const durationSec =
    finiteNumberOrNull(format.duration) ??
    finiteNumberOrNull(videoStream?.duration) ??
    topBlock.durationSec ??
    qaBlock.durationSec ??
    null;

  const width =
    finiteNumberOrNull(videoStream?.width) ?? topBlock.width ?? qaBlock.width ?? null;
  const height =
    finiteNumberOrNull(videoStream?.height) ?? topBlock.height ?? qaBlock.height ?? null;
  const fps =
    parseFrameRate(videoStream?.avg_frame_rate) ??
    parseFrameRate(videoStream?.r_frame_rate) ??
    topBlock.fps ??
    qaBlock.fps ??
    null;

  return {
    durationSec,
    width,
    height,
    fps,
    lufsIntegrated: qaBlock.lufsIntegrated ?? topBlock.lufsIntegrated ?? tagsBlock.lufsIntegrated ?? null,
    peakDb: qaBlock.peakDb ?? topBlock.peakDb ?? tagsBlock.peakDb ?? null,
    blackFrameRatio: qaBlock.blackFrameRatio ?? topBlock.blackFrameRatio ?? tagsBlock.blackFrameRatio ?? null,
    subtitleCoverageRatio:
      qaBlock.subtitleCoverageRatio ??
      topBlock.subtitleCoverageRatio ??
      tagsBlock.subtitleCoverageRatio ??
      null,
  };
}

interface IsoBox {
  type: string;
  start: number;
  headerSize: number;
  end: number;
}

function readIsoBoxes(buf: Buffer, offset: number, limit: number): IsoBox[] {
  const boxes: IsoBox[] = [];
  let cursor = offset;
  while (cursor + 8 <= limit) {
    const size32 = buf.readUInt32BE(cursor);
    const type = buf.toString('ascii', cursor + 4, cursor + 8);
    let headerSize = 8;
    let totalSize = size32;
    if (size32 === 1) {
      if (cursor + 16 > limit) break;
      const hi = buf.readUInt32BE(cursor + 8);
      const lo = buf.readUInt32BE(cursor + 12);
      totalSize = hi * 0x100000000 + lo;
      headerSize = 16;
    } else if (size32 === 0) {
      totalSize = limit - cursor;
    }
    if (totalSize < headerSize || cursor + totalSize > limit) break;
    boxes.push({ type, start: cursor, headerSize, end: cursor + totalSize });
    cursor += totalSize;
  }
  return boxes;
}

function inspectIsoBmffHeader(buf: Buffer): ParsedQaPartial {
  const topBoxes = readIsoBoxes(buf, 0, buf.length);
  const moov = topBoxes.find((b) => b.type === 'moov');
  if (!moov) {
    return { warnings: ['mp4_moov_box_not_found_in_header_slice'] };
  }

  let durationSec: number | null = null;
  let width: number | null = null;
  let height: number | null = null;
  let fps: number | null = null;

  const moovChildren = readIsoBoxes(buf, moov.start + moov.headerSize, moov.end);
  const mvhd = moovChildren.find((b) => b.type === 'mvhd');
  if (mvhd) {
    const p = mvhd.start + mvhd.headerSize;
    if (p + 4 <= mvhd.end) {
      const version = buf.readUInt8(p);
      if (version === 0 && p + 20 <= mvhd.end) {
        const timescale = buf.readUInt32BE(p + 12);
        const duration = buf.readUInt32BE(p + 16);
        if (timescale > 0 && duration > 0) {
          durationSec = Number((duration / timescale).toFixed(3));
        }
      } else if (version === 1 && p + 32 <= mvhd.end) {
        const timescale = buf.readUInt32BE(p + 20);
        const hi = buf.readUInt32BE(p + 24);
        const lo = buf.readUInt32BE(p + 28);
        const duration = hi * 0x100000000 + lo;
        if (timescale > 0 && duration > 0) {
          durationSec = Number((duration / timescale).toFixed(3));
        }
      }
    }
  }

  for (const trak of moovChildren.filter((b) => b.type === 'trak')) {
    const trakChildren = readIsoBoxes(buf, trak.start + trak.headerSize, trak.end);
    const tkhd = trakChildren.find((b) => b.type === 'tkhd');
    if (tkhd) {
      const p = tkhd.start + tkhd.headerSize;
      if (p + 4 <= tkhd.end) {
        const version = buf.readUInt8(p);
        const dimOffset = version === 1 ? p + 88 : p + 76;
        if (dimOffset + 8 <= tkhd.end) {
          const wFixed = buf.readUInt32BE(dimOffset);
          const hFixed = buf.readUInt32BE(dimOffset + 4);
          const w = Math.round(wFixed / 65536);
          const h = Math.round(hFixed / 65536);
          if (w > 0 && h > 0) {
            width = w;
            height = h;
          }
        }
      }
    }

    const mdia = trakChildren.find((b) => b.type === 'mdia');
    if (mdia) {
      const mdiaChildren = readIsoBoxes(buf, mdia.start + mdia.headerSize, mdia.end);
      const mdhd = mdiaChildren.find((b) => b.type === 'mdhd');
      const minf = mdiaChildren.find((b) => b.type === 'minf');
      let mediaTimescale = 0;
      if (mdhd) {
        const p = mdhd.start + mdhd.headerSize;
        if (p + 4 <= mdhd.end) {
          const version = buf.readUInt8(p);
          if (version === 0 && p + 20 <= mdhd.end) {
            mediaTimescale = buf.readUInt32BE(p + 12);
          } else if (version === 1 && p + 32 <= mdhd.end) {
            mediaTimescale = buf.readUInt32BE(p + 20);
          }
        }
      }
      if (minf && mediaTimescale > 0) {
        const stbl = readIsoBoxes(buf, minf.start + minf.headerSize, minf.end).find(
          (b) => b.type === 'stbl',
        );
        if (stbl) {
          const stts = readIsoBoxes(buf, stbl.start + stbl.headerSize, stbl.end).find(
            (b) => b.type === 'stts',
          );
          if (stts) {
            const p = stts.start + stts.headerSize;
            if (p + 16 <= stts.end) {
              const entryCount = buf.readUInt32BE(p + 4);
              if (entryCount >= 1) {
                const sampleDelta = buf.readUInt32BE(p + 12);
                if (sampleDelta > 0) {
                  fps = Number((mediaTimescale / sampleDelta).toFixed(3));
                }
              }
            }
          }
        }
      }
    }
  }

  return { durationSec, width, height, fps };
}

function inspectWavHeader(buf: Buffer): ParsedQaPartial {
  if (buf.length < 44) return { warnings: ['truncated_wav_header'] };
  let cursor = 12;
  let byteRate = 0;
  let dataSize = 0;
  while (cursor + 8 <= buf.length) {
    const chunkId = buf.toString('ascii', cursor, cursor + 4);
    const chunkSize = buf.readUInt32LE(cursor + 4);
    if (chunkId === 'fmt ' && cursor + 24 <= buf.length) {
      byteRate = buf.readUInt32LE(cursor + 16);
    } else if (chunkId === 'data') {
      dataSize = chunkSize;
    }
    cursor += 8 + chunkSize + (chunkSize % 2);
  }
  const durationSec =
    byteRate > 0 && dataSize > 0 ? Number((dataSize / byteRate).toFixed(3)) : null;
  return { durationSec };
}

function inspectBufferHeaderFallback(mediaAbsPath: string, sizeBytes: number): ParsedQaPartial {
  if (sizeBytes === 0) {
    return { warnings: ['empty_media_file'] };
  }

  const readLen = Math.min(sizeBytes, MAX_HEADER_INSPECT_BYTES);
  const fd = fs.openSync(mediaAbsPath, 'r');
  const buf = Buffer.allocUnsafe(readLen);
  try {
    fs.readSync(fd, buf, 0, readLen, 0);
  } finally {
    fs.closeSync(fd);
  }

  // ISO BMFF / MP4 / MOV (`ftyp` or `moov` box)
  if (
    buf.length >= 12 &&
    (buf.toString('ascii', 4, 8) === 'ftyp' || buf.toString('ascii', 4, 8) === 'moov')
  ) {
    return inspectIsoBmffHeader(buf);
  }

  // RIFF WAVE audio
  if (
    buf.length >= 12 &&
    buf.toString('ascii', 0, 4) === 'RIFF' &&
    buf.toString('ascii', 8, 12) === 'WAVE'
  ) {
    return inspectWavHeader(buf);
  }

  // PNG image frame fallback
  if (
    buf.length >= 24 &&
    buf[0] === 0x89 &&
    buf[1] === 0x50 &&
    buf[2] === 0x4e &&
    buf[3] === 0x47 &&
    buf.toString('ascii', 12, 16) === 'IHDR'
  ) {
    return {
      width: buf.readUInt32BE(16),
      height: buf.readUInt32BE(20),
    };
  }

  // EBML / WebM / Matroska signature
  if (buf.length >= 4 && buf[0] === 0x1a && buf[1] === 0x45 && buf[2] === 0xdf && buf[3] === 0xa3) {
    return { warnings: ['ebml_container_header_only'] };
  }

  return { warnings: ['unrecognized_media_container_header'] };
}

async function runFfprobe(
  mediaAbsPath: string,
  options: QaProbeOptions,
): Promise<ParsedQaPartial | null> {
  if (options.useFfprobe === false && !options.probeRunner) {
    return null;
  }

  const args = [
    '-v',
    'quiet',
    '-print_format',
    'json',
    '-show_format',
    '-show_streams',
    mediaAbsPath,
  ];

  if (options.probeRunner) {
    const out = await options.probeRunner(mediaAbsPath, args);
    if (out.exitCode !== 0) {
      return null;
    }
    return parseFfprobeJson(out.stdout);
  }

  try {
    const bin = options.ffprobeBin?.trim() || 'ffprobe';
    const { stdout } = await execFileAsync(bin, args, {
      timeout: 5000,
      maxBuffer: 2 * 1024 * 1024,
      windowsHide: true,
    });
    return parseFfprobeJson(stdout);
  } catch {
    return null;
  }
}

/**
 * Probes rendered/source media output for Auto-QA metrics using:
 * 1. Injectable `probeRunner` or system `ffprobe` binary;
 * 2. Sidecar JSON metadata (`.qa.json` / `.meta.json`);
 * 3. Deterministic container buffer header inspection fallback (works offline without `ffprobe`).
 */
export async function probeQaMetrics(
  mediaPath: string,
  options: QaProbeOptions = {},
): Promise<QaProbeMetrics> {
  if (containsUncOrNul(mediaPath)) {
    throw new PathGuardError(`invalid mediaPath: ${mediaPath}`);
  }

  const resolvedMediaPath = options.rootPath
    ? resolveSafeWorkspacePath(options.rootPath, mediaPath, {
        allowRoot: false,
        allowSymlinkLeaf: false,
      }).absPath
    : path.resolve(mediaPath);

  const lstat = fs.lstatSync(resolvedMediaPath, { throwIfNoEntry: false });
  if (lstat?.isSymbolicLink()) {
    throw new PathGuardError(`symlink media target blocked: ${mediaPath}`);
  }
  if (!lstat || !lstat.isFile()) {
    return {
      mediaPath: resolvedMediaPath,
      exists: false,
      sizeBytes: 0,
      durationSec: null,
      width: null,
      height: null,
      fps: null,
      lufsIntegrated: null,
      peakDb: null,
      blackFrameRatio: null,
      subtitleCoverageRatio: null,
      resolutionOk: false,
      probeSource: 'missing',
    };
  }

  const sizeBytes = lstat.size;
  const sidecar = readSidecarMetadata(resolvedMediaPath, options);
  const ffprobeResult = await runFfprobe(resolvedMediaPath, options);

  let probeSource: QaProbeSource;
  let merged: ParsedQaPartial;

  if (ffprobeResult) {
    probeSource = 'ffprobe';
    merged = {
      durationSec: ffprobeResult.durationSec ?? sidecar?.durationSec ?? null,
      width: ffprobeResult.width ?? sidecar?.width ?? null,
      height: ffprobeResult.height ?? sidecar?.height ?? null,
      fps: ffprobeResult.fps ?? sidecar?.fps ?? null,
      lufsIntegrated: ffprobeResult.lufsIntegrated ?? sidecar?.lufsIntegrated ?? null,
      peakDb: ffprobeResult.peakDb ?? sidecar?.peakDb ?? null,
      blackFrameRatio: ffprobeResult.blackFrameRatio ?? sidecar?.blackFrameRatio ?? null,
      subtitleCoverageRatio:
        ffprobeResult.subtitleCoverageRatio ?? sidecar?.subtitleCoverageRatio ?? null,
      warnings: ffprobeResult.warnings,
    };
  } else if (sidecar) {
    probeSource = 'sidecar';
    merged = sidecar;
  } else {
    probeSource = 'header_fallback';
    merged = inspectBufferHeaderFallback(resolvedMediaPath, sizeBytes);
  }

  const width = merged.width ?? null;
  const height = merged.height ?? null;

  return {
    mediaPath: resolvedMediaPath,
    exists: true,
    sizeBytes,
    durationSec: merged.durationSec ?? null,
    width,
    height,
    fps: merged.fps ?? null,
    lufsIntegrated: merged.lufsIntegrated ?? null,
    peakDb: merged.peakDb ?? null,
    blackFrameRatio: merged.blackFrameRatio ?? null,
    subtitleCoverageRatio: merged.subtitleCoverageRatio ?? null,
    resolutionOk: evaluateResolutionOk(width, height, options),
    probeSource,
    ...(merged.warnings && merged.warnings.length > 0 ? { warnings: merged.warnings } : {}),
  };
}
