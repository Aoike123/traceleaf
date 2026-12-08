import { t, type Locale } from '../../lib/i18n.ts';
import type { GlobalAssetRecord, UpsertGlobalAssetRequest } from '../../lib/bridge/platform.ts';

export const assetKindLabels = {
  picture: '画面',
  shot: '镜头',
  audio: '音频',
  voice: '音色',
  template: '模板',
} as const;

export const assetKindKeys = {
  picture: 'asset.Pictures', shot: 'asset.Shots', audio: 'asset.Audio', voice: 'asset.Voices', template: 'asset.Templates',
} as const;

export type AssetKind = keyof typeof assetKindLabels;

export const assetKindOptions = Object.entries(assetKindLabels).map(([value, label]) => ({ value, label }));

export function getAssetKind(asset: GlobalAssetRecord): AssetKind {
  if (asset.category !== 'media') return asset.category;
  const kind = asset.metadata_json?.media_kind;
  if (kind === 'picture' || kind === 'shot' || kind === 'audio') return kind;
  if (asset.preview_url?.startsWith('data:audio/')) return 'audio';
  if (asset.preview_url?.startsWith('data:video/')) return 'shot';
  const mediaUrl = [asset.source_rel_path, asset.preview_url].filter(Boolean).join(' ');
  if (/\.(wav|mp3|aac|flac|m4a|oga|ogg|opus)(?=[\s?#]|$)/i.test(mediaUrl)) return 'audio';
  if (/\.(mp4|mov|webm|mkv|m4v)(?=[\s?#]|$)/i.test(mediaUrl)) return 'shot';
  return 'picture';
}

export function assetRequest(
  fields: FormData,
  kind: AssetKind,
  original?: GlobalAssetRecord,
  lang: Locale = 'zh',
): UpsertGlobalAssetRequest {
  const read = (field: string) => String(fields.get(field) ?? '').trim();
  const title = read('title');
  const pack = read('pack');
  if (!title || !pack) throw new Error(t(lang, 'asset.InvalidName'));
  const source = read('source').replace(/\\/g, '/');
  if (/^(\/|[a-z]:)/i.test(source) || source.split('/').includes('..')) {
    throw new Error(t(lang, 'asset.InvalidPath'));
  }
  const preview = read('preview');
  if (preview && !assetPreviewUrl(preview)) throw new Error(t(lang, 'asset.InvalidPreview'));
  const category = kind === 'template' || kind === 'voice' ? kind : 'media';
  const metadata = { ...original?.metadata_json };
  if (category === 'media') metadata.media_kind = kind;
  else delete metadata.media_kind;
  const seconds = read('duration');
  return {
    id: original?.id,
    category,
    pack,
    title,
    summary: read('summary'),
    source_rel_path: source || null,
    preview_url: preview || null,
    tags: [...new Set(read('tags').split(/[,，、]/).map((tag) => tag.trim()).filter(Boolean))],
    duration_sec: seconds ? Number(seconds) : null,
    metadata_json: metadata,
  };
}

export function assetPreviewUrl(value: string | null): string | undefined {
  if (!value) return undefined;
  try {
    const protocol = new URL(value, window.location.href).protocol;
    if (['http:', 'https:', 'asset:', 'blob:'].includes(protocol)) return value;
    if (protocol === 'data:' && /^data:(image|audio|video)\//i.test(value)) return value;
  } catch {
    return undefined;
  }
  return undefined;
}
