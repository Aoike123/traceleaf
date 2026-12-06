import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { err } from '../project/storage/store.ts';
import type { AudioInfo } from './contracts.ts';

export const AUDIO_MAX = 20 * 1024 * 1024;
export const AUDIO_MIMES = [
  'audio/wav',
  'audio/x-wav',
  'audio/mpeg',
  'audio/mp3',
  'audio/flac',
  'audio/x-flac',
  'audio/mp4',
  'audio/x-m4a',
  'audio/aac',
  'audio/ogg',
];
export function audioBytes(v: unknown): Buffer {
  const obj = (v && typeof v === 'object' && !Array.isArray(v) ? v : {}) as Record<string, unknown>;
  if (
    typeof obj.mime !== 'string' ||
    !AUDIO_MIMES.includes(obj.mime) ||
    typeof obj.base64 !== 'string'
  )
    throw err(400, '只接受 wav、mp3、flac、m4a/aac、ogg 音频');
  if (obj.base64.length > Math.ceil(AUDIO_MAX / 3) * 4) throw err(413, '音频最多 20 MiB');
  if (!obj.base64 || obj.base64.length % 4 || /[^A-Za-z0-9+/=]/.test(obj.base64))
    throw err(400, '音频 base64 不合法');
  const b = Buffer.from(obj.base64, 'base64');
  if (b.length > AUDIO_MAX || b.toString('base64') !== obj.base64)
    throw err(413, '音频过大或编码不规范');
  return b;
}
export function inspectAudio(b: Buffer, mime: string): AudioInfo {
  function fail(): never {
    throw err(400, '文件不是有效音频或 MIME 与内容不符');
  }
  if (!b.length || b.length > AUDIO_MAX) throw err(413, '音频最多 20 MiB');
  const wav =
    b.length >= 44 && b.toString('ascii', 0, 4) === 'RIFF' && b.toString('ascii', 8, 12) === 'WAVE';
  const flac = b.length >= 42 && b.toString('ascii', 0, 4) === 'fLaC';
  const ogg = b.length >= 40 && b.toString('ascii', 0, 4) === 'OggS';
  const mp4 = b.length >= 24 && b.toString('ascii', 4, 8) === 'ftyp';
  let start = 0;
  if (b.length >= 10 && b.toString('ascii', 0, 3) === 'ID3')
    start = 10 + ((b[6] & 127) << 21) + ((b[7] & 127) << 14) + ((b[8] & 127) << 7) + (b[9] & 127);
  const mp3 =
    b.length > start + 4 &&
    b[start] === 255 &&
    (b[start + 1] & 0xe0) === 0xe0 &&
    (b[start + 1] & 6) !== 0;
  const aac = b.length > 7 && b[0] === 255 && (b[1] & 0xf6) === 0xf0;
  if (
    !(
      (wav && /wav$/.test(mime)) ||
      (flac && /flac$/.test(mime)) ||
      (ogg && mime === 'audio/ogg') ||
      (mp4 && ['audio/mp4', 'audio/x-m4a'].includes(mime)) ||
      (mp3 && ['audio/mpeg', 'audio/mp3'].includes(mime)) ||
      (aac && mime === 'audio/aac')
    )
  )
    fail();
  let duration: number | undefined, sampleRate: number | undefined;
  if (wav) {
    let rate = 0,
      bytes = 0,
      format = false;
    if (b.readUInt32LE(4) + 8 !== b.length) fail();
    for (let at = 12; at + 8 <= b.length; ) {
      const size = b.readUInt32LE(at + 4),
        end = at + 8 + size;
      if (end > b.length) fail();
      const tag = b.toString('ascii', at, at + 4);
      if (tag === 'fmt ') {
        if (size < 16) fail();
        sampleRate = b.readUInt32LE(at + 12);
        rate = b.readUInt32LE(at + 16);
        format = sampleRate > 0 && rate > 0 && b.readUInt16LE(at + 10) > 0;
      }
      if (tag === 'data') bytes += size;
      at = end + (size % 2);
    }
    if (!format || !bytes) fail();
    duration = bytes / rate;
  }
  if (flac) {
    if ((b[4] & 127) !== 0 || b.readUIntBE(5, 3) !== 34) fail();
    const packed = b.readBigUInt64BE(18);
    sampleRate = Number(packed >> 44n);
    if (!sampleRate) fail();
    duration = Number(packed & ((1n << 36n) - 1n)) / sampleRate;
    let at = 4;
    for (;;) {
      if (at + 4 > b.length) fail();
      const last = (b[at] & 128) !== 0,
        size = b.readUIntBE(at + 1, 3);
      at += size + 4;
      if (at > b.length) fail();
      if (last) break;
    }
    if (at + 2 >= b.length || b[at] !== 255 || (b[at + 1] & 0xfc) !== 0xf8) fail();
  }
  // 通过 stdin 探测，不创建临时音频；限制协议，容器内引用也不能触发网络或读本机文件。
  const probe = spawnSync(
    'ffprobe',
    [
      '-v',
      'error',
      '-protocol_whitelist',
      'pipe',
      '-show_entries',
      'format=duration:stream=codec_type,sample_rate,duration',
      '-of',
      'json',
      'pipe:0',
    ],
    { input: b, encoding: 'utf8', timeout: 10000, maxBuffer: 1024 * 1024, windowsHide: true },
  );
  if (!probe.error && probe.status === 0) {
    interface FfprobeOutput {
      streams?: Array<{
        codec_type?: string;
        sample_rate?: string | number;
        duration?: string | number;
      }>;
      format?: { duration?: string | number };
    }
    let r: FfprobeOutput;
    try {
      r = JSON.parse(probe.stdout) as FfprobeOutput;
    } catch {
      fail();
    }
    const audio = r.streams?.find((s) => s.codec_type === 'audio');
    if (!audio || r.streams?.some((s) => s.codec_type === 'video')) fail();
    sampleRate = Number(audio.sample_rate) || sampleRate;
    duration = Number(r.format?.duration) || Number(audio.duration) || duration;
  } else if (
    !probe.error ||
    !['ENOENT', 'EPERM', 'EACCES'].includes((probe.error as NodeJS.ErrnoException).code || '') ||
    (!wav && !flac)
  ) {
    // 没有可验证的容器元数据就拒绝，不能仅凭扩展名收下任意文件。
    throw err(400, '音频探测失败：需要可用的 ffprobe 或有效 WAV/FLAC 元数据');
  }
  if (duration !== undefined && (!Number.isFinite(duration) || duration <= 0 || duration > 300))
    throw err(400, '样音时长必须大于 0 且不超过 5 分钟');
  return {
    mime,
    bytes: b.length,
    sha256: createHash('sha256').update(b).digest('hex'),
    ...(duration !== undefined ? { duration } : {}),
    ...(sampleRate ? { sampleRate } : {}),
  };
}
