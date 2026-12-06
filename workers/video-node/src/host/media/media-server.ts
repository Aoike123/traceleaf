// 渲染素材服务：Remotion 的浏览器通过 localhost 读工作区里的原文件（Range / CORS）。
// 每个任务一个随机 token，只暴露本次镜头 / 成片引用到的文件；任务结束就关。
// URL：http://127.0.0.1:<port>/<token>/<id>/<basename>
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import type { AddressInfo } from 'node:net';
import { uid } from '../project/storage/store.ts';
import { openVerifiedFile } from '../project/storage/fsops.ts';
import type { HostHttpResponse } from '../adapter/types.ts';

export interface MediaServerOptions {
  idOf?: (absolutePath: string, index: number) => string | number;
}

export interface MediaServer {
  base: string;
  close: () => Promise<void>;
  server: http.Server;
}

export const MEDIA_MIME: Record<string, string> = {
  '.mp4': 'video/mp4',
  '.webm': 'video/webm',
  '.mov': 'video/quicktime',
  '.mkv': 'video/x-matroska',
  '.m4v': 'video/mp4',
  '.wav': 'audio/wav',
  '.mp3': 'audio/mpeg',
  '.flac': 'audio/flac',
  '.m4a': 'audio/mp4',
  '.ogg': 'audio/ogg',
  '.aac': 'audio/aac',
  '.opus': 'audio/ogg',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.gif': 'image/gif',
  '.svg': 'image/svg+xml',
  '.avif': 'image/avif',
  '.ttf': 'font/ttf',
  '.otf': 'font/otf',
  '.woff': 'font/woff',
  '.woff2': 'font/woff2',
};

/** Both project previews and render inputs serve one byte range per request. */
export function setMediaRange(
  res: Pick<HostHttpResponse, 'setHeader' | 'statusCode'>,
  header: string | string[] | undefined,
  size: number,
) {
  const value = String(header || '').trim();
  if (!/^bytes=/i.test(value)) {
    res.statusCode = 200;
    res.setHeader('content-length', size);
    return;
  }
  const match = /^bytes=(\d*)-(\d*)$/i.exec(value);
  if (match && (match[1] || match[2]) && size > 0) {
    const start = match[1] ? Number(match[1]) : Math.max(0, size - Number(match[2]));
    const end = match[1] && match[2] ? Math.min(Number(match[2]), size - 1) : size - 1;
    if (start <= end) {
      res.statusCode = 206;
      res.setHeader('content-range', `bytes ${start}-${end}/${size}`);
      res.setHeader('content-length', end - start + 1);
      return { start, end };
    }
  }
  res.statusCode = 416;
  res.setHeader('content-range', `bytes */${size}`);
  return;
}

/** files 是绝对路径数组。 */
export function startMediaServer(
  files: string[],
  { idOf = (_abs, i) => i }: MediaServerOptions = {},
): Promise<MediaServer> {
  const token = uid('m');
  const ids = files.map((abs, i) => String(idOf(abs, i)));
  const byId = new Map(
    ids.map((id, i) => {
      const file = files[i];
      return [
        id,
        { file, approved: fs.lstatSync(file, { bigint: true, throwIfNoEntry: false }) },
      ] as const;
    }),
  );
  const server = http.createServer((req, res) => {
    res.setHeader('access-control-allow-origin', '*');
    res.setHeader('access-control-allow-headers', '*');
    res.setHeader('x-content-type-options', 'nosniff');
    let u: URL;
    try {
      u = new URL(req.url ?? '/', 'http://x');
    } catch {
      res.statusCode = 400;
      res.end();
      return;
    }
    const parts = u.pathname.split('/').filter(Boolean);
    const entry = parts[0] === token && parts[1] !== undefined ? byId.get(parts[1]) : null;
    if (!entry?.approved) {
      res.statusCode = 404;
      res.end('not found');
      return;
    }
    let fd: number;
    let size: number;
    try {
      const opened = openVerifiedFile(entry.file, entry.approved);
      fd = opened.fd;
      size = Number(opened.stat.size);
    } catch {
      res.statusCode = 404;
      res.end('not found');
      return;
    }
    const ext = path.extname(entry.file).toLowerCase();
    res.setHeader('content-type', MEDIA_MIME[ext] || 'application/octet-stream');
    // SVG 是活动文档：和 /vw-api/media 一样关进不透明 origin。
    if (ext === '.svg') res.setHeader('content-security-policy', 'sandbox');
    res.setHeader('accept-ranges', 'bytes');
    res.setHeader('cache-control', 'no-cache');
    const range = setMediaRange(res, req.headers.range, size);
    if (req.method === 'HEAD' || res.statusCode === 416) {
      fs.closeSync(fd);
      res.end();
      return;
    }
    const stream = fs.createReadStream('', { fd, ...range });
    res.once('close', () => stream.destroy());
    stream.on('error', () => res.destroy());
    stream.pipe(res);
  });
  return new Promise<MediaServer>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address() as AddressInfo;
      resolve({
        base: `http://127.0.0.1:${address.port}/${token}/`,
        close: () =>
          new Promise<void>((done) => {
            try {
              server.close(() => done());
            } catch {
              done();
            }
          }),
        server,
      });
    });
  });
}
