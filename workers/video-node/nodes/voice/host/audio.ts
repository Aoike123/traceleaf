import { spawn } from 'node:child_process';
export const RATE = 24000;
export function wav(pcm: Buffer) {
  const b = Buffer.alloc(44 + pcm.length);
  b.write('RIFF');
  b.writeUInt32LE(b.length - 8, 4);
  b.write('WAVEfmt ', 8);
  b.writeUInt32LE(16, 16);
  b.writeUInt16LE(1, 20);
  b.writeUInt16LE(1, 22);
  b.writeUInt32LE(RATE, 24);
  b.writeUInt32LE(RATE * 2, 28);
  b.writeUInt16LE(2, 32);
  b.writeUInt16LE(16, 34);
  b.write('data', 36);
  b.writeUInt32LE(pcm.length, 40);
  pcm.copy(b, 44);
  return b;
}
export async function decode(data: Buffer, signal?: AbortSignal): Promise<Buffer> {
  signal?.throwIfAborted();
  if (!data.length || data.length > 128 * 1024 * 1024) throw new Error('音频为空或超过 128 MiB');
  if (
    data.length > 44 &&
    data.toString('ascii', 0, 4) === 'RIFF' &&
    data.toString('ascii', 8, 12) === 'WAVE' &&
    data.toString('ascii', 12, 16) === 'fmt ' &&
    data.readUInt32LE(16) === 16 &&
    data.readUInt16LE(20) === 1 &&
    data.readUInt16LE(22) === 1 &&
    data.readUInt32LE(24) === RATE &&
    data.readUInt16LE(34) === 16 &&
    data.toString('ascii', 36, 40) === 'data' &&
    data.readUInt32LE(40) === data.length - 44 &&
    data.length % 2 === 0
  )
    return data.subarray(44);
  // 仅从 stdin 解码，禁止容器协议访问文件和网络；统一 PCM 后才能准确拼接与计算峰值。
  return new Promise((resolve, reject) => {
    const child = spawn(
      'ffmpeg',
      [
        '-v',
        'error',
        '-nostdin',
        '-protocol_whitelist',
        'pipe',
        '-i',
        'pipe:0',
        '-vn',
        '-ac',
        '1',
        '-ar',
        String(RATE),
        '-f',
        's16le',
        'pipe:1',
      ],
      { windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] },
    );
    const chunks: Buffer[] = [];
    let bytes = 0,
      reason = '';
    const abort = () => {
      reason = '音频解码已取消';
      child.kill();
    };
    signal?.addEventListener('abort', abort, { once: true });
    const timer = setTimeout(() => {
      reason = '音频解码超时';
      child.kill();
    }, 30000);
    child.stdout.on('data', (c) => {
      bytes += c.length;
      if (bytes > 128 * 1024 * 1024) {
        reason = '解码音频过大';
        child.kill();
      } else chunks.push(c);
    });
    child.stderr.resume();
    child.stdin.on('error', () => {});
    child.on('error', (e) => {
      reason = e.message;
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      signal?.removeEventListener('abort', abort);
      if (reason || code !== 0 || !bytes) reject(new Error(reason || '音频解码失败'));
      else resolve(Buffer.concat(chunks));
    });
    child.stdin.end(data);
  });
}
export function peaks(pcm: Buffer, points: number) {
  const count = pcm.length / 2;
  return Array.from({ length: points }, (_, i) => {
    let peak = 0;
    for (let n = Math.floor((i * count) / points); n < Math.floor(((i + 1) * count) / points); n++)
      peak = Math.max(peak, Math.abs(pcm.readInt16LE(n * 2)) / 32768);
    return peak;
  });
}
