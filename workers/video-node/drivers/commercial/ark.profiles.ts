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
    id: 'doubao-seedream-5-0-pro-260628',
    label: 'Seedream 5.0 Pro',
    note: '1K / 1.5K / 2K；可用 png；最多 10 张参考图；不支持组图、流式、联网搜索',
  },
  {
    id: 'doubao-seedream-5-0-flash-260915',
    label: 'Seedream 5.0 Flash',
    note: '1K / 1.5K / 2K；可用 png；最多 10 张参考图；不支持组图、流式、联网搜索',
  },
  {
    id: 'doubao-seedream-5-0-260128',
    label: 'Seedream 5.0 Lite',
    note: '5.0 Lite 的正式 id（-lite-260128 是别名）；2K / 3K / 4K',
  },
  {
    id: 'doubao-seedream-5-0-lite-260128',
    label: 'Seedream 5.0 Lite',
    note: '2K / 3K / 4K；可用 png；最多 14 张参考图；支持组图、流式、联网搜索',
  },
  {
    id: 'doubao-seedream-4-5-251128',
    label: 'Seedream 4.5',
    note: '2K / 4K；仅 jpeg；最多 14 张参考图；支持组图、流式',
  },
  {
    id: 'doubao-seedream-4-0-250828',
    label: 'Seedream 4.0',
    note: '1K / 2K / 4K；仅 jpeg；最多 14 张参考图；支持组图、流式；控制台标为即将下线',
  },
];

export const VIDEO_MODELS = [
  {
    id: 'doubao-seedance-2-5-260628',
    label: 'Seedance 2.5',
    note: '4–30 秒；参考图 1–30 张；可出 mov；联网搜索；draft；首帧 / 首尾帧的 ratio 必须 adaptive',
  },
  {
    id: 'doubao-seedance-2-0-260128',
    label: 'Seedance 2.0',
    note: '4–15 秒；参考图 1–9 张；最高 4k；首帧 / 首尾帧可给画幅（居中裁切），不给按 adaptive',
  },
  {
    id: 'doubao-seedance-2-0-fast-260128',
    label: 'Seedance 2.0 Fast',
    note: '4–15 秒；只支持 480p / 720p',
  },
  {
    id: 'doubao-seedance-2-0-mini-260615',
    label: 'Seedance 2.0 Mini',
    note: '4–15 秒；只支持 480p / 720p',
  },
];

export const SPEECH_MODELS = [
  { id: 'seed-tts-2.0', label: 'Seed TTS 2.0', note: '配 2.0 音色（*_uranus_bigtts）' },
  { id: 'seed-tts-1.0', label: 'Seed TTS 1.0', note: '配 1.0 音色（*_mars / *_moon_bigtts）' },
  { id: 'seed-tts-1.0-concurr', label: 'Seed TTS 1.0 并发版', note: '配 1.0 音色' },
  { id: 'seed-icl-2.0', label: 'Seed ICL 2.0', note: '配复刻音色（S_ 前缀）' },
  { id: 'seed-icl-1.0', label: 'Seed ICL 1.0', note: '配复刻音色（S_ 前缀）' },
  { id: 'seed-icl-1.0-concurr', label: 'Seed ICL 1.0 并发版', note: '配复刻音色（S_ 前缀）' },
];

export const BUILTIN_MODELS: ProviderModels = {
  image: IMAGE_MODELS,
  video: VIDEO_MODELS,
  speech: SPEECH_MODELS,
};

export const IMAGE_PRESETS: Record<string, string[]> = {
  '5hf': ['1K', '1.5K', '2K'],
  '5lite': ['2K', '3K', '4K'],
  '45': ['2K', '4K'],
  '40': ['1K', '2K', '4K'],
};

export const IMAGE_PIXELS: Record<string, [number, number]> = {
  '5hf': [921600, 4624220],
  '5lite': [3686400, 16777216],
  '45': [3686400, 16777216],
  '40': [921600, 16777216],
};

export const VIDEO_RATIOS = new Set(['16:9', '4:3', '1:1', '3:4', '9:16', '21:9', 'adaptive']);
export const SPEECH_AUDIO_KEYS = [
  'sample_rate',
  'bit_rate',
  'emotion',
  'emotion_scale',
  'loudness_rate',
  'enable_timestamp',
  'enable_subtitle',
];
export const SPEECH_FORMATS: Record<string, { mime: string; ext: string }> = {
  mp3: { mime: 'audio/mpeg', ext: '.mp3' },
  ogg_opus: { mime: 'audio/ogg', ext: '.ogg' },
  pcm: { mime: 'audio/pcm', ext: '.pcm' },
};
export const TASK_STATES: Record<string, ProviderState> = {
  queued: 'queued',
  running: 'running',
  succeeded: 'succeeded',
  failed: 'failed',
  canceled: 'canceled',
  cancelled: 'canceled',
  canceling: 'canceling',
  cancelling: 'canceling',
  expired: 'failed',
};

export function seedreamFamily(model: string): string {
  const m = String(model || '');
  if (m.includes('seedream-5-0-pro') || m.includes('seedream-5-0-flash')) return '5hf';
  if (m.includes('seedream-5-0-lite') || m.includes('seedream-5-0')) return '5lite';
  if (m.includes('seedream-4-5')) return '45';
  if (m.includes('seedream-4-0')) return '40';
  return '';
}

export function seedanceFamily(model: string): string {
  const m = String(model || '');
  if (m.includes('seedance-2-5')) return '25';
  if (m.includes('seedance-2-0')) return '20';
  if (m.includes('seedance-1-5')) return '15';
  if (m.includes('seedance-1-0')) return '10';
  return '';
}

export function normalizeImageSize(model: string, rawSize: unknown): string | undefined {
  let s = String(rawSize == null ? '' : rawSize).trim();
  s = s.split(' ').join('').split('×').join('x').split('*').join('x');
  if (!s) return undefined;
  const fam = seedreamFamily(model);
  if (s.length >= 2 && (s[s.length - 1] === 'k' || s[s.length - 1] === 'K')) {
    const num = s.slice(0, -1);
    if (/^[0-9]+([.][0-9]+)?$/.test(num)) {
      const canon = `${num}K`;
      if (!['1K', '1.5K', '2K', '3K', '4K'].includes(canon))
        throw err(400, `图片尺寸档位只有 1K / 1.5K / 2K / 3K / 4K（收到 ${rawSize}）`);
      const allowed = IMAGE_PRESETS[fam];
      if (allowed && !allowed.includes(canon))
        throw err(400, `模型 ${model} 的尺寸档位只支持 ${allowed.join(' / ')}（收到 ${rawSize}）`);
      return canon;
    }
  }
  const parts = s.toLowerCase().split('x');
  if (parts.length === 2 && /^[0-9]+$/.test(parts[0]) && /^[0-9]+$/.test(parts[1])) {
    const w = Number(parts[0]);
    const h = Number(parts[1]);
    if (w > 0 && h > 0) {
      if (w / h < 1 / 16 || w / h > 16)
        throw err(400, `图片宽高比要在 1:16 到 16:1 之间：${rawSize}`);
      const range = IMAGE_PIXELS[fam];
      const total = w * h;
      if (range && (total < range[0] || total > range[1]))
        throw err(
          400,
          `模型 ${model} 的总像素要在 ${range[0]} 到 ${range[1]} 之间（${rawSize} = ${total}）`,
        );
      return `${w}x${h}`;
    }
  }
  throw err(400, `图片尺寸要写成 '2K' 或 '2048x2048'（两种写法不能混）：${rawSize}`);
}

export function resolveArkSchema(
  operation: string,
  model?: string,
  mode?: string,
): ResolvedOperationSchema {
  const mdl =
    model ||
    (operation === 'generate_video'
      ? VIDEO_MODELS[0].id
      : operation === 'generate_speech'
        ? SPEECH_MODELS[0].id
        : IMAGE_MODELS[0].id);
  const rules: ParameterRule[] = [];
  let category: ProviderCategory = 'image';

  if (operation === 'generate_image') {
    category = 'image';
    const fam = seedreamFamily(mdl);
    const maxRefs = fam === '5hf' ? 10 : 14;
    rules.push(
      { key: 'size', type: 'string', description: '档位如 2K 或像素 2048x2048', order: 1 },
      { key: 'reference_asset_ids', type: 'array', maxItems: maxRefs, order: 2 },
      { key: 'negative_prompt', type: 'string', order: 3 },
    );
  } else if (operation === 'generate_video') {
    category = 'video';
    const fam = seedanceFamily(mdl);
    const maxRefs = fam === '25' ? 30 : 9;
    const isFast = mdl.includes('seedance-2-0-fast') || mdl.includes('seedance-2-0-mini');
    const resEnum = isFast
      ? ['480p', '720p']
      : fam === '20'
        ? ['480p', '720p', '1080p', '4k']
        : ['480p', '720p', '1080p'];
    rules.push(
      { key: 'first_frame_asset_id', type: 'string', order: 1 },
      { key: 'last_frame_asset_id', type: 'string', order: 2 },
      { key: 'reference_asset_ids', type: 'array', maxItems: maxRefs, order: 3 },
      {
        key: 'duration_seconds',
        type: 'number',
        min: fam === '10' ? 2 : 4,
        max: fam === '25' ? 30 : 15,
        order: 4,
      },
      { key: 'aspect_ratio', type: 'string', enum: [...VIDEO_RATIOS], order: 5 },
      { key: 'resolution', type: 'string', enum: resEnum, order: 6 },
      { key: 'generate_audio', type: 'boolean', order: 7 },
    );
    if (fam === '10') rules.push({ key: 'seed', type: 'integer', order: 8 });
  } else if (operation === 'generate_speech') {
    category = 'speech';
    rules.push(
      { key: 'speed', type: 'number', min: 0.5, max: 2, order: 1 },
      { key: 'format', type: 'string', enum: Object.keys(SPEECH_FORMATS), order: 2 },
    );
  }

  return {
    operation,
    category,
    model: mdl,
    mode: mode || 'default',
    coreFields: rules.map((r) => r.key),
    parametersSchema: rulesToJsonSchema(rules),
    rules,
    supportsManagedVoice: false,
  };
}
