// Shared pure HTTP, error, MIME, URL-safety, and binary/stream parsing primitives for external drivers.
// ZERO imports from src/host/ or nodes/ — depends only on Node built-ins and src/shared/.

import { lookup } from 'node:dns/promises';
import http from 'node:http';
import https from 'node:https';
import { BlockList, isIP } from 'node:net';
import { Readable } from 'node:stream';

export type JsonObject = Record<string, unknown>;
export type FetchResponse = Pick<
  Response,
  'ok' | 'status' | 'text' | 'headers' | 'body' | 'arrayBuffer'
>;
export type FetchLike = (url: string, init: RequestInit) => Promise<FetchResponse>;

export interface HttpOptions {
  method?: string;
  signal?: AbortSignal;
  headers?: Record<string, string>;
  json?: unknown;
  body?: BodyInit;
  timeout?: number;
  raw?: boolean;
  preflight?: boolean;
  transferPolicy?: TransferPolicy;
}

export interface HttpClient {
  (url: string, options: HttpOptions & { raw: true }): Promise<Response>;
  <T = JsonObject>(url: string, options?: HttpOptions & { raw?: false }): Promise<T>;
}

export interface ProviderError extends Error {
  status: number;
  network?: boolean;
  ambiguous?: boolean;
  phase?: 'connect' | 'response';
  code?: string;
  body?: unknown;
  retryableOnFallback?: boolean;
  [key: string]: unknown;
}

export function errorRecord(e: unknown): Record<string, unknown> | undefined {
  try {
    if (typeof e === 'object' && e !== null) return e as Record<string, unknown>;
  } catch {
    return undefined;
  }
  return undefined;
}

function safeString(e: unknown): string {
  try {
    return String(e);
  } catch {
    return '[unknown error]';
  }
}

export function errorMessage(e: unknown): string {
  try {
    if (e instanceof Error) return e.message || e.name || safeString(e);
  } catch {
    // fallback
  }
  try {
    const rec = errorRecord(e);
    if (rec && typeof rec.message === 'string' && rec.message.length > 0) return rec.message;
  } catch {
    // fallback
  }
  return safeString(e);
}

export function errorCode(e: unknown): string | undefined {
  try {
    const rec = errorRecord(e);
    if (!rec) return undefined;
    return typeof rec.code === 'string' && rec.code.length > 0 ? rec.code : undefined;
  } catch {
    return undefined;
  }
}

export function errorStatus(e: unknown): number | undefined {
  const rec = errorRecord(e);
  if (!rec) return undefined;
  try {
    if (typeof rec.status === 'number' && Number.isFinite(rec.status)) return rec.status;
  } catch {
    // ignore
  }
  try {
    if (typeof rec.statusCode === 'number' && Number.isFinite(rec.statusCode))
      return rec.statusCode;
  } catch {
    // ignore
  }
  return undefined;
}

const LOOPBACK = new Set(['127.0.0.1', 'localhost', '[::1]']);

export const err = (
  status: number,
  msg: string,
  extra: Record<string, unknown> = {},
): ProviderError => {
  const error = new Error(msg) as ProviderError;
  error.status = status;
  return Object.assign(error, extra);
};

export function isLoopbackBase(base: unknown): boolean {
  try {
    const url = new URL(String(base));
    return ['http:', 'https:'].includes(url.protocol) && LOOPBACK.has(url.hostname);
  } catch {
    return false;
  }
}

export const privateHttpField = {
  key: 'allowPrivateHttp',
  type: 'boolean',
  optional: true,
  label: '允许内网 HTTP',
  default: false,
};

export const localKeyField = {
  ...privateHttpField,
  key: 'allowNoKey',
  label: '允许本机回环地址免密',
  default: true,
};

export function isPrivateHostname(name: string): boolean {
  return (
    (/^(?:10\.|172\.(?:1[6-9]|2\d|3[01])\.|192\.168\.)\d/.test(name) &&
      /^\d+\.\d+\.\d+\.\d+$/.test(name)) ||
    name.endsWith('.local') ||
    /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/i.test(name)
  );
}
export function checkHttpBase(
  base: unknown,
  { allow, allowPrivateHttp }: { allow?: readonly string[]; allowPrivateHttp?: boolean } = {},
): string {
  if (typeof base !== 'string') throw err(400, '地址必须是字符串');
  let u: URL;
  try {
    u = new URL(base);
  } catch {
    throw err(400, `地址不是合法 URL：${base}`);
  }
  if (u.username || u.password || u.search || u.hash)
    throw err(400, '地址里不能带账号、查询串或 #');
  if (
    u.protocol === 'http:' &&
    !LOOPBACK.has(u.hostname) &&
    !(
      (allowPrivateHttp === true || process.env.VW_ALLOW_PRIVATE_HTTP === '1') &&
      isPrivateHostname(u.hostname)
    )
  )
    throw err(400, 'http 地址只能是本机回环（127.0.0.1 / localhost）；外网请用 https');
  if (u.protocol !== 'http:' && u.protocol !== 'https:') throw err(400, '只接 http / https');
  if (allow && !allow.includes(u.origin)) throw err(400, `地址只能是：${allow.join('、')}`);
  return u.origin + (u.pathname.replace(/\/+$/, '') || '');
}

export interface TransferPolicy {
  providerBases?: readonly unknown[];
  allowPrivateHttp?: boolean;
}

const blockedAddresses = new BlockList();
for (const [base, prefix] of [
  ['0.0.0.0', 8],
  ['10.0.0.0', 8],
  ['100.64.0.0', 10],
  ['127.0.0.0', 8],
  ['169.254.0.0', 16],
  ['172.16.0.0', 12],
  ['192.168.0.0', 16],
  ['224.0.0.0', 3],
] as const)
  blockedAddresses.addSubnet(base, prefix, 'ipv4');
for (const [base, prefix] of [
  ['::', 96],
  ['fc00::', 7],
  ['fe80::', 10],
  ['fec0::', 10],
  ['ff00::', 8],
  ['64:ff9b::', 96],
  ['2002::', 16],
  ['2001::', 32],
] as const)
  blockedAddresses.addSubnet(base, prefix, 'ipv6');

export async function guardedTransfer(
  target: string,
  init: RequestInit,
  policy: TransferPolicy,
  fetchImpl: FetchLike = fetch,
): Promise<FetchResponse> {
  const url = new URL(target);
  const host = url.hostname.replace(/^\[|\]$/g, '').toLowerCase();
  const sameOrigin = policy.providerBases?.some(
    (base) => typeof base === 'string' && URL.canParse(base) && new URL(base).origin === url.origin,
  );
  const trusted = sameOrigin || policy.allowPrivateHttp === true;
  const denied = () => err(400, '传输目标地址或解析 IP 不允许', { code: 'UNSAFE_TRANSFER_URL' });
  if (
    url.username ||
    url.password ||
    !['http:', 'https:'].includes(url.protocol) ||
    (url.protocol === 'http:' && !trusted)
  )
    throw denied();

  const checkAddress = (address: string, family: number) => {
    const privateIp = blockedAddresses.check(address, family === 4 ? 'ipv4' : 'ipv6');
    if ((privateIp && !trusted) || (!privateIp && url.protocol === 'http:' && !sameOrigin))
      throw denied();
  };
  const family = isIP(host);
  if (family) checkAddress(host, family);
  else if (
    !trusted &&
    (isPrivateHostname(host.replace(/\.$/, '')) || /(?:^|\.)localhost\.?$/.test(host))
  )
    throw denied();

  const resolveAddresses = async () => {
    const addresses = await lookup(host, { all: true });
    if (!addresses.length) throw denied();
    for (const { address, family } of addresses) checkAddress(address, family);
    return addresses;
  };
  init.signal?.throwIfAborted();
  if (fetchImpl !== fetch) {
    if (!family) {
      try {
        await resolveAddresses();
      } catch (error) {
        // An injected fixture can serve a reserved domain with no DNS record.
        if (
          !/\.(?:test|invalid|example)\.?$/.test(host) ||
          (error as NodeJS.ErrnoException).code !== 'ENOTFOUND'
        )
          throw error;
      }
    }
    init.signal?.throwIfAborted();
    return fetchImpl(url.href, init);
  }

  // The socket consumes the checked answers directly, retaining Host and TLS hostname validation.
  return new Promise<Response>((resolve, reject) => {
    const request = (url.protocol === 'https:' ? https : http).request(
      url,
      {
        method: init.method,
        headers: Object.fromEntries(new Headers(init.headers)),
        signal: init.signal ?? undefined,
        agent: false,
        lookup: (_hostname, options, callback) => {
          resolveAddresses().then(
            (addresses) => {
              if (options.all) callback(null, addresses);
              else callback(null, addresses[0].address, addresses[0].family);
            },
            (error) => callback(error, '', 0),
          );
        },
      },
      (incoming) => {
        try {
          const headers = new Headers();
          for (let i = 0; i < incoming.rawHeaders.length; i += 2)
            headers.append(incoming.rawHeaders[i], incoming.rawHeaders[i + 1]);
          const status = incoming.statusCode!;
          const empty = [204, 205, 304].includes(status);
          if (empty) incoming.resume();
          const body = empty
            ? null
            : (Readable.toWeb(incoming, {
                strategy: { highWaterMark: 64 * 1024, size: (chunk) => chunk.byteLength },
              }) as ReadableStream<Uint8Array>);
          resolve(new Response(body, { status, headers }));
        } catch (error) {
          incoming.destroy();
          reject(error);
        }
      },
    );
    request.on('error', reject);
    request.end(init.body);
  });
}

export const MAX_RESPONSE_BYTES = 32 * 1024 * 1024;

export async function readResponseBytes(
  response: Pick<Response, 'headers' | 'body'>,
  limit = MAX_RESPONSE_BYTES,
) {
  const oversized = () =>
    err(413, '服务商响应超过字节上限', { ambiguous: true, phase: 'response' });
  if (Number(response.headers.get('content-length')) > limit) {
    void response.body?.cancel().catch(() => {});
    throw oversized();
  }
  const reader = response.body?.getReader();
  if (!reader) return Buffer.alloc(0);
  let bytes: Buffer = Buffer.alloc(0);
  let size = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      const nextSize = size + value.byteLength;
      if (nextSize > limit) {
        void reader.cancel().catch(() => {});
        throw oversized();
      }
      if (nextSize > bytes.length) {
        const capacity = Math.min(limit, Math.max(nextSize, 2 * bytes.length));
        const grown = Buffer.allocUnsafe(capacity);
        bytes.copy(grown, 0, 0, size);
        bytes = grown;
      }
      bytes.set(value, size);
      size = nextSize;
    }
    return bytes.subarray(0, size);
  } finally {
    reader.releaseLock();
  }
}

const PRE_EXEC_CODES = new Set([
  'ECONNREFUSED',
  'ENOTFOUND',
  'EAI_AGAIN',
  'EHOSTUNREACH',
  'ENETUNREACH',
  'ERR_INVALID_URL',
]);

/** Unified HTTP client with timeout & connect vs response ambiguous classification. */
export function makeHttp({
  fetchImpl = fetch as unknown as FetchLike,
  label = '服务商',
}: {
  fetchImpl?: FetchLike;
  label?: string;
} = {}): HttpClient {
  return async function http(
    url: string,
    {
      signal,
      method = 'GET',
      headers = {},
      json,
      body,
      timeout = 30000,
      raw = false,
      transferPolicy,
    }: HttpOptions = {},
  ) {
    signal?.throwIfAborted();
    const timeoutSignal = AbortSignal.timeout(timeout);
    let r: FetchResponse;
    try {
      const init: RequestInit = {
        method,
        redirect: 'error',
        signal: signal ? AbortSignal.any([signal, timeoutSignal]) : timeoutSignal,
        headers: {
          ...(json !== undefined ? { 'Content-Type': 'application/json' } : {}),
          ...headers,
        },
        body: json !== undefined ? JSON.stringify(json) : body,
        ...(body &&
        typeof body !== 'string' &&
        !(body instanceof Uint8Array) &&
        !(typeof FormData !== 'undefined' && body instanceof FormData)
          ? { duplex: 'half' }
          : {}),
      };
      r = transferPolicy
        ? await guardedTransfer(url, init, transferPolicy, fetchImpl)
        : await fetchImpl(url, init);
      if (transferPolicy && r.status >= 300 && r.status < 400) {
        await r.body?.cancel();
        throw err(400, '上传地址不允许重定向');
      }
    } catch (e: unknown) {
      signal?.throwIfAborted();
      if (errorStatus(e)) throw e;
      const rec = errorRecord(e);
      const cause = errorRecord(rec?.cause);
      const code = String(cause?.code || rec?.code || '');
      const phase: 'connect' | 'response' = PRE_EXEC_CODES.has(code) ? 'connect' : 'response';
      const ambiguous = phase === 'response';
      throw err(
        503,
        `连不上「${label}」：${code || (typeof rec?.name === 'string' && rec.name) || errorMessage(e)}`,
        { network: true, ambiguous, phase },
      );
    }
    if (raw && r.ok) return r;
    let text: string;
    try {
      text = (await readResponseBytes(r)).toString('utf8').replace(/^\uFEFF/, '');
    } catch (e: unknown) {
      signal?.throwIfAborted();
      if (errorStatus(e) === 413) throw e;
      const rec = errorRecord(e);
      const cause = errorRecord(rec?.cause);
      const code = String(cause?.code || rec?.code || '');
      throw err(
        503,
        `读取「${label}」响应失败：${code || (typeof rec?.name === 'string' && rec.name) || errorMessage(e)}`,
        { network: true, ambiguous: true, phase: 'response' },
      );
    }
    let j: unknown;
    try {
      j = text ? JSON.parse(text) : {};
    } catch {
      j = { raw: text.slice(0, 300) };
    }
    if (!r.ok) {
      const rec = errorRecord(j);
      const errObj = errorRecord(rec?.error);
      const baseResp = errorRecord(rec?.base_resp);
      const m =
        errObj?.message ||
        rec?.message ||
        (typeof rec?.error === 'string' ? rec.error : '') ||
        baseResp?.status_msg ||
        rec?.detail ||
        rec?.raw ||
        '';
      const ambiguous = r.status === 502 || r.status === 504;
      throw err(
        r.status === 401 || r.status === 403 ? 401 : r.status,
        `「${label}」返回 ${r.status}${m ? `：${String(m).slice(0, 300)}` : ''}`,
        { body: j, ambiguous, upstreamStatus: r.status },
      );
    }
    return j;
  } as HttpClient;
}

export const MIME_EXT: Record<string, string> = {
  'image/png': '.png',
  'image/jpeg': '.jpg',
  'image/webp': '.webp',
  'image/gif': '.gif',
  'video/mp4': '.mp4',
  'video/quicktime': '.mov',
  'audio/wav': '.wav',
  'audio/x-wav': '.wav',
  'audio/mpeg': '.mp3',
  'audio/mp3': '.mp3',
  'audio/flac': '.flac',
  'audio/ogg': '.ogg',
  'audio/opus': '.opus',
  'application/json': '.json',
  'application/x-ndjson': '.jsonl',
  'text/plain': '.txt',
  'text/markdown': '.md',
  'text/csv': '.csv',
  'text/yaml': '.yaml',
  'application/yaml': '.yaml',
};

export const EXT_MIME: Record<string, string> = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.gif': 'image/gif',
  '.mp4': 'video/mp4',
  '.mov': 'video/quicktime',
  '.wav': 'audio/wav',
  '.mp3': 'audio/mpeg',
  '.flac': 'audio/flac',
  '.ogg': 'audio/ogg',
  '.opus': 'audio/opus',
  '.m4a': 'audio/mp4',
  '.json': 'application/json',
  '.jsonl': 'application/x-ndjson',
  '.txt': 'text/plain',
  '.md': 'text/markdown',
  '.csv': 'text/csv',
  '.yaml': 'text/yaml',
  '.yml': 'text/yaml',
};

export const bearerAuth = (key: string): Record<string, string> =>
  key ? { Authorization: `Bearer ${key}` } : {};

export const stripTrailingSlash = (s: unknown): string => {
  let v = String(s || '');
  while (v.endsWith('/')) v = v.slice(0, -1);
  return v;
};

export function parseWxHSize(size: unknown): { width: number; height: number } | null {
  const m = /^\s*(\d+)\s*[x×X*]\s*(\d+)\s*$/.exec(String(size ?? ''));
  return m ? { width: Number(m[1]), height: Number(m[2]) } : null;
}

export function extOfUrl(url: string): string {
  try {
    const m = /\.([a-z0-9]+)$/i.exec(new URL(url).pathname);
    return m ? `.${m[1].toLowerCase()}` : '';
  } catch {
    return '';
  }
}

export function sniffImageMagic(buf: Buffer): { mime: string; ext: string } | null {
  if (buf.length >= 8 && buf[0] === 0x89 && buf[1] === 0x50 && buf[2] === 0x4e && buf[3] === 0x47)
    return { mime: 'image/png', ext: '.png' };
  if (buf.length >= 3 && buf[0] === 0xff && buf[1] === 0xd8 && buf[2] === 0xff)
    return { mime: 'image/jpeg', ext: '.jpg' };
  if (
    buf.length >= 12 &&
    buf.toString('ascii', 0, 4) === 'RIFF' &&
    buf.toString('ascii', 8, 12) === 'WEBP'
  )
    return { mime: 'image/webp', ext: '.webp' };
  if (buf.length >= 6 && /^GIF8[79]a/.test(buf.toString('ascii', 0, 6)))
    return { mime: 'image/gif', ext: '.gif' };
  return null;
}

export function decodeBase64Artifact(
  raw: unknown,
  kind: 'image' | 'audio' | 'video' | 'file' = 'image',
  defaultMime = '',
): { kind: 'image' | 'audio' | 'video' | 'file'; mime?: string; ext?: string; data: Buffer } {
  let dataMime = '';
  let b64 = String(raw || '');
  const m = /^data:([^;,]+);base64,(.*)$/is.exec(b64);
  if (m) {
    dataMime = m[1].toLowerCase();
    b64 = m[2];
  }
  const buf = Buffer.from(b64, 'base64');
  if (!buf.length) throw err(502, '返回 base64 产物为空');
  const sniffed = kind === 'image' ? sniffImageMagic(buf) : null;
  const mime =
    dataMime === 'image/jpg' ? 'image/jpeg' : dataMime || sniffed?.mime || defaultMime || '';
  const ext = (mime && MIME_EXT[mime]) || sniffed?.ext || '';
  return { kind, ...(mime ? { mime } : {}), ...(ext ? { ext } : {}), data: buf };
}

export function decodeHexArtifact(s: unknown): Buffer | null {
  const h = String(s || '').replace(/\s+/g, '');
  if (!h || h.length % 2 !== 0 || !/^[0-9a-f]+$/i.test(h)) return null;
  return Buffer.from(h, 'hex');
}

export function takeJsonObject(s: string): { raw: string; rest: string } | null {
  let start = -1;
  let depth = 0;
  let inStr = false;
  let esc = false;
  for (let i = 0; i < s.length; i += 1) {
    const ch = s.charCodeAt(i);
    if (start < 0) {
      if (ch === 123) {
        start = i;
        depth = 1;
      }
      continue;
    }
    if (inStr) {
      if (esc) esc = false;
      else if (ch === 92) esc = true;
      else if (ch === 34) inStr = false;
      continue;
    }
    if (ch === 34) inStr = true;
    else if (ch === 123) depth += 1;
    else if (ch === 125) {
      depth -= 1;
      if (depth === 0) return { raw: s.slice(start, i + 1), rest: s.slice(i + 1) };
    }
  }
  return null;
}

export function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  if (signal?.aborted) return Promise.reject(signal.reason);
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal?.reason);
    };
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

export const asObject = (v: unknown): Record<string, unknown> =>
  v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : {};

export const clamp = (n: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, n));

export const pickHttpUrl = (v: unknown): string =>
  typeof v === 'string' && /^https?:\/\//i.test(v) ? v : '';

export const toStringArray = (v: unknown): string[] =>
  Array.isArray(v)
    ? v.filter((x): x is string => typeof x === 'string' && Boolean(x))
    : typeof v === 'string' && v
      ? [v]
      : [];

export function assetUrl(a: unknown): string {
  if (!a) return '';
  if (typeof a === 'string') return a;
  const asset = a as { remote?: unknown; dataUri?: () => string; rel?: unknown; id?: unknown };
  const u = asset.remote || (typeof asset.dataUri === 'function' ? asset.dataUri() : '');
  if (!u || typeof u !== 'string')
    throw err(400, `素材「${asset.rel || asset.id || '?'}」没有可用的内容`);
  return u;
}

export const assetKind = (a: unknown): string =>
  (a && typeof a === 'object' ? (a as { kind?: string }).kind : undefined) || 'image';
