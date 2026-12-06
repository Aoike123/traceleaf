import { clamp, err } from '../shared/http.ts';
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
    id: 'image-01',
    label: 'Image 01',
    note: '文生图 / 图生图（人像参考 1 张）；aspect_ratio、width/height（512–2048，8 的倍数）、n 1–9、seed',
  },
  {
    id: 'image-01-live',
    label: 'Image 01 Live',
    note: '风格化出图；options.style.style_type 必填（漫画 / 元气 / 中世纪 / 水彩），不收 width/height',
  },
];

export const VIDEO_MODELS = [
  {
    id: 'MiniMax-Hailuo-2.3',
    label: 'Hailuo 2.3',
    note: 'v1；文生 / 首帧；768P 6|10 秒、1080P 只能 6 秒；支持运镜标签',
  },
  {
    id: 'MiniMax-Hailuo-2.3-Fast',
    label: 'Hailuo 2.3 Fast',
    note: 'v1；只能图生视频（first_frame_asset_id）；1080P 只能 6 秒',
  },
  {
    id: 'MiniMax-Hailuo-02',
    label: 'Hailuo 02',
    note: 'v1；文生 / 首帧 / 首尾帧（尾帧只有这个模型）；i2v 另有 512P',
  },
  {
    id: 'T2V-01-Director',
    label: 'T2V-01 Director',
    note: 'v1 文生视频；720P、固定 6 秒；支持运镜标签',
  },
  { id: 'T2V-01', label: 'T2V-01', note: 'v1 文生视频；720P、固定 6 秒；不支持运镜标签' },
  { id: 'I2V-01-Director', label: 'I2V-01 Director', note: 'v1 图生视频；720P、固定 6 秒' },
  { id: 'I2V-01-live', label: 'I2V-01 Live', note: 'v1 图生视频；720P、固定 6 秒' },
  { id: 'I2V-01', label: 'I2V-01', note: 'v1 图生视频；720P、固定 6 秒' },
  {
    id: 'S2V-01',
    label: 'S2V-01',
    note: 'v1 主体参考；只收 1 张人像，固定 720P / 6 秒。',
  },
  { id: 'MiniMax-H3', label: 'H3', note: 'v2；768P / 2K；4–15 秒；参考图 ≤9；文生视频 ratio 必填' },
  { id: 'MiniMax-H3-Highspeed', label: 'H3 Highspeed', note: 'v2；480P / 768P；4–15 秒' },
  {
    id: 'MiniMax-H3-Lite',
    label: 'H3 Lite',
    note: 'v2；480P / 768P；参考生视频的 ratio 必须显式（不支持 adaptive）',
  },
  {
    id: 'MiniMax-H3-Max',
    label: 'H3 Max',
    note: 'v2；480P / 768P；5–15 秒；支持 extra.prompt_expansion_mode',
  },
];

export const SPEECH_MODELS = [
  { id: 'speech-2.8-hd', label: 'Speech 2.8 HD', note: '同步；音质优先；2.8 不支持 whisper 情感' },
  {
    id: 'speech-2.8-turbo',
    label: 'Speech 2.8 Turbo',
    note: '同步；速度优先；2.8 不支持 whisper 情感',
  },
  { id: 'speech-2.6-hd', label: 'Speech 2.6 HD', note: '同步；支持 fluent / whisper 情感' },
  { id: 'speech-2.6-turbo', label: 'Speech 2.6 Turbo', note: '同步；支持 fluent / whisper 情感' },
  { id: 'speech-02-hd', label: 'Speech 02 HD', note: '同步' },
  { id: 'speech-02-turbo', label: 'Speech 02 Turbo', note: '同步' },
  { id: 'speech-01-hd', label: 'Speech 01 HD', note: '同步' },
  { id: 'speech-01-turbo', label: 'Speech 01 Turbo', note: '同步' },
];

export const BUILTIN_MODELS: ProviderModels = {
  image: IMAGE_MODELS,
  video: VIDEO_MODELS,
  speech: SPEECH_MODELS,
};

export const V1_STATUS: Record<number, number> = {
  1002: 429,
  1004: 401,
  1008: 402,
  1026: 400,
  1027: 400,
  1039: 429,
  1042: 400,
  1045: 429,
  2013: 400,
  2049: 401,
  2062: 429,
  2064: 503,
  2066: 503,
};

export const V1_VIDEO_STATES: Record<string, ProviderState> = {
  preparing: 'queued',
  queueing: 'queued',
  processing: 'running',
  success: 'succeeded',
  fail: 'failed',
  failed: 'failed',
  cancelled: 'canceled',
  canceled: 'canceled',
};

export const V2_VIDEO_STATES: Record<string, ProviderState> = {
  queued: 'queued',
  running: 'running',
  succeeded: 'succeeded',
  failed: 'failed',
  cancelled: 'canceled',
  canceled: 'canceled',
};

export const IMAGE_RATIOS = new Set(['1:1', '16:9', '4:3', '3:2', '2:3', '3:4', '9:16', '21:9']);
export const V2_RATIOS = new Set(['adaptive', '21:9', '16:9', '4:3', '1:1', '3:4', '9:16']);

export const AUDIO_FORMATS: Record<string, { mime: string; ext: string }> = {
  mp3: { mime: 'audio/mpeg', ext: '.mp3' },
  wav: { mime: 'audio/wav', ext: '.wav' },
  flac: { mime: 'audio/flac', ext: '.flac' },
  pcm: { mime: 'audio/pcm', ext: '.pcm' },
  pcmu_raw: { mime: 'audio/basic', ext: '.pcm' },
  pcmu_wav: { mime: 'audio/wav', ext: '.wav' },
  opus: { mime: 'audio/opus', ext: '.opus' },
};

const RES_RANK: Record<string, number> = {
  '480p': 480,
  '512p': 512,
  '720p': 720,
  '768p': 768,
  '1080p': 1080,
};

export function v1AllowedResolutions(
  mdl: string,
  { hasFirst, hasLast }: { hasFirst: boolean; hasLast: boolean },
): string[] {
  if (/^MiniMax-Hailuo-02$/i.test(mdl)) {
    return hasFirst && !hasLast ? ['512P', '768P', '1080P'] : ['768P', '1080P'];
  }
  if (/^MiniMax-Hailuo-2\.3(-Fast)?$/i.test(mdl)) return ['768P', '1080P'];
  if (/^T2V-01(-Director)?$/i.test(mdl)) return ['720P'];
  if (/^I2V-01(-Director|-live)?$/i.test(mdl)) return ['720P'];
  if (/^S2V-01$/i.test(mdl)) return ['720P'];
  return ['720P', '768P', '1080P'];
}

export function nearestResolution(value: unknown, allowed: string[]): string | undefined {
  const target = RES_RANK[String(value || '').toLowerCase()];
  if (!target) return undefined;
  return allowed.reduce(
    (a, b) =>
      Math.abs((RES_RANK[b.toLowerCase()] ?? 0) - target) <
      Math.abs((RES_RANK[a.toLowerCase()] ?? 0) - target)
        ? b
        : a,
    allowed[0],
  );
}

export function nearestDuration(
  seconds: unknown,
  resolution: string | undefined,
  mdl: string,
  isT2V: boolean,
  isI2V: boolean,
): number | undefined {
  const n = Number(seconds);
  if (!Number.isFinite(n)) return undefined;
  const d = Math.round(n);
  let allowed: number[];
  if (isT2V || isI2V || /^S2V-01$/i.test(mdl)) allowed = [6];
  else if (/^MiniMax-Hailuo-(2\.3|02)/i.test(mdl)) allowed = resolution === '1080P' ? [6] : [6, 10];
  else allowed = [6, 10];
  return allowed.reduce((a, b) => (Math.abs(b - d) < Math.abs(a - d) ? b : a), allowed[0]);
}

export function v2Resolution(mdl: string, value: unknown): { resolved: string; mapped: boolean } {
  const isBase = /^MiniMax-H3$/i.test(mdl);
  const v = String(value || '').toLowerCase();
  if (isBase) {
    if (v === '480p') return { resolved: '768P', mapped: true };
    if (v === '1080p') return { resolved: '2K', mapped: true };
    if (v === '2k') return { resolved: '2K', mapped: false };
    return { resolved: '768P', mapped: Boolean(v && v !== '768p') };
  }
  if (v === '480p') return { resolved: '480P', mapped: false };
  return { resolved: '768P', mapped: Boolean(v && v !== '768p') };
}

export function v2Duration(seconds: unknown, isMax: boolean): number {
  const n = Number(seconds);
  const d = Number.isFinite(n) ? Math.round(n) : 6;
  return clamp(d, isMax ? 5 : 4, 15);
}

export function v2Ratio(
  mdl: string,
  aspect: unknown,
  mode: string,
  isLite: boolean,
): string | undefined {
  const want = aspect === undefined || aspect === null ? '' : String(aspect).trim();
  if (want && !V2_RATIOS.has(want))
    throw err(400, `v2 的画幅只能是 ${[...V2_RATIOS].join(' / ')}：${aspect}`);
  if (mode === 'frames') return 'adaptive';
  if (mode === 'text') {
    if (!want) return '16:9';
    if (want === 'adaptive') throw err(400, '文生视频的 ratio 不能是 adaptive，要给具体画幅');
    return want;
  }
  if (want === 'adaptive') {
    if (isLite)
      throw err(400, 'MiniMax-H3-Lite 的参考生视频不支持 adaptive，要给具体画幅（如 16:9）');
    return 'adaptive';
  }
  if (want) return want;
  return isLite ? '16:9' : undefined;
}

export function resolveMinimaxSchema(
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
    const live = /^image-01-live$/i.test(mdl);
    rules.push(
      {
        key: 'aspect_ratio',
        type: 'string',
        enum: live ? [...IMAGE_RATIOS].filter((r) => r !== '21:9') : [...IMAGE_RATIOS],
        order: 1,
      },
      { key: 'n', type: 'integer', min: 1, max: 9, order: 2 },
      { key: 'seed', type: 'integer', order: 3 },
      { key: 'reference_asset_ids', type: 'array', maxItems: 1, order: 4 },
    );
    if (!live) rules.push({ key: 'size', type: 'string', order: 5 });
  } else if (operation === 'generate_video') {
    category = 'video';
    const isV2 = /^minimax-h3/i.test(mdl);
    if (isV2) {
      const isBase = /^MiniMax-H3$/i.test(mdl);
      rules.push(
        { key: 'first_frame_asset_id', type: 'string', order: 1 },
        { key: 'last_frame_asset_id', type: 'string', order: 2 },
        { key: 'reference_asset_ids', type: 'array', maxItems: 9, order: 3 },
        {
          key: 'duration_seconds',
          type: 'number',
          min: /^MiniMax-H3-Max$/i.test(mdl) ? 5 : 4,
          max: 15,
          order: 4,
        },
        { key: 'aspect_ratio', type: 'string', enum: [...V2_RATIOS], order: 5 },
        {
          key: 'resolution',
          type: 'string',
          enum: isBase ? ['768P', '2K'] : ['480P', '768P'],
          order: 6,
        },
      );
    } else {
      rules.push(
        { key: 'first_frame_asset_id', type: 'string', order: 1 },
        ...(/^MiniMax-Hailuo-02$/i.test(mdl)
          ? [{ key: 'last_frame_asset_id', type: 'string' as const, order: 2 }]
          : []),
        ...(/^S2V-01$/i.test(mdl)
          ? [{ key: 'reference_asset_ids', type: 'array' as const, maxItems: 1, order: 3 }]
          : []),
        { key: 'duration_seconds', type: 'number', enum: [6, 10], order: 4 },
        {
          key: 'resolution',
          type: 'string',
          enum: v1AllowedResolutions(mdl, { hasFirst: true, hasLast: false }),
          order: 5,
        },
      );
    }
  } else if (operation === 'generate_speech') {
    category = 'speech';
    rules.push(
      { key: 'speed', type: 'number', min: 0.5, max: 2, order: 1 },
      { key: 'format', type: 'string', enum: Object.keys(AUDIO_FORMATS), order: 2 },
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
    supportsManagedVoice: operation === 'generate_speech',
  };
}
