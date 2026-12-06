import { err } from '../shared/http.ts';
import { rulesToJsonSchema } from '../shared/parameters.ts';
import type {
  ParameterRule,
  ProviderCategory,
  ProviderModels,
  ProviderState,
  ResolvedOperationSchema,
} from '../shared/types.ts';

export const IMAGE_MODELS = [
  {
    id: 'wan2.7-image',
    label: '万相 2.7 图像',
    note: '同步出图，参考图 ≤9 张；size 收 1K/2K 或 宽*高',
  },
  { id: 'wan2.7-image-pro', label: '万相 2.7 图像 Pro', note: '同步；4K 仅限无图、非组图' },
  {
    id: 'qwen-image-2.0',
    label: 'Qwen Image 2.0',
    note: '同步；支持 negative_prompt，编辑 1–3 张参考图，n ≤6',
  },
  { id: 'qwen-image-2.0-pro', label: 'Qwen Image 2.0 Pro', note: '同步；支持 negative_prompt' },
  { id: 'wan2.6-t2i', label: '万相 2.6 文生图', note: '同步 / 异步均可（本驱动走同步）' },
  { id: 'wan2.5-t2i-preview', label: '万相 2.5 文生图', note: '旧版，只能异步' },
  {
    id: 'wan2.2-t2i-plus',
    label: '万相 2.2 文生图 Plus',
    note: '旧版，只能异步；厂商 n 默认 4，这里始终显式传',
  },
  { id: 'wanx2.1-t2i-turbo', label: '万相 2.1 文生图 Turbo', note: '旧版，只能异步' },
  { id: 'wanx2.0-t2i-turbo', label: '万相 2.0 文生图 Turbo', note: '旧版，只能异步' },
];

export const VIDEO_MODELS = [
  {
    id: 'wan2.6-t2v',
    label: '万相 2.6 文生视频',
    note: '异步；2–15 秒，宽高比 + 分辨率换算成 size',
  },
  { id: 'wan2.6-i2v', label: '万相 2.6 图生视频', note: '异步；首帧生视频，比例跟随输入图' },
  {
    id: 'wan2.6-r2v',
    label: '万相 2.6 参考生视频',
    note: '异步；input.reference_urls，图片 + 视频合计 ≤5',
  },
  { id: 'wan2.7-t2v', label: '万相 2.7 文生视频', note: '异步；resolution + ratio，2–15 秒' },
  {
    id: 'wan2.7-i2v',
    label: '万相 2.7 图生视频',
    note: '异步；input.media 首帧 / 尾帧，无 ratio（比例跟随输入图）',
  },
  {
    id: 'wan2.7-r2v',
    label: '万相 2.7 参考生视频',
    note: '异步；input.media 参考图 / 视频 ≤5，另可带 1 张首帧',
  },
  { id: 'wan2.5-t2v-preview', label: '万相 2.5 文生视频', note: '异步；时长只能 5 或 10 秒' },
  { id: 'wan2.2-t2v-plus', label: '万相 2.2 文生视频 Plus', note: '异步；固定 5 秒' },
  {
    id: 'wan2.2-i2v-plus',
    label: '万相 2.2 图生视频 Plus',
    note: '异步；固定 5 秒，480P / 1080P',
  },
  { id: 'wanx2.1-t2v-turbo', label: '万相 2.1 文生视频 Turbo', note: '异步；固定 5 秒' },
  { id: 'wanx2.1-i2v-plus', label: '万相 2.1 图生视频 Plus', note: '异步；固定 5 秒，仅 720P' },
  {
    id: 'wan2.2-kf2v-flash',
    label: '万相 2.2 首尾帧生视频',
    note: '异步；走 image2video 端点，固定 5 秒',
  },
  {
    id: 'wanx2.1-kf2v-plus',
    label: '万相 2.1 首尾帧生视频',
    note: '异步；走 image2video 端点，固定 5 秒',
  },
];

export const SPEECH_MODELS = [
  { id: 'cosyvoice-v2', label: 'CosyVoice v2', note: '同步；支持 rate / format / seed' },
  {
    id: 'cosyvoice-v3.5-plus',
    label: 'CosyVoice v3.5 Plus',
    note: '同步；音色须在该模型的音色表里',
  },
  {
    id: 'cosyvoice-v3.5-flash',
    label: 'CosyVoice v3.5 Flash',
    note: '同步；音色须在该模型的音色表里',
  },
  {
    id: 'cosyvoice-v3-plus',
    label: 'CosyVoice v3 Plus',
    note: '同步；音色须在该模型的音色表里',
  },
  {
    id: 'cosyvoice-v3-flash',
    label: 'CosyVoice v3 Flash',
    note: '同步；音色须在该模型的音色表里',
  },
  {
    id: 'qwen3-tts-flash',
    label: 'Qwen3 TTS Flash',
    note: '同步；只有 text / voice / language_type，语速、格式、seed 无法映射',
  },
];

export const BUILTIN_MODELS: ProviderModels = {
  image: IMAGE_MODELS,
  video: VIDEO_MODELS,
  speech: SPEECH_MODELS,
};

export const IMAGE_RATIO: Record<string, [number, number]> = {
  '1:1': [1024, 1024],
  '4:3': [1152, 864],
  '3:4': [864, 1152],
  '16:9': [1280, 720],
  '9:16': [720, 1280],
  '3:2': [1248, 832],
  '2:3': [832, 1248],
  '21:9': [1344, 576],
};

export const IMAGE_RATIO_BIG: Record<string, [number, number]> = {
  '1:1': [1280, 1280],
  '4:3': [1472, 1104],
  '3:4': [1104, 1472],
  '16:9': [1696, 960],
  '9:16': [960, 1696],
};

const ALL5 = ['16:9', '9:16', '1:1', '4:3', '3:4'];
export const VIDEO_SIZE: Record<string, Record<string, [number, number]>> = {
  '16:9': { '480p': [832, 480], '720p': [1280, 720], '1080p': [1920, 1080] },
  '9:16': { '480p': [480, 832], '720p': [720, 1280], '1080p': [1080, 1920] },
  '1:1': { '480p': [624, 624], '720p': [960, 960], '1080p': [1440, 1440] },
  '4:3': { '720p': [1088, 832], '1080p': [1632, 1248] },
  '3:4': { '720p': [832, 1088], '1080p': [1248, 1632] },
};

const RANK: Record<string, number> = { '480p': 0, '720p': 1, '1080p': 2 };
export const normRes = (v: unknown) => String(v || '').toLowerCase();

export function videoTiers(model: string): Record<string, string[]> {
  if (/^wan2\.2-t2v/.test(model))
    return { '480p': ['16:9', '9:16', '1:1'], '1080p': ['16:9', '9:16', '1:1'] };
  if (/^wanx2\.1-t2v-plus/.test(model)) return { '720p': ALL5 };
  if (/^wanx2\.1-t2v-turbo/.test(model)) return { '480p': ['16:9', '9:16', '1:1'], '720p': ALL5 };
  if (/^wan2\.5-t2v/.test(model))
    return { '480p': ['16:9', '9:16', '1:1'], '720p': ALL5, '1080p': ALL5 };
  return { '720p': ALL5, '1080p': ALL5 };
}

export function imageSize(model: string, size: unknown, ratio: unknown): string | undefined {
  if (size) return String(size).trim().replace(/[x×X]/g, '*');
  if (!ratio) return undefined;
  const table = /^wan2\.(5|6)-t2i/.test(model) ? IMAGE_RATIO_BIG : IMAGE_RATIO;
  const dims = table[String(ratio)];
  if (!dims)
    throw err(
      400,
      `图片画幅只支持 ${Object.keys(table).join(' / ')}（收到 ${ratio}）；也可以直接用 size 写宽*高`,
    );
  return dims.join('*');
}

export function sizeFromRatio(model: string, ratio: unknown, resolution: unknown) {
  const tiers = videoTiers(model);
  const want = normRes(resolution);
  const ratioStr = String(ratio);
  const wantRank = RANK[want || '720p'] ?? 1;
  const order = Object.keys(tiers).sort(
    (a, b) =>
      Math.abs((RANK[a] ?? 0) - wantRank) - Math.abs((RANK[b] ?? 0) - wantRank) ||
      (RANK[b] ?? 0) - (RANK[a] ?? 0),
  );
  for (const tier of order) {
    if (!tiers[tier].includes(ratioStr)) continue;
    const dims = VIDEO_SIZE[ratioStr]?.[tier];
    if (!dims) continue;
    return { size: dims.join('*'), tier, swapped: !!want && tier !== want };
  }
  const all = [...new Set(Object.values(tiers).flat())];
  throw err(400, `「${model}」的画幅只支持 ${all.join(' / ')}（收到 ${ratio}）`);
}

export function resolutionFor(model: string, value: unknown): string | undefined {
  const v = normRes(value);
  if (!v) return undefined;
  let allow = ['480p', '720p', '1080p'];
  if (/^wan2\.7/.test(model)) allow = ['720p', '1080p'];
  else if (/^wan2\.6-i2v/.test(model)) allow = ['720p', '1080p'];
  else if (/^wan2\.2-i2v-flash/.test(model)) allow = ['480p', '720p', '1080p'];
  else if (/^wan2\.2-i2v-plus/.test(model)) allow = ['480p', '1080p'];
  else if (/^wanx?2\.1-i2v-turbo/.test(model)) allow = ['480p', '720p'];
  else if (/^wanx?2\.1-i2v-plus/.test(model)) allow = ['720p'];
  const targetRank = RANK[v] ?? 1;
  const hit = allow.includes(v)
    ? v
    : allow.reduce(
        (a, b) =>
          Math.abs((RANK[b] ?? 0) - targetRank) < Math.abs((RANK[a] ?? 0) - targetRank) ? b : a,
        allow[0],
      );
  return hit.toUpperCase();
}

function clampInt(v: number, lo: number, hi: number) {
  return Math.min(hi, Math.max(lo, Math.round(v)));
}

export function durationFor(
  model: string,
  seconds: unknown,
  hasRefVideo = false,
): number | undefined {
  const n = Number(seconds);
  if (!Number.isFinite(n)) return undefined;
  if (/^wan2\.7-r2v/.test(model)) return clampInt(n, 2, hasRefVideo ? 10 : 15);
  if (/^wan2\.7/.test(model) || /^wan2\.6-t2v/.test(model) || /^wan2\.6-i2v/.test(model))
    return clampInt(n, 2, 15);
  if (/^wan2\.6-r2v/.test(model)) return clampInt(n, 2, 10);
  if (/^wan2\.5/.test(model)) return n <= 7 ? 5 : 10;
  if (/^wanx?2\.1-i2v-turbo/.test(model))
    return [3, 4, 5].reduce((a, b) => (Math.abs(b - n) < Math.abs(a - n) ? b : a), 3);
  if (/^wan2\.2|^wanx?2\.1|-kf2v/.test(model)) return 5;
  return clampInt(n, 2, 15); // clean generic fallback for unknown API-discovered models
}

export const syncImage = (m: string) => /^(qwen-image-2\.0|wan2\.7-image|wan2\.6-t2i)/.test(m);

export function taskState(s: unknown): ProviderState {
  switch (String(s || '').toUpperCase()) {
    case 'PENDING':
      return 'queued';
    case 'RUNNING':
      return 'running';
    case 'SUCCEEDED':
      return 'succeeded';
    case 'FAILED':
      return 'failed';
    case 'CANCELED':
    case 'CANCELLED':
      return 'canceled';
    default:
      return 'unknown';
  }
}

export type VideoFamily =
  | 'wan27-i2v'
  | 'wan27-r2v'
  | 'wan27-t2v'
  | 'wan26-r2v'
  | 'kf2v'
  | 'i2v'
  | 't2v'
  | 'fallback';

export function resolveVideoFamily(model: string): VideoFamily {
  if (/^wan2\.7-i2v/.test(model)) return 'wan27-i2v';
  if (/^wan2\.7-r2v/.test(model)) return 'wan27-r2v';
  if (/^wan2\.7-t2v/.test(model)) return 'wan27-t2v';
  if (/^wan2\.6-r2v/.test(model)) return 'wan26-r2v';
  if (/-kf2v/.test(model)) return 'kf2v';
  if (/-i2v/.test(model)) return 'i2v';
  if (/-t2v/.test(model)) return 't2v';
  return 'fallback';
}

export function resolveDashscopeSchema(
  operation: string,
  model?: string,
  mode?: string,
): ResolvedOperationSchema {
  const mdl =
    model ||
    (operation === 'generate_video'
      ? 'wan2.6-t2v'
      : operation === 'generate_speech'
        ? 'cosyvoice-v2'
        : 'wan2.7-image');
  const rules: ParameterRule[] = [];
  let category: ProviderCategory = 'image';

  if (operation === 'generate_image') {
    category = 'image';
    const isSync = syncImage(mdl);
    const is27 = /^wan2\.7-image/.test(mdl);
    const isQwen = /^qwen-image/.test(mdl);
    rules.push(
      {
        key: 'aspect_ratio',
        type: 'string',
        enum: Object.keys(/^wan2\.(5|6)-t2i/.test(mdl) ? IMAGE_RATIO_BIG : IMAGE_RATIO),
        order: 1,
      },
      { key: 'size', type: 'string', order: 2 },
      { key: 'n', type: 'integer', min: 1, max: isQwen ? 6 : 4, order: 3 },
      { key: 'seed', type: 'integer', order: 4 },
      { key: 'negative_prompt', type: 'string', order: 5 },
    );
    if (isSync && (is27 || isQwen)) {
      rules.push({ key: 'reference_asset_ids', type: 'array', maxItems: is27 ? 9 : 3, order: 6 });
    }
  } else if (operation === 'generate_video') {
    category = 'video';
    const fam = resolveVideoFamily(mdl);
    rules.push(
      { key: 'duration_seconds', type: 'number', min: 2, max: 15, order: 1 },
      { key: 'resolution', type: 'string', enum: ['480p', '720p', '1080p'], order: 2 },
      { key: 'seed', type: 'integer', order: 3 },
    );
    if (
      fam === 'wan27-t2v' ||
      fam === 'wan27-r2v' ||
      fam === 't2v' ||
      fam === 'wan26-r2v' ||
      fam === 'fallback'
    ) {
      rules.push({ key: 'aspect_ratio', type: 'string', enum: ALL5, order: 4 });
    }
    if (
      fam === 'wan27-i2v' ||
      fam === 'i2v' ||
      fam === 'kf2v' ||
      fam === 'wan27-r2v' ||
      fam === 'fallback'
    ) {
      rules.push({ key: 'first_frame_asset_id', type: 'string', order: 5 });
    }
    if (fam === 'wan27-i2v' || fam === 'kf2v' || fam === 'fallback') {
      rules.push({ key: 'last_frame_asset_id', type: 'string', order: 6 });
    }
    if (fam === 'wan27-r2v' || fam === 'wan26-r2v' || fam === 'fallback') {
      rules.push({ key: 'reference_asset_ids', type: 'array', maxItems: 5, order: 7 });
    }
  } else if (operation === 'generate_speech') {
    category = 'speech';
    const qwen = /^qwen3?-tts/.test(mdl);
    if (!qwen) {
      rules.push(
        { key: 'speed', type: 'number', min: 0.5, max: 2, order: 1 },
        { key: 'format', type: 'string', enum: ['mp3', 'wav', 'pcm', 'opus'], order: 2 },
        { key: 'seed', type: 'integer', min: 0, max: 65535, order: 3 },
      );
    }
  }

  return {
    operation,
    category,
    model: mdl,
    mode: mode || 'default',
    coreFields: rules.map((r) => r.key),
    parametersSchema: rulesToJsonSchema(rules),
    rules,
    supportsManagedVoice: operation === 'generate_speech',
  };
}
