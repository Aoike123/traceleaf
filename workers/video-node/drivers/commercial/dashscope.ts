import {
  EXT_MIME,
  assetKind,
  assetUrl,
  bearerAuth,
  checkHttpBase,
  err,
  errorMessage,
  errorRecord,
  errorStatus,
  extOfUrl,
  sleep,
  stripTrailingSlash,
} from '../shared/http.ts';
import { applyParameterPolicy, resolveProviderOptions } from '../shared/parameters.ts';
import { resolveVoiceWithStrategy } from '../shared/voice.ts';
import type {
  ProtocolDriver,
  ProviderArtifact,
  ProviderCategory,
  ProviderIO,
  ProviderModels,
  ProviderPollResult,
  ProviderSubmitResult,
  ProviderToolArgs,
  ProviderWarning,
} from '../shared/types.ts';
import {
  BUILTIN_MODELS,
  durationFor,
  imageSize,
  normRes,
  resolutionFor,
  resolveDashscopeSchema,
  resolveVideoFamily,
  sizeFromRatio,
  syncImage,
  taskState,
} from './dashscope.profiles.ts';

const DEFAULT_BASE = 'https://dashscope.aliyuncs.com';
const auth = (io: ProviderIO) => bearerAuth(io.key);
const asyncHeaders = (io: ProviderIO) => ({ ...auth(io), 'X-DashScope-Async': 'enable' });
const baseOf = (io: ProviderIO) => stripTrailingSlash(io.p?.base || DEFAULT_BASE);
const enc = encodeURIComponent;

interface DashscopeImageOutput {
  choices?: Array<{ message?: { content?: Array<{ image?: string }> } }>;
  results?: Array<{ url?: string }>;
}

interface DashscopeTaskResponse {
  output?: DashscopeImageOutput & {
    task_id?: string;
    task_status?: string;
    message?: string;
    code?: string;
  };
  message?: string;
  code?: string;
  request_id?: string;
}

const imageUrls = (out: DashscopeImageOutput | undefined) => {
  const urls: string[] = [];
  for (const ch of out?.choices || [])
    for (const it of ch?.message?.content || []) if (it?.image) urls.push(it.image);
  for (const r of out?.results || []) if (r?.url) urls.push(r.url);
  return urls;
};

const imageArtifacts = (urls: string[]): ProviderArtifact[] =>
  urls.map((url) => ({ kind: 'image', mime: 'image/png', ext: '.png', url }));

function strictCheck(strict: boolean, warnings: ProviderWarning[]) {
  if (strict && warnings.length) {
    throw err(
      400,
      `严格参数校验未通过：${warnings.map((w) => w.detail || `${w.field} (${w.code})`).join('；')}`,
      { code: 'UNSUPPORTED_PARAMETERS', warnings, retryableOnFallback: true },
    );
  }
}

function taskSubmitted(
  j: DashscopeTaskResponse,
  model: string,
  tool: string,
  warnings: ProviderWarning[],
  notes: string[] = [],
): ProviderSubmitResult {
  const out = j?.output;
  const id = out?.task_id;
  if (!id)
    throw err(
      502,
      `「百炼」没有返回 task_id：${out?.message || j?.message || j?.code || '空响应'}`,
      { ambiguous: true, phase: 'response' },
    );
  const failed = taskState(out?.task_status) === 'failed';
  return {
    id,
    handle: id,
    state: failed ? 'failed' : 'queued',
    error: failed ? out?.message || out?.code || '创建任务失败' : undefined,
    ...(warnings.length ? { warnings } : {}),
    info: {
      task_id: id,
      task_status: out?.task_status,
      model,
      tool,
      ...(notes.length ? { note: notes.join('；') } : {}),
    },
  };
}

async function submitImage(
  io: ProviderIO,
  args: ProviderToolArgs,
  model?: string,
): Promise<ProviderSubmitResult> {
  const m = String(model || 'wan2.7-image');
  const prompt = args.prompt;
  if (!prompt) throw err(400, '缺少 prompt');
  const opts = resolveProviderOptions('dashscope', args);
  const strict = Boolean(args.strictParameters);
  const schema = resolveDashscopeSchema('generate_image', m);
  const policy = applyParameterPolicy({
    rules: schema.rules,
    coreArgs: args as Record<string, unknown>,
    strictParameters: false,
  });
  const warnings: ProviderWarning[] = [...policy.warnings];
  strictCheck(strict, warnings);

  const refs = Array.isArray(policy.applied.reference_asset_ids)
    ? policy.applied.reference_asset_ids
    : [];
  let size: string | undefined;
  try {
    size = imageSize(m, policy.applied.size, policy.applied.aspect_ratio);
  } catch (e) {
    if (strict) {
      throw err(400, errorMessage(e), {
        code: 'UNSUPPORTED_PARAMETERS',
        warnings: [
          ...warnings,
          {
            code: 'unsupported',
            field: 'aspect_ratio',
            requested: policy.applied.aspect_ratio,
            detail: errorMessage(e),
          },
        ],
        retryableOnFallback: true,
      });
    }
    throw e;
  }

  if (syncImage(m)) {
    const is27 = /^wan2\.7-image/.test(m);
    const isQwen = /^qwen-image/.test(m);
    if (refs.length && !is27 && !isQwen)
      throw err(400, `「${m}」不支持参考图；参考 / 编辑请用 wan2.7-image 或 qwen-image-2.0 系列`);
    if (is27 && refs.length > 9) throw err(400, `「${m}」最多 9 张参考图`);
    if (isQwen && refs.length > 3) throw err(400, `「${m}」编辑最多 3 张参考图`);
    const content: Array<{ text?: unknown; image?: string }> = [{ text: prompt }];
    for (const a of refs) content.push({ image: assetUrl(a) });
    const parameters: Record<string, unknown> = {};
    if (size) parameters.size = size;
    parameters.n = typeof policy.applied.n === 'number' ? policy.applied.n : 1;
    if (policy.applied.seed !== undefined) parameters.seed = policy.applied.seed;
    if (policy.applied.negative_prompt) parameters.negative_prompt = policy.applied.negative_prompt;
    Object.assign(parameters, opts);
    const j = await io.http<DashscopeTaskResponse>(
      `${baseOf(io)}/api/v1/services/aigc/multimodal-generation/generation`,
      {
        method: 'POST',
        headers: auth(io),
        timeout: 120000,
        json: { model: m, input: { messages: [{ role: 'user', content }] }, parameters },
      },
    );
    const urls = imageUrls(j?.output);
    if (!urls.length)
      throw err(502, `「百炼」同步出图没有返回图片地址：${j?.message || j?.code || '空响应'}`, {
        ambiguous: true,
        phase: 'response',
      });
    return {
      state: 'succeeded',
      artifacts: imageArtifacts(urls),
      ...(warnings.length ? { warnings } : {}),
      info: { model: m, request_id: j.request_id, count: urls.length },
    };
  }

  if (refs.length)
    throw err(400, `「${m}」不支持参考图；参考 / 编辑请用 wan2.7-image 或 qwen-image-2.0 系列`);
  const input: Record<string, unknown> = { prompt };
  if (policy.applied.negative_prompt) input.negative_prompt = policy.applied.negative_prompt;
  const parameters: Record<string, unknown> = {
    n: typeof policy.applied.n === 'number' ? policy.applied.n : 1,
  };
  if (size) parameters.size = size;
  if (policy.applied.seed !== undefined) parameters.seed = policy.applied.seed;
  Object.assign(parameters, opts);
  const j = await io.http<DashscopeTaskResponse>(
    `${baseOf(io)}/api/v1/services/aigc/text2image/image-synthesis`,
    {
      method: 'POST',
      headers: asyncHeaders(io),
      timeout: 120000,
      json: { model: m, input, parameters },
    },
  );
  return taskSubmitted(j, m, 'image', warnings);
}

async function submitVideo(
  io: ProviderIO,
  args: ProviderToolArgs,
  model?: string,
): Promise<ProviderSubmitResult> {
  const m = String(model || 'wan2.6-t2v');
  const prompt = args.prompt;
  if (!prompt) throw err(400, '缺少 prompt');
  const opts = resolveProviderOptions('dashscope', args);
  const strict = Boolean(args.strictParameters);
  const schema = resolveDashscopeSchema('generate_video', m);
  const policy = applyParameterPolicy({
    rules: schema.rules,
    coreArgs: args as Record<string, unknown>,
    strictParameters: false,
  });
  const notes: string[] = [];
  const warnings: ProviderWarning[] = [...policy.warnings];

  const first = args.first_frame_asset_id || null;
  const last = args.last_frame_asset_id || null;
  const rawRefs = Array.isArray(args.reference_asset_ids) ? args.reference_asset_ids : [];
  const refs = Array.isArray(policy.applied.reference_asset_ids)
    ? policy.applied.reference_asset_ids
    : [];
  const ratioGiven =
    policy.applied.aspect_ratio !== undefined && policy.applied.aspect_ratio !== '';
  const setWarning = (next: ProviderWarning) => {
    const idx = warnings.findIndex((w) => w.field === next.field && w.code === next.code);
    if (idx >= 0) warnings[idx] = next;
    else warnings.push(next);
  };

  const fam = resolveVideoFamily(m);
  const input: Record<string, unknown> = {};
  const media: Array<{ type: string; url: string }> = [];

  if (fam === 'wan27-i2v') {
    if (!strict) {
      if (!first) throw err(400, `「${m}」需要首帧图（first_frame_asset_id）`);
      if (rawRefs.length)
        throw err(400, `「${m}」不支持 reference_asset_ids；参考生视频请用 wan2.7-r2v`);
    }
    if (args.aspect_ratio !== undefined && args.aspect_ratio !== '') {
      const msg = 'wan2.7-i2v 没有 ratio，画幅跟随输入图，aspect_ratio 已忽略';
      notes.push(msg);
      setWarning({
        code: 'unsupported',
        field: 'aspect_ratio',
        requested: args.aspect_ratio,
        detail: msg,
      });
    }
    if (first) media.push({ type: 'first_frame', url: assetUrl(first) });
    if (last) media.push({ type: 'last_frame', url: assetUrl(last) });
  } else if (fam === 'wan27-r2v') {
    if (!strict && last) throw err(400, `「${m}」不支持尾帧（last_frame_asset_id）`);
    if (ratioGiven && first) {
      const msg = '带首帧时 wan2.7-r2v 的 ratio 会被厂商忽略，已不发 aspect_ratio';
      notes.push(msg);
      setWarning({
        code: 'unsupported',
        field: 'aspect_ratio',
        requested: policy.applied.aspect_ratio,
        detail: msg,
      });
    }
    if (first) media.push({ type: 'first_frame', url: assetUrl(first) });
    for (const a of refs)
      media.push({
        type: assetKind(a) === 'video' ? 'reference_video' : 'reference_image',
        url: assetUrl(a),
      });
    if (media.filter((x) => x.type.startsWith('reference_')).length > 5)
      throw err(400, `「${m}」参考素材最多 5 个（参考图 + 参考视频合计）`);
  } else if (fam === 'kf2v') {
    if (!strict) {
      if (!first) throw err(400, `「${m}」需要首帧图（first_frame_asset_id）`);
      if (rawRefs.length) throw err(400, `「${m}」不支持 reference_asset_ids`);
    }
    if (args.aspect_ratio !== undefined && args.aspect_ratio !== '') {
      const msg = `「${m}」没有 ratio，画幅跟随输入图，aspect_ratio 已忽略`;
      notes.push(msg);
      setWarning({
        code: 'unsupported',
        field: 'aspect_ratio',
        requested: args.aspect_ratio,
        detail: msg,
      });
    }
    if (first) input.first_frame_url = assetUrl(first);
    if (last) input.last_frame_url = assetUrl(last);
  } else if (fam === 'wan26-r2v') {
    if (!strict) {
      if (first || last) throw err(400, `「${m}」不支持首帧 / 尾帧；首帧生视频请用 wan2.6-i2v`);
      if (!rawRefs.length) throw err(400, `「${m}」需要 reference_asset_ids`);
      if (rawRefs.length > 5) throw err(400, `「${m}」参考素材最多 5 个（参考图 + 参考视频合计）`);
    }
    input.reference_urls = refs.map(assetUrl);
  } else if (fam === 'i2v') {
    if (!strict) {
      if (!first) throw err(400, `「${m}」需要首帧图（first_frame_asset_id）`);
      if (last) throw err(400, `「${m}」不支持尾帧；首尾帧请用 kf2v 模型`);
      if (rawRefs.length) throw err(400, `「${m}」不支持 reference_asset_ids`);
    }
    if (args.aspect_ratio !== undefined && args.aspect_ratio !== '') {
      const msg = `「${m}」没有 ratio，画幅跟随输入图，aspect_ratio 已忽略`;
      notes.push(msg);
      setWarning({
        code: 'unsupported',
        field: 'aspect_ratio',
        requested: args.aspect_ratio,
        detail: msg,
      });
    }
    if (first) input.img_url = assetUrl(first);
  } else if (fam === 't2v') {
    if (!strict) {
      if (first || last) throw err(400, `「${m}」是文生视频模型，不收首帧 / 尾帧；请换 i2v 模型`);
      if (rawRefs.length) throw err(400, `「${m}」不支持 reference_asset_ids；请换 r2v 模型`);
    }
  } else {
    // Clean generic fallback for API-discovered models not matching fixed suffixes
    if (first) input.img_url = assetUrl(first);
    if (last) input.last_frame_url = assetUrl(last);
    if (refs.length) input.reference_urls = refs.map(assetUrl);
  }

  input.prompt = prompt;
  if (media.length) input.media = media;

  const parameters: Record<string, unknown> = {};
  if (policy.applied.duration_seconds !== undefined && policy.applied.duration_seconds !== '') {
    const d = durationFor(
      m,
      policy.applied.duration_seconds,
      refs.some((a) => assetKind(a) === 'video'),
    );
    if (d !== undefined) {
      if (Number(args.duration_seconds) !== d) {
        setWarning({
          code: 'clamped',
          field: 'duration_seconds',
          requested: args.duration_seconds,
          applied: d,
          detail: `duration_seconds 已调整为模型支持的 ${d}s`,
        });
      }
      parameters.duration = d;
    }
  }
  if (policy.applied.seed !== undefined && policy.applied.seed !== '')
    parameters.seed = policy.applied.seed;

  const resVal = policy.applied.resolution;
  const useRes = (res: string | undefined) => {
    if (!res) return;
    parameters.resolution = res;
    if (resVal && String(resVal).toLowerCase() !== res.toLowerCase()) {
      const msg = `resolution「${resVal}」不受支持，已改用 ${res}`;
      notes.push(msg);
      setWarning({
        code: 'mapped',
        field: 'resolution',
        requested: resVal,
        applied: res,
        detail: msg,
      });
    }
  };

  if (fam === 'wan27-t2v' || fam === 'wan27-r2v') {
    useRes(resolutionFor(m, resVal));
    if (ratioGiven && !(fam === 'wan27-r2v' && first)) {
      const r = String(policy.applied.aspect_ratio);
      const allowed = ['16:9', '9:16', '1:1', '4:3', '3:4'];
      if (!allowed.includes(r))
        throw err(400, `wan2.7 的画幅只支持 ${allowed.join(' / ')}（收到 ${r}）`);
      parameters.ratio = r;
    }
  } else if (fam === 'wan27-i2v') {
    useRes(resolutionFor(m, resVal));
  } else if (fam === 'wan26-r2v' || fam === 't2v' || (fam === 'fallback' && !first)) {
    if (ratioGiven || resVal) {
      const s = sizeFromRatio(
        m,
        (ratioGiven ? policy.applied.aspect_ratio : undefined) || '16:9',
        resVal,
      );
      parameters.size = s.size;
      if (s.swapped) {
        const msg = `「${m}」不支持 ${normRes(resVal)} 档，已改用 ${s.tier}`;
        notes.push(msg);
        setWarning({
          code: 'mapped',
          field: 'resolution',
          requested: resVal,
          applied: s.tier,
          detail: msg,
        });
      }
    }
  } else {
    useRes(resolutionFor(m, resVal));
  }

  strictCheck(strict, warnings);

  // Non-strict validation for required frames after strictCheck
  if (fam === 'wan27-i2v' && !first) throw err(400, `「${m}」需要首帧图（first_frame_asset_id）`);
  if (fam === 'kf2v' && !first) throw err(400, `「${m}」需要首帧图（first_frame_asset_id）`);
  if (fam === 'i2v' && !first) throw err(400, `「${m}」需要首帧图（first_frame_asset_id）`);
  if (fam === 'wan26-r2v' && !refs.length) throw err(400, `「${m}」需要 reference_asset_ids`);

  for (const [k, v] of Object.entries(opts)) {
    if (k === 'input' && v && typeof v === 'object') Object.assign(input, v);
    else if (k === 'media' && Array.isArray(v)) {
      const current = Array.isArray(input.media) ? input.media : [];
      input.media = [...current, ...v];
    } else parameters[k] = v;
  }

  const body: Record<string, unknown> = { model: m, input };
  if (Object.keys(parameters).length) body.parameters = parameters;
  const endpoint =
    fam === 'kf2v'
      ? '/api/v1/services/aigc/image2video/video-synthesis'
      : '/api/v1/services/aigc/video-generation/video-synthesis';
  const j = await io.http<DashscopeTaskResponse>(`${baseOf(io)}${endpoint}`, {
    method: 'POST',
    headers: asyncHeaders(io),
    timeout: 60000,
    json: body,
  });
  return taskSubmitted(j, m, 'video', warnings, notes);
}

async function resolveDashscopeVoice(
  io: ProviderIO,
  voice: unknown,
  ctx: { model?: string },
): Promise<string> {
  if (typeof voice === 'string') return voice;
  return resolveVoiceWithStrategy(
    io,
    voice,
    async (sample, identity) => {
      const cached = sample.cached(identity);
      if (cached) return cached;
      const remoteUrl = (sample as unknown as { url?: string }).url;
      if (!remoteUrl || !/^https?:\/\//i.test(remoteUrl)) {
        throw err(
          400,
          'DashScope voice-enrollment 需要可访问的 HTTP(S) 样音 URL，本地二进制样音请先配置支持上传的服务或使用 CosyVoice 音色 ID',
        );
      }
      const targetModel = ctx.model || 'cosyvoice-v2';
      const prefix = `vw_${sample.id.replace(/[^a-zA-Z0-9]/g, '').slice(0, 8) || 'voice'}`;
      const res = await io.http<{ output?: { voice_id?: string } }>(
        `${baseOf(io)}/api/v1/services/audio/tts/customization`,
        {
          method: 'POST',
          headers: auth(io),
          json: {
            model: 'voice-enrollment',
            input: {
              action: 'create_voice',
              target_model: targetModel,
              prefix,
              url: remoteUrl,
            },
          },
          timeout: 30000,
        },
      );
      const voiceId = res?.output?.voice_id;
      if (!voiceId) throw err(502, 'DashScope voice-enrollment 未返回 voice_id');
      sample.cached(identity, voiceId);
      return voiceId;
    },
    ctx.model || 'cosyvoice-v2',
  );
}

async function submitSpeech(
  io: ProviderIO,
  args: ProviderToolArgs,
  model?: string,
): Promise<ProviderSubmitResult> {
  const m = String(model || 'cosyvoice-v2');
  const text = args.text;
  if (!text) throw err(400, '缺少 text');
  const qwen = /^qwen3?-tts/.test(m);
  const schema = resolveDashscopeSchema('generate_speech', m);
  const policy = applyParameterPolicy({
    rules: schema.rules,
    coreArgs: args as Record<string, unknown>,
    strictParameters: false,
  });
  const notes: string[] = [];
  const warnings: ProviderWarning[] = [...policy.warnings];
  if (qwen) {
    const dropped = ['speed', 'format', 'seed'].filter(
      (k) =>
        args[k] !== undefined &&
        args[k] !== '' &&
        !(Array.isArray(args[k]) && args[k].length === 0),
    );
    for (const k of dropped) {
      const detail = `「${m}」只有 text / voice / language_type，${k} 已忽略`;
      const idx = warnings.findIndex((w) => w.field === k && w.code === 'unsupported');
      if (idx >= 0) warnings[idx] = { ...warnings[idx], detail };
      else warnings.push({ code: 'unsupported', field: k, requested: args[k], detail });
    }
    if (dropped.length)
      notes.push(`「${m}」只有 text / voice / language_type，${dropped.join('、')} 已忽略`);
  }
  strictCheck(Boolean(args.strictParameters), warnings);

  let resolvedVoice: unknown = args.voice;
  if (
    args.voice &&
    typeof args.voice === 'object' &&
    (args.voice as { kind?: string }).kind === 'managed-voice'
  ) {
    resolvedVoice = await resolveDashscopeVoice(io, args.voice, { model: m });
  }
  const opts = resolveProviderOptions('dashscope', args);
  const input: Record<string, unknown> = {
    text,
    voice: resolvedVoice || opts.voice || (qwen ? 'Cherry' : ''),
  };
  if (!input.voice) throw err(400, `「${m}」要指定音色 voice（音色 id 见百炼 CosyVoice 音色表）`);

  if (!qwen) {
    if (policy.applied.speed !== undefined) input.rate = policy.applied.speed;
    if (policy.applied.format) input.format = policy.applied.format;
    if (policy.applied.seed !== undefined) input.seed = policy.applied.seed;
  }

  for (const [key, value] of Object.entries(opts)) {
    if (key !== 'voice' && key !== 'text') input[key] = value;
  }
  const endpoint = qwen
    ? '/api/v1/services/aigc/multimodal-generation/generation'
    : '/api/v1/services/audio/tts/SpeechSynthesizer';
  const j = await io.http<{
    status_code?: unknown;
    message?: string;
    code?: string;
    output?: {
      message?: string;
      audio?: { url?: string; data?: string; id?: string; expires_at?: string };
    };
    usage?: { characters?: number };
  }>(`${baseOf(io)}${endpoint}`, {
    method: 'POST',
    headers: auth(io),
    timeout: 120000,
    json: { model: m, input },
  });

  const sc = Number(j?.status_code);
  if (Number.isFinite(sc) && sc !== 200) {
    const msg = j?.message || j?.output?.message || j?.code || `status_code ${sc}`;
    throw err(sc === 401 ? 401 : 502, `「百炼」语音合成失败：${msg}`);
  }
  const audio = j?.output?.audio;
  const url = typeof audio?.url === 'string' ? audio.url : '';
  if (url) {
    const ext = extOfUrl(url);
    const mime =
      EXT_MIME[ext] ||
      (policy.applied.format === 'wav'
        ? 'audio/wav'
        : policy.applied.format === 'mp3'
          ? 'audio/mpeg'
          : undefined);
    return {
      state: 'succeeded',
      artifacts: [{ kind: 'audio', url, ...(mime ? { mime } : {}), ...(ext ? { ext } : {}) }],
      ...(warnings.length ? { warnings } : {}),
      info: {
        model: m,
        audio_id: audio?.id,
        expires_at: audio?.expires_at,
        characters: j?.usage?.characters,
        ...(notes.length ? { note: notes.join('；') } : {}),
      },
    };
  }
  if (typeof audio?.data === 'string' && audio.data) {
    const mime = policy.applied.format === 'wav' ? 'audio/wav' : 'audio/mpeg';
    const ext = policy.applied.format === 'wav' ? '.wav' : '.mp3';
    return {
      state: 'succeeded',
      artifacts: [{ kind: 'audio', mime, ext, data: Buffer.from(audio.data, 'base64') }],
      ...(warnings.length ? { warnings } : {}),
      info: { model: m, ...(notes.length ? { note: notes.join('；') } : {}) },
    };
  }
  throw err(502, `「百炼」语音合成没有返回音频地址：${j?.message || j?.code || '空响应'}`, {
    ambiguous: true,
    phase: 'response',
  });
}

export const dashscopeKind: ProtocolDriver = {
  id: 'dashscope',
  label: '阿里云百炼（DashScope）',
  description:
    '支持万相 / Qwen 图像与视频、CosyVoice / Qwen3-TTS 语音。模型、服务地址与访问密钥必须处于同一地域（北京与新加坡密钥不通用）。',
  supportsManagedVoice: true,
  ownsParameterPolicy: true,
  fields: [
    {
      key: 'base',
      label: '地址',
      default: DEFAULT_BASE,
      placeholder: `默认 ${DEFAULT_BASE}；新加坡 https://dashscope-intl.aliyuncs.com`,
    },
  ],
  normalize(p) {
    let base = checkHttpBase(p.base || DEFAULT_BASE);
    base = base.replace(/\/api\/v1$/, '');
    return { ...p, base };
  },
  modes: {
    generate_image: ['t2i', 'i2i'],
    generate_video: ['t2v', 'i2v', 'kf2v', 'r2v'],
    generate_speech: ['tts', 'voice_clone'],
  },
  models: BUILTIN_MODELS,
  supports: {
    generate_image: [
      'prompt',
      'negative_prompt',
      'reference_asset_ids',
      'aspect_ratio',
      'size',
      'n',
      'seed',
    ],
    generate_video: [
      'prompt',
      'first_frame_asset_id',
      'last_frame_asset_id',
      'reference_asset_ids',
      'duration_seconds',
      'aspect_ratio',
      'resolution',
      'seed',
    ],
    generate_speech: ['text', 'voice', 'speed', 'format', 'seed'],
  },
  inlineAssets: true,
  assetTransport: {
    mode: 'inline-only',
    maxInlineBytes: 20 * 1024 * 1024,
    acceptedFormats: ['data-uri', 'url'],
  },
  optionsDoc: {
    image:
      'parameters 原样并入：prompt_extend（默认 true，会改写 prompt）、watermark、thinking_mode、enable_sequential、color_palette、bbox_list；negative_prompt 也放 parameters。',
    video:
      'parameters 原样并入：prompt_extend、watermark、shot_type、audio、audio_url、reference_voice；options.input 并入 input，options.media 追加到 input.media。',
    speech:
      'options 并入 input：sample_rate、volume（0–100）、pitch（0.5–2.0）、bit_rate（仅 opus）、language_hints、instruction、hot_fix、enable_ssml；qwen3-tts 用 language_type。',
  },
  resolveSchema(_io, query) {
    return resolveDashscopeSchema(query.operation, query.model, query.mode);
  },
  resolveVoice: (io, voice, ctx) => resolveDashscopeVoice(io, voice, ctx),

  async listModels(io) {
    const base = baseOf(io);
    const models: ProviderModels = {};
    const seen = new Set<string>();
    const put = (c: ProviderCategory, id: string, label?: string, note?: string) => {
      if (!id || seen.has(`${c}:${id}`)) return;
      seen.add(`${c}:${id}`);
      (models[c] ||= []).push({
        id,
        ...(label && label !== id ? { label: String(label) } : {}),
        ...(note ? { note: String(note) } : {}),
      });
    };
    const infer = (id: string): ProviderCategory[] => {
      const s = String(id).toLowerCase();
      if (/cosyvoice|tts/.test(s)) return ['speech'];
      if (/-t2v(?:-|$)|-i2v(?:-|$)|-r2v(?:-|$)|-kf2v(?:-|$)|^wan.*video|kling|vidu/.test(s))
        return ['video'];
      if (/image|t2i|wanx/.test(s)) return ['image'];
      return [];
    };
    try {
      for (let page = 1; page <= 10; page += 1) {
        const j = await io.http<{
          output?: {
            models?: Array<{
              model?: string;
              id?: string;
              capabilities?: string[];
              name?: string;
              display_name?: string;
              description?: string;
            }>;
            total?: unknown;
          };
        }>(`${base}/api/v1/models?page_no=${page}&page_size=100`, {
          headers: auth(io),
          timeout: 20000,
        });
        const out = j?.output || {};
        const list = Array.isArray(out.models) ? out.models : [];
        for (const m of list) {
          const id = m?.model || m?.id;
          if (!id) continue;
          const caps = new Set((m.capabilities || []).map((x) => String(x).toUpperCase()));
          const cats: ProviderCategory[] = [];
          if (caps.has('IG')) cats.push('image');
          if (caps.has('VG')) cats.push('video');
          if (caps.has('TTS')) cats.push('speech');
          const finalCats = cats.length ? cats : infer(id);
          for (const c of finalCats) put(c, id, m.name || m.display_name, m.description);
        }
        const total = Number(out.total);
        if (list.length < 100 || !Number.isFinite(total) || page * 100 >= total) break;
      }
      if (!Object.keys(models).length)
        return {
          models: {},
          source: 'api',
          note: '接口没有返回媒体模型（可能只有文本 / 向量模型）',
        };
      return { models, source: 'api', note: '已从服务商同步当前密钥可用的模型清单' };
    } catch (e: unknown) {
      return {
        models: {},
        source: 'builtin',
        note: `获取在线模型清单失败，暂用预置清单：${errorMessage(e)}`,
      };
    }
  },

  async probe(io) {
    const t = Date.now();
    const base = baseOf(io);
    try {
      const r = await io.http<{ output?: { voice_list?: unknown[] } }>(
        `${base}/api/v1/services/audio/tts/customization`,
        {
          method: 'POST',
          headers: auth(io),
          timeout: 15000,
          json: {
            model: 'voice-enrollment',
            input: { action: 'list_voice', page_index: 0, page_size: 1 },
          },
        },
      );
      const list = r?.output?.voice_list;
      const n = Array.isArray(list) ? list.length : null;
      return {
        ms: Date.now() - t,
        note: `连接正常；复刻音色库可读${n != null ? `（本页 ${n} 个）` : ''}`,
      };
    } catch (e: unknown) {
      if (errorRecord(e)?.network) throw e;
      if (errorStatus(e) === 401)
        throw err(401, '密钥无效，或与当前服务地址的地域不匹配（北京与新加坡密钥不通用）');
      try {
        await io.http(`${base}/api/v1/tasks/probe`, { headers: auth(io), timeout: 10000 });
        return { ms: Date.now() - t, note: '连接正常（任务接口可达）' };
      } catch (e2: unknown) {
        if (errorRecord(e2)?.network) throw e2;
        const s2 = errorStatus(e2);
        if (s2 === 401)
          throw err(401, '密钥无效，或与当前服务地址的地域不匹配（北京与新加坡密钥不通用）');
        if (s2 !== undefined && [400, 404, 422].includes(s2))
          return {
            ms: Date.now() - t,
            note: '连接正常（密钥有效；音色库接口在当前地址上暂不可用）',
          };
        throw e2;
      }
    }
  },

  async submit(io, { tool, args, model }) {
    if (tool === 'generate_image') return submitImage(io, args, model);
    if (tool === 'generate_video') return submitVideo(io, args, model);
    if (tool === 'generate_speech') return submitSpeech(io, args, model);
    throw err(400, `「百炼」没有这个生成工具：${tool}`);
  },

  async poll(io, { handle, wait = 0 }): Promise<ProviderPollResult> {
    const id = String(handle || '');
    if (!id) throw err(400, '缺少任务号');
    const deadline = Date.now() + Math.max(0, Math.min(20, Number(wait) || 0)) * 1000;
    for (;;) {
      const j = await io.http<{
        output?: DashscopeImageOutput & {
          task_id?: string;
          task_status?: string;
          message?: string;
          code?: string;
          progress?: unknown;
          video_url?: string;
        };
        request_id?: string;
        message?: string;
        code?: string;
      }>(`${baseOf(io)}/api/v1/tasks/${enc(id)}`, { headers: auth(io), timeout: 60000 });
      if (!j?.output)
        throw err(502, `「百炼」查询任务失败：${j?.message || j?.code || '响应里没有 output'}`);
      const out = j.output;
      const state = taskState(out.task_status);
      const info = {
        task_id: out.task_id || id,
        task_status: out.task_status,
        request_id: j.request_id,
      };
      let r: ProviderPollResult;
      if (state === 'failed') r = { state, error: out.message || out.code || '生成失败', info };
      else if (state === 'canceled') r = { state, error: '任务已取消', info };
      else if (state === 'unknown')
        r = { state, error: '任务不存在或结果已超过 24 小时有效期', info };
      else if (state !== 'succeeded') {
        const progress = Number.isFinite(Number(out.progress)) ? Number(out.progress) : undefined;
        r = { state, progress, info };
      } else {
        const artifacts: ProviderArtifact[] = [];
        if (typeof out.video_url === 'string' && out.video_url)
          artifacts.push({ kind: 'video', mime: 'video/mp4', ext: '.mp4', url: out.video_url });
        artifacts.push(...imageArtifacts(imageUrls(out)));
        r = artifacts.length
          ? { state, artifacts, info }
          : {
              state: 'failed',
              error: '任务成功但返回里没有结果地址（可能已过期或内容被清理）',
              info,
            };
      }
      if (r.state !== 'queued' && r.state !== 'running') return r;
      if (Date.now() >= deadline) return r;
      await sleep(Math.min(4000, Math.max(500, deadline - Date.now())));
    }
  },

  async cancel(io, { handle }) {
    const id = String(handle || '');
    if (!id) throw err(400, '缺少任务号');
    try {
      const r = await io.http(`${baseOf(io)}/api/v1/tasks/${enc(id)}/cancel`, {
        method: 'POST',
        headers: auth(io),
        timeout: 30000,
      });
      return typeof r === 'string' ? { request_id: r } : r || {};
    } catch (e: unknown) {
      if (errorStatus(e) === 400 && /PENDING|UnsupportedOperation/i.test(errorMessage(e)))
        throw err(400, '只有排队中（PENDING）的任务能取消');
      throw e;
    }
  },
};

export const dashscopeDriver = dashscopeKind;
