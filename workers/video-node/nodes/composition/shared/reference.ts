import { compositionPath, parseComposition } from './document.ts';
import type { Composition } from './document.ts';

export interface CompositionReferenceAssetManifestItem {
  path: string;
  sha256: string;
  mime: string;
  size: number;
}

export interface CompositionReferenceBundleV1 {
  version: 1;
  name: string;
  entry: string;
  summary?: string;
  width: number;
  height: number;
  fps: number;
  duration: number;
  compositions: Record<string, Composition>;
  sources: Record<string, string>;
  assetManifest: CompositionReferenceAssetManifestItem[];
  previewAsset?: { sha256: string; mime: string };
}

export interface ReferenceAttachmentMeta {
  mime: string;
  base64: string;
}

const SHA256_RE = /^[a-f0-9]{64}$/;
const MIME_RE = /^[a-z0-9.+-]+\/[a-z0-9.+-]+$/;
const SECRET_RE =
  /(?:(?:ANTHROPIC|OPENAI|DASHSCOPE|GOOGLE|AZURE|AWS|DEEPSEEK|ELEVENLABS|MINIMAX|KLING|RUNWAY)_[A-Z0-9_]*(?:KEY|TOKEN|SECRET)\s*[:=]\s*['"`][A-Za-z0-9._-]{8,}['"`]|Bearer\s+[A-Za-z0-9._-]{20,}|-----BEGIN (?:RSA |EC |DSA |OPENSSH )?PRIVATE KEY-----|\bsk-(?:(?:ant|proj|live|svcacct|admin)-[A-Za-z0-9_-]{12,}|[A-Za-z0-9_-]{20,}))/;

const normalizePosix = (p: string) =>
  String(p || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/)+/, '');
const isPlainObj = (v: unknown): v is Record<string, unknown> =>
  !!v &&
  typeof v === 'object' &&
  !Array.isArray(v) &&
  (Object.getPrototypeOf(v) === Object.prototype || Object.getPrototypeOf(v) === null);

const err = (status: number, message: string) =>
  Object.assign(new Error(message), { status, code: 'invalid_reference' });

export function isSafeReferenceRelPath(raw: unknown): raw is string {
  if (typeof raw !== 'string') return false;
  const p = normalizePosix(raw);
  if (!p || !compositionPath(p)) return false;
  const parts = p.split('/');
  return parts.every((part) => !part.startsWith('.') && part !== 'node_modules');
}

export function containsSensitiveCredential(text: string): boolean {
  return SECRET_RE.test(text);
}

export function validateCompositionReferenceBundle(
  raw: unknown,
  attachments?: Record<string, ReferenceAttachmentMeta>,
): CompositionReferenceBundleV1 {
  if (!isPlainObj(raw)) throw err(400, '合成参考包必须是 JSON 对象');
  if (raw.version !== 1) throw err(400, '不支持的合成参考包版本');

  const name = typeof raw.name === 'string' ? raw.name.trim() : '';
  if (!name || name.length > 160) throw err(400, '合成参考名称须为 1–160 字符');

  if (!isSafeReferenceRelPath(raw.entry) || !/\.composition\.json$/i.test(raw.entry)) {
    throw err(400, '合成参考入口路径无效');
  }
  const entry = normalizePosix(raw.entry);

  let summary: string | undefined;
  if (raw.summary !== undefined) {
    if (typeof raw.summary !== 'string' || raw.summary.length > 4000) {
      throw err(400, '合成参考摘要须为 ≤4000 字符的字符串');
    }
    if (containsSensitiveCredential(raw.summary)) {
      throw err(400, '合成参考摘要包含疑似凭据信息');
    }
    summary = raw.summary.trim() || undefined;
  }

  for (const dim of ['width', 'height'] as const) {
    if (!Number.isInteger(raw[dim]) || (raw[dim] as number) < 1 || (raw[dim] as number) > 16384) {
      throw err(400, `合成参考 ${dim} 无效`);
    }
  }
  const width = raw.width as number;
  const height = raw.height as number;

  if (typeof raw.fps !== 'number' || !Number.isFinite(raw.fps) || raw.fps <= 0 || raw.fps > 240) {
    throw err(400, '合成参考 fps 无效');
  }
  if (
    typeof raw.duration !== 'number' ||
    !Number.isFinite(raw.duration) ||
    raw.duration <= 0 ||
    raw.duration > 86400
  ) {
    throw err(400, '合成参考 duration 无效');
  }
  const fps = raw.fps;
  const duration = raw.duration;

  if (!isPlainObj(raw.compositions)) throw err(400, '合成参考缺少 compositions 字典');
  const compositions: Record<string, Composition> = {};
  const compKeys = Object.keys(raw.compositions);
  if (!compKeys.length || compKeys.length > 128)
    throw err(400, '合成参考 compositions 数量须为 1–128');
  for (const k of compKeys) {
    if (!isSafeReferenceRelPath(k) || !/\.composition\.json$/i.test(k)) {
      throw err(400, `合成参考子合成路径不安全：${k}`);
    }
    const normK = normalizePosix(k);
    const parsedComp = parseComposition(raw.compositions[k]);
    if (containsSensitiveCredential(JSON.stringify(parsedComp))) {
      throw err(400, `合成文档 ${normK} 包含疑似凭据信息`);
    }
    compositions[normK] = parsedComp;
  }
  if (!Object.hasOwn(compositions, entry)) {
    throw err(400, `合成参考缺少入口合成：${entry}`);
  }

  if (!isPlainObj(raw.sources)) throw err(400, '合成参考缺少 sources 字典');
  const sources: Record<string, string> = {};
  const srcKeys = Object.keys(raw.sources);
  if (srcKeys.length > 256) throw err(400, '合成参考源码模块数量超出上限');
  for (const k of srcKeys) {
    if (!isSafeReferenceRelPath(k)) throw err(400, `合成参考源码路径不安全：${k}`);
    const val = raw.sources[k];
    if (typeof val !== 'string') throw err(400, `合成参考源码 ${k} 须为字符串`);
    if (containsSensitiveCredential(val)) throw err(400, `合成参考源码 ${k} 包含疑似凭据或密钥`);
    sources[normalizePosix(k)] = val;
  }

  if (!Array.isArray(raw.assetManifest)) throw err(400, '合成参考缺少 assetManifest 数组');
  if (raw.assetManifest.length > 256) throw err(400, '合成参考媒体附件超过 256 项');
  const assetManifest: CompositionReferenceAssetManifestItem[] = [];
  const manifestByPath = new Map<string, CompositionReferenceAssetManifestItem>();
  for (const item of raw.assetManifest) {
    if (!isPlainObj(item) || !isSafeReferenceRelPath(item.path)) {
      throw err(400, '合成参考 assetManifest 路径无效');
    }
    const normP = normalizePosix(item.path);
    const sha256 = typeof item.sha256 === 'string' ? item.sha256.trim() : '';
    const mime = typeof item.mime === 'string' ? item.mime.trim() : '';
    const size = Number(item.size);
    if (!SHA256_RE.test(sha256)) throw err(400, `合成参考附件 sha256 无效：${normP}`);
    if (!MIME_RE.test(mime)) throw err(400, `合成参考附件 MIME 无效：${normP}`);
    if (!Number.isInteger(size) || size <= 0) throw err(400, `合成参考附件 size 无效：${normP}`);
    if (attachments && !Object.hasOwn(attachments, sha256)) {
      throw err(400, `合成参考缺少附件正文：${normP} (${sha256})`);
    }
    const cleanItem = { path: normP, sha256, mime, size };
    assetManifest.push(cleanItem);
    manifestByPath.set(normP, cleanItem);
  }

  let previewAsset: { sha256: string; mime: string } | undefined;
  if (raw.previewAsset !== undefined) {
    if (!isPlainObj(raw.previewAsset)) throw err(400, 'previewAsset 无效');
    const sha256 =
      typeof raw.previewAsset.sha256 === 'string' ? raw.previewAsset.sha256.trim() : '';
    const mime = typeof raw.previewAsset.mime === 'string' ? raw.previewAsset.mime.trim() : '';
    if (!SHA256_RE.test(sha256) || !/^image\/(png|jpeg|webp)$/i.test(mime)) {
      throw err(400, 'previewAsset sha256 或 mime 无效');
    }
    if (attachments && !Object.hasOwn(attachments, sha256)) {
      throw err(400, '合成参考缺少 previewAsset 附件正文');
    }
    previewAsset = { sha256, mime };
  }

  for (const [compPath, comp] of Object.entries(compositions)) {
    for (const [sid, src] of Object.entries(comp.sources)) {
      if (src.kind === 'text') continue;
      const p = normalizePosix(src.path);
      if (src.kind === 'composition') {
        if (!Object.hasOwn(compositions, p)) {
          throw err(400, `合成 ${compPath} 的来源 ${sid} 引用了缺失子合成：${p}`);
        }
      } else if (src.kind === 'code') {
        if (!Object.hasOwn(sources, p)) {
          throw err(400, `合成 ${compPath} 的来源 ${sid} 引用了缺失源码：${p}`);
        }
      } else {
        if (!manifestByPath.has(p) && !Object.hasOwn(sources, p)) {
          throw err(400, `合成 ${compPath} 的来源 ${sid} 引用了缺失资源：${p}`);
        }
      }
    }
  }

  return {
    version: 1,
    name,
    entry,
    ...(summary ? { summary } : {}),
    width,
    height,
    fps,
    duration,
    compositions,
    sources,
    assetManifest,
    ...(previewAsset ? { previewAsset } : {}),
  };
}
