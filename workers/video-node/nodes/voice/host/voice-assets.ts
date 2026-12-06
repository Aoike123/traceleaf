import { createHash, randomUUID } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import type { AssetActor, AssetItem, AssetType, VoiceAssetsPort } from './types.ts';

const AUDIO_MAX = 20 * 1024 * 1024;
const AUDIO_MIMES = [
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

const err = (status: number, message: string, extra: Record<string, unknown> = {}) =>
  Object.assign(new Error(message), { status, ...extra });

const digest = (value: unknown) =>
  createHash('sha256').update(JSON.stringify(value)).digest('hex');

function safePath(file: string, directory = false): boolean {
  let exists = false;
  for (let at = path.resolve(file); ; at = path.dirname(at)) {
    const stat = fs.lstatSync(at, { throwIfNoEntry: false });
    if (stat) {
      if (
        stat.isSymbolicLink() ||
        (stat.isFile() && stat.nlink !== 1) ||
        (!stat.isFile() && !stat.isDirectory())
      ) {
        throw err(403, '安全路径校验失败：不允许符号链接或特殊文件');
      }
      if (at === path.resolve(file)) {
        exists = directory ? stat.isDirectory() : stat.isFile();
      }
    }
    const parent = path.dirname(at);
    if (parent === at) break;
  }
  return exists;
}

function readPlain(file: string, maxBytes: number): string {
  const st = fs.lstatSync(file);
  if (st.isSymbolicLink() || !st.isFile() || st.nlink !== 1 || st.size > maxBytes) {
    throw err(403, '缓存文件不是安全的普通文件');
  }
  return fs.readFileSync(file, 'utf8');
}

function atomicWrite(file: string, content: Buffer | string): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const tmp = path.join(path.dirname(file), `.tmp-${randomUUID()}`);
  try {
    fs.writeFileSync(tmp, content, { flag: 'wx' });
    fs.renameSync(tmp, file);
  } catch (e) {
    fs.rmSync(tmp, { force: true });
    throw e;
  }
}

export interface ManagedVoice {
  kind: 'managed-voice';
  id: string;
  abs: string;
  mime: string;
  sha256: string;
  transcript: string;
  label: string;
  base64(): string;
  cached(provider: unknown, value?: string): string | undefined;
}

const address = (id: string) => ({ pack: 'voice', type: 'voice.timbre', id });
const isCloneReady = (item: AssetItem) =>
  Boolean(item.audio?.sha256 && String(item.extra?.transcript || '').trim());

export function createVoiceAssets(): AssetType {
  return {
    type: 'voice.timbre',
    label: '音色',
    description: '试听并收藏喜欢的声音，搭配样音原文，用于作品配音。',
    assetClass: 'user',
    sources: ['managed'],
    isCloneReady,
    input: {
      kind: 'audio',
      accept: [...AUDIO_MIMES],
      maxBytes: AUDIO_MAX,
      fields: [
        { key: 'transcript', label: '样音原文', multiline: true, required: true },
        { key: 'notes', label: '备注', multiline: true },
      ],
    },
    list(q, ctx) {
      return ctx.browse(
        ctx.managed().map((i) => ({
          ...i,
          cloneReady: isCloneReady(i),
          preview: {
            kind: 'audio' as const,
            url: '/vw-api/p/voice/preview?' + new URLSearchParams(address(i.id)),
          },
        })),
        q,
      );
    },
    read() {
      throw err(404, '音色不存在');
    },
    register(input) {
      if (input.content.kind !== 'binary') throw err(400, '音色必须提供二进制音频');
      if (!input.extra?.transcript?.trim()) throw err(400, '样音原文不能为空');
      if (Object.keys(input.extra || {}).some((k) => !['transcript', 'notes'].includes(k)))
        throw err(400, '音色 extra 只接受 transcript 与 notes');
      return { content: input.content };
    },
    update(input, existing) {
      if (input.extra !== undefined) {
        if (Object.keys(input.extra).some((k) => !['transcript', 'notes'].includes(k))) {
          throw err(400, '音色 extra 只接受 transcript 与 notes');
        }
        if ('transcript' in input.extra && !String(input.extra.transcript || '').trim()) {
          throw err(400, '样音原文不能为空');
        }
      }
      if (input.content !== undefined) {
        if (input.content.kind !== 'binary') throw err(400, '音色必须提供二进制音频');
        if (input.transcriptChecked !== true) {
          throw err(400, '替换样音前必须逐字核对样音原文（transcriptChecked: true）');
        }
        const pairedTranscript =
          typeof input.extra?.transcript === 'string' && input.extra.transcript.trim().length > 0;
        const existingTranscript =
          typeof existing.extra?.transcript === 'string' &&
          existing.extra.transcript.trim().length > 0;
        const hasTranscript =
          pairedTranscript || (input.extra?.transcript === undefined && existingTranscript);
        if (!hasTranscript) {
          throw err(400, '替换样音时必须提供或保留非空样音原文（transcript）');
        }
      }
      return {
        ...(input.content !== undefined ? { content: input.content } : {}),
        ...(input.extra !== undefined ? { extra: input.extra } : {}),
      };
    },
  };
}

interface VoicePreviewRequest {
  method?: string;
  url?: string;
  headers?: { range?: string };
}

interface VoicePreviewResponse {
  statusCode: number;
  setHeader(name: string, value: string | number): void;
  end(chunk?: unknown): void;
}

export const voiceCacheKey = (id: string, sampleHash: string, provider: unknown, transcript = '') =>
  digest([id, sampleHash, provider, transcript]);
export function createVoiceLibrary(assets: VoiceAssetsPort, configDir?: string) {
  function has(id: string, actor: AssetActor = { mode: 'human' }): boolean {
    if (typeof id !== 'string' || !/^m_[a-f0-9]{32}$/.test(id)) return false;
    try {
      assets.binary(address(id), actor);
      return true;
    } catch {
      return false;
    }
  }
  async function resolve(value: string, actor: AssetActor): Promise<ManagedVoice> {
    let id = value;
    if (
      typeof value !== 'string' ||
      !value.trim() ||
      value.length > 160 ||
      /^(?:[a-z0-9.-]+__)?(?:artifact|asset|job)_|^[a-z]+:|[/\\]|\.(?:wav|mp3|flac|ogg|m4a|aac)$/i.test(
        value,
      )
    )
      throw err(400, 'voice 只能是音色库 ID 或唯一名称，先把样音登记进音色库');
    if (!/^m_[a-f0-9]{32}$/.test(value)) {
      const matches: Array<{ id: string; label: string }> = [];
      let cursor: string | undefined;
      do {
        const page = await assets.list({ ...address(''), q: value, cursor, limit: 100 }, actor);
        matches.push(...page.items.filter((i) => i.label === value));
        cursor = page.next;
      } while (cursor && matches.length < 6);
      if (matches.length !== 1)
        throw err(
          400,
          matches.length
            ? `音色名称「${value}」有多个候选，请选 ID：${matches
                .slice(0, 6)
                .map((i) => `${i.label} ${i.id}`)
                .join('；')}`
            : `音色库没有「${value}」，先把样音登记进音色库。`,
        );
      id = matches[0].id;
    }
    const data = assets.binary(address(id), actor);
    const transcript = data.extra.transcript || '';
    const currentSample = () => {
      const now = assets.binary(address(id), actor);
      if (now.audio.sha256 !== data.audio.sha256 || (now.extra.transcript || '') !== transcript)
        throw err(409, '样音或原文已变化，请重新解析');
      return now;
    };
    return {
      kind: 'managed-voice',
      id,
      abs: data.abs,
      mime: data.audio.mime,
      sha256: data.audio.sha256,
      transcript,
      label: data.label,
      base64: () => currentSample().data.toString('base64'),
      cached(provider, value?) {
        currentSample();
        const key = voiceCacheKey(id, data.audio.sha256, provider, transcript);
        if (!configDir) return undefined;
        const dir = path.join(configDir, 'adapter-cache'),
          file = path.join(dir, key + '.json');
        if (value !== undefined) {
          safePath(dir, true);
          safePath(file);
          fs.mkdirSync(dir, { recursive: true });
          atomicWrite(file, JSON.stringify({ value }));
          return value;
        }
        if (!safePath(file)) return undefined;
        // Older drivers cached entire inline data URIs. Treat oversized cache entries as misses.
        if (fs.statSync(file).size > 65536) return undefined;
        const row = JSON.parse(readPlain(file, 65536));
        return typeof row.value === 'string' ? row.value : undefined;
      },
    };
  }
  async function preview(req: VoicePreviewRequest, res: VoicePreviewResponse) {
    try {
      if (!['GET', 'HEAD'].includes(req.method || '')) throw err(405, '只接受 GET / HEAD');
      const q = Object.fromEntries(new URL(req.url || '/', 'http://x').searchParams);
      if (q.pack !== 'voice' || q.type !== 'voice.timbre') throw err(404, '没有这种试听');
      const { data, audio } = assets.binary(
        { pack: q.pack, type: q.type, id: q.id || '' },
        { mode: 'human' },
      );
      const range = req.headers?.range;
      let start = 0,
        end = data.length - 1;
      if (range) {
        const m = /^bytes=(\d*)-(\d*)$/.exec(range);
        if (!m || (!m[1] && !m[2])) throw err(416, 'Range 无效');
        start = m[1] ? Number(m[1]) : Math.max(0, data.length - Number(m[2]));
        end = m[1] && m[2] ? Math.min(Number(m[2]), end) : end;
        if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start > end || start < 0)
          throw err(416, 'Range 越界');
      }
      res.statusCode = range ? 206 : 200;
      res.setHeader('content-type', audio.mime);
      res.setHeader('content-length', end - start + 1);
      res.setHeader('accept-ranges', 'bytes');
      res.setHeader('cache-control', 'private, no-store');
      res.setHeader('x-content-type-options', 'nosniff');
      if (range) res.setHeader('content-range', `bytes ${start}-${end}/${data.length}`);
      res.end(req.method === 'HEAD' ? undefined : data.subarray(start, end + 1));
    } catch (e: unknown) {
      const status =
        e && typeof e === 'object' && 'status' in e && typeof e.status === 'number'
          ? e.status
          : 500;
      const message = e instanceof Error ? e.message : String(e);
      res.statusCode = status;
      res.setHeader('content-type', 'application/json; charset=utf-8');
      res.end(JSON.stringify({ error: message }));
    }
  }
  return { resolve, preview, has };
}
