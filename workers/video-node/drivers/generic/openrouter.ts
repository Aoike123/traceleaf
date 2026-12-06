import {
  asObject,
  assetUrl,
  bearerAuth,
  checkHttpBase,
  decodeBase64Artifact,
  err,
  errorMessage,
  errorStatus,
  extOfUrl,
  readResponseBytes,
  stripTrailingSlash,
} from '../shared/http.ts';
import {
  applyParameterPolicy,
  inferGenerationMode,
  resolveProviderOptions,
  rulesToJsonSchema,
} from '../shared/parameters.ts';
import type {
  ParameterRule,
  ProtocolDriver,
  ProviderArtifact,
  ProviderCatalog,
  ProviderCategory,
  ProviderConfig,
  ProviderIO,
  ProviderModels,
  ProviderPollResult,
  ProviderSubmitResult,
  ResolvedOperationSchema,
} from '../shared/types.ts';
import { normalizeProviderJobState } from '../../src/shared/provider-runtime.ts';

const DEFAULT_BASE = 'https://openrouter.ai/api/v1';

interface OpenRouterModelEntry {
  id: string;
  name?: string;
  description?: string;
  architecture?: { output_modalities?: string[]; input_modalities?: string[] };
  supported_parameters?: string[];
  aspect_ratios?: string[];
  resolutions?: string[];
  durations?: number[];
}

const discoveryCache = new Map<
  string,
  { at: number; byId: Map<string, OpenRouterModelEntry>; models: ProviderModels }
>();
const DISCOVERY_TTL = 5 * 60 * 1000;

function headersOf(io: ProviderIO): Record<string, string> {
  const h: Record<string, string> = { ...bearerAuth(io.key) };
  if (typeof io.p.siteUrl === 'string' && io.p.siteUrl.trim()) {
    h['HTTP-Referer'] = io.p.siteUrl.trim();
  }
  if (typeof io.p.appName === 'string' && io.p.appName.trim()) {
    h['X-Title'] = io.p.appName.trim();
  }
  return h;
}

const baseOf = (io: ProviderIO) => stripTrailingSlash(io.p.base || DEFAULT_BASE);

function validateSameOriginUrl(targetUrl: string, baseUrl: string): string {
  let target: URL;
  let base: URL;
  try {
    target = new URL(targetUrl);
    base = new URL(baseUrl);
  } catch {
    throw err(502, `OpenRouter 返回了非法轮询地址：${targetUrl}`);
  }
  if (target.origin !== base.origin) {
    throw err(502, `OpenRouter polling_url 跨源被拦截：${target.origin} !== ${base.origin}`);
  }
  return target.toString();
}

async function fetchDiscovery(io: ProviderIO, fresh = false) {
  const base = baseOf(io);
  const ck = `${io.p.id}:${base}`;
  const hit = discoveryCache.get(ck);
  if (!fresh && hit && Date.now() - hit.at < DISCOVERY_TTL) return hit;

  const byId = new Map<string, OpenRouterModelEntry>();
  const models: ProviderModels = {};
  const seen = new Set<string>();
  const add = (cat: ProviderCategory, m: OpenRouterModelEntry) => {
    if (!m.id) return;
    const prev = byId.get(m.id);
    byId.set(m.id, {
      ...prev,
      ...m,
      supported_parameters: m.supported_parameters || prev?.supported_parameters,
      aspect_ratios: m.aspect_ratios || prev?.aspect_ratios,
      resolutions: m.resolutions || prev?.resolutions,
      durations: m.durations || prev?.durations,
    });
    if (!seen.has(`${cat}:${m.id}`)) {
      seen.add(`${cat}:${m.id}`);
      (models[cat] ||= []).push({
        id: m.id,
        ...(m.name && m.name !== m.id ? { label: m.name } : {}),
        ...(m.description ? { note: m.description.slice(0, 120) } : {}),
      });
    }
  };

  try {
    const general = await io.http<{ data?: OpenRouterModelEntry[] }>(
      `${base}/models?output_modalities=image,video,audio`,
      { headers: headersOf(io), timeout: 15000 },
    );
    for (const m of Array.isArray(general?.data) ? general.data : []) {
      const outs = (m.architecture?.output_modalities || []).map((x) => String(x).toLowerCase());
      if (outs.includes('image')) add('image', m);
      if (outs.includes('video')) add('video', m);
      if (outs.includes('audio')) add('speech', m);
    }
  } catch {
    // ignore and try typed endpoints
  }

  for (const [ep, cat] of [
    ['/images/models', 'image'],
    ['/videos/models', 'video'],
    ['/audio/speech/models', 'speech'],
  ] as const) {
    try {
      const res = await io.http<{ data?: OpenRouterModelEntry[] }>(`${base}${ep}`, {
        headers: headersOf(io),
        timeout: 15000,
      });
      for (const m of Array.isArray(res?.data) ? res.data : []) add(cat, m);
    } catch {
      // optional typed endpoint
    }
  }

  const value = { at: Date.now(), byId, models };
  if (byId.size > 0) discoveryCache.set(ck, value);
  return value;
}

function buildRules(operation: string, meta?: OpenRouterModelEntry): ParameterRule[] {
  const supported = meta?.supported_parameters ? new Set(meta.supported_parameters) : null;
  const allow = (key: string, aliases: string[] = []) =>
    !supported || supported.has(key) || aliases.some((a) => supported.has(a));

  const rules: ParameterRule[] = [];
  if (operation === 'generate_image') {
    if (allow('aspect_ratio'))
      rules.push({
        key: 'aspect_ratio',
        type: 'string',
        ...(meta?.aspect_ratios?.length ? { enum: meta.aspect_ratios } : {}),
        order: 1,
      });
    if (allow('resolution'))
      rules.push({
        key: 'resolution',
        type: 'string',
        ...(meta?.resolutions?.length ? { enum: meta.resolutions } : {}),
        order: 2,
      });
    if (allow('size')) rules.push({ key: 'size', type: 'string', order: 3 });
    if (allow('n')) rules.push({ key: 'n', type: 'integer', min: 1, max: 8, order: 4 });
    if (allow('seed')) rules.push({ key: 'seed', type: 'integer', order: 5 });
    rules.push({
      key: 'reference_asset_ids',
      type: 'array',
      maxItems: 10,
      order: 6,
    });
  } else if (operation === 'generate_video') {
    if (allow('aspect_ratio'))
      rules.push({
        key: 'aspect_ratio',
        type: 'string',
        ...(meta?.aspect_ratios?.length ? { enum: meta.aspect_ratios } : {}),
        order: 1,
      });
    if (allow('resolution'))
      rules.push({
        key: 'resolution',
        type: 'string',
        ...(meta?.resolutions?.length ? { enum: meta.resolutions } : {}),
        order: 2,
      });
    if (allow('size')) rules.push({ key: 'size', type: 'string', order: 3 });
    if (allow('duration', ['duration_seconds']))
      rules.push({
        key: 'duration_seconds',
        type: 'number',
        ...(meta?.durations?.length ? { enum: meta.durations } : { min: 1, max: 60 }),
        order: 4,
      });
    if (allow('generate_audio')) rules.push({ key: 'generate_audio', type: 'boolean', order: 5 });
    if (allow('seed')) rules.push({ key: 'seed', type: 'integer', order: 6 });
    rules.push({ key: 'first_frame_asset_id', type: 'string', order: 7 });
    rules.push({ key: 'last_frame_asset_id', type: 'string', order: 8 });
    rules.push({ key: 'reference_asset_ids', type: 'array', maxItems: 10, order: 9 });
  } else if (operation === 'generate_speech') {
    rules.push({ key: 'format', type: 'string', enum: ['mp3', 'wav', 'opus', 'flac'], order: 1 });
    rules.push({ key: 'speed', type: 'number', min: 0.25, max: 4, order: 2 });
  }
  return rules;
}

export const openrouterDriver: ProtocolDriver = {
  id: 'openrouter',
  label: 'OpenRouter',
  description:
    'OpenRouter 统一多模态网关：支持分模态模型发现、require_parameters 严格路由及异步视频轮询。',
  ownsParameterPolicy: true,
  fields: [
    {
      key: 'base',
      label: '接口地址',
      default: DEFAULT_BASE,
      placeholder: 'https://openrouter.ai/api/v1',
    },
    { key: 'siteUrl', label: 'Site URL (HTTP-Referer)', optional: true },
    { key: 'appName', label: 'App Name (X-Title)', optional: true },
  ],
  modes: {
    generate_image: ['t2i', 'i2i'],
    generate_video: ['t2v', 'i2v', 'kf2v', 'r2v'],
    generate_speech: ['tts'],
    transcribe_audio: ['stt'],
  },
  models: {
    image: [{ id: 'black-forest-labs/flux.2-pro', label: 'FLUX.2 Pro' }],
    video: [{ id: 'google/veo-3', label: 'Veo 3' }],
    speech: [{ id: 'openai/gpt-4o-mini-tts', label: 'GPT-4o Mini TTS' }],
  },
  supports: {
    generate_image: [
      'prompt',
      'reference_asset_ids',
      'aspect_ratio',
      'resolution',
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
      'size',
      'generate_audio',
      'seed',
    ],
    generate_speech: ['text', 'voice', 'speed', 'format'],
  },
  extras: [
    {
      name: 'transcribe_audio',
      category: 'audio',
      description: '语音转写',
      job: false,
      supportsInlineAudio: true,
      inputSchema: {
        type: 'object',
        properties: { audio_base64: { type: 'string' }, language: { type: 'string' } },
      },
    },
  ],
  assetTransport: {
    mode: 'inline-only',
    maxInlineBytes: 10 * 1024 * 1024,
    acceptedFormats: ['data-uri', 'url'],
  },
  optionsDoc: {
    image:
      '透传到 /images：provider.{order, allow_fallbacks, require_parameters}、input_references。',
    video:
      '透传到 /videos：provider.{order, allow_fallbacks, require_parameters}、callback_url（注意视频任务不支持 ZDR）。',
    speech: '透传到 /audio/speech：voice、response_format、speed。',
  },

  normalize(p: ProviderConfig): ProviderConfig {
    return { ...p, base: checkHttpBase(p.base || DEFAULT_BASE) };
  },

  async resolveSchema(io, query): Promise<ResolvedOperationSchema> {
    const disc = await fetchDiscovery(io).catch(() => null);
    const meta = query.model ? disc?.byId.get(query.model) : undefined;
    const rules = buildRules(query.operation, meta);
    const mode = query.mode || 'default';
    const category: ProviderCategory =
      query.operation === 'generate_video'
        ? 'video'
        : query.operation === 'generate_speech'
          ? 'speech'
          : query.operation === 'transcribe_audio'
            ? 'audio'
            : 'image';
    return {
      operation: query.operation,
      category,
      ...(query.model ? { model: query.model } : {}),
      mode,
      coreFields: rules.map((r) => r.key),
      parametersSchema: rulesToJsonSchema(rules),
      rules,
      assetTransport: openrouterDriver.assetTransport,
    };
  },

  async catalog(io): Promise<ProviderCatalog> {
    const disc = await fetchDiscovery(io);
    const modelSchemas: Record<string, Record<string, ResolvedOperationSchema>> = {};
    for (const [mid, meta] of disc.byId) {
      const outs = (meta.architecture?.output_modalities || []).map((x) => String(x).toLowerCase());
      const ops: string[] = [];
      if (outs.includes('image')) ops.push('generate_image');
      if (outs.includes('video')) ops.push('generate_video');
      if (outs.includes('audio')) ops.push('generate_speech');
      if (ops.length) {
        modelSchemas[mid] = {};
        for (const op of ops) {
          const rules = buildRules(op, meta);
          modelSchemas[mid][op] = {
            operation: op,
            category:
              op === 'generate_video' ? 'video' : op === 'generate_speech' ? 'speech' : 'image',
            model: mid,
            coreFields: rules.map((r) => r.key),
            parametersSchema: rulesToJsonSchema(rules),
            rules,
          };
        }
      }
    }
    return {
      supports: openrouterDriver.supports || {},
      extras: openrouterDriver.extras || [],
      models: Object.keys(disc.models).length ? disc.models : openrouterDriver.models || {},
      modelSchemas,
    };
  },

  async listModels(io) {
    try {
      const disc = await fetchDiscovery(io, true);
      if (!Object.keys(disc.models).length) {
        return { models: {}, source: 'builtin', note: 'OpenRouter 未返回媒体模型，使用内置清单' };
      }
      return { models: disc.models, source: 'api', note: '已从 OpenRouter 分模态接口同步模型' };
    } catch (e: unknown) {
      return {
        models: {},
        source: 'builtin',
        note: `读取 OpenRouter 模型失败，使用内置清单：${errorMessage(e)}`,
      };
    }
  },

  async probe(io) {
    const t = Date.now();
    const base = baseOf(io);
    try {
      await io.http(`${base}/key`, { headers: headersOf(io), timeout: 15000 });
      return { ms: Date.now() - t, note: 'OpenRouter 连接正常（/key 验证通过）' };
    } catch (e: unknown) {
      if (errorStatus(e) === 404) {
        await io.http(`${base}/models?limit=1`, { headers: headersOf(io), timeout: 15000 });
        return { ms: Date.now() - t, note: 'OpenRouter 连接正常（/models 验证通过）' };
      }
      throw e;
    }
  },

  async submit(io, { tool, args, model }): Promise<ProviderSubmitResult> {
    const base = baseOf(io);
    const opts = resolveProviderOptions('openrouter', args);
    const strict = Boolean(args.strictParameters);
    const disc = discoveryCache.get(`${io.p.id}:${base}`);
    const meta = model ? disc?.byId.get(model) : undefined;
    const rules = buildRules(tool, meta);
    const policy = applyParameterPolicy({
      rules,
      coreArgs: args as Record<string, unknown>,
      strictParameters: strict,
    });
    const providerOpt = {
      ...asObject(opts.provider),
      ...(strict ? { require_parameters: true } : {}),
    };
    const hasProviderOpt = Object.keys(providerOpt).length > 0;

    if (tool === 'generate_image') {
      const prompt = String(args.prompt || '').trim();
      if (!prompt) throw err(400, '缺少 prompt');
      const mdl =
        model || openrouterDriver.models?.image?.[0]?.id || 'black-forest-labs/flux.2-pro';
      const refs = Array.isArray(policy.applied.reference_asset_ids)
        ? policy.applied.reference_asset_ids.map(assetUrl)
        : [];
      const body: Record<string, unknown> = {
        ...opts,
        model: mdl,
        prompt,
        ...(policy.applied.aspect_ratio ? { aspect_ratio: policy.applied.aspect_ratio } : {}),
        ...(policy.applied.resolution ? { resolution: policy.applied.resolution } : {}),
        ...(policy.applied.size ? { size: policy.applied.size } : {}),
        ...(policy.applied.n !== undefined ? { n: policy.applied.n } : {}),
        ...(policy.applied.seed !== undefined ? { seed: policy.applied.seed } : {}),
        ...(refs.length ? { input_references: refs } : {}),
        ...(hasProviderOpt ? { provider: providerOpt } : {}),
      };
      const j = await io.http<{ data?: Array<{ url?: string; b64_json?: string }> }>(
        `${base}/images`,
        {
          method: 'POST',
          headers: headersOf(io),
          json: body,
          timeout: 120000,
        },
      );
      const artifacts: ProviderArtifact[] = [];
      for (const item of Array.isArray(j?.data) ? j.data : []) {
        if (item?.url) {
          artifacts.push({
            kind: 'image',
            url: item.url,
            ext: extOfUrl(item.url) || '.png',
            mime: 'image/png',
          });
        } else if (item?.b64_json) {
          artifacts.push(decodeBase64Artifact(item.b64_json, 'image', 'image/png'));
        }
      }
      if (!artifacts.length) {
        throw err(502, 'OpenRouter 出图未返回图片', {
          ambiguous: true,
          phase: 'response',
          body: j,
        });
      }
      return {
        state: 'succeeded',
        artifacts,
        ...(policy.warnings.length ? { warnings: policy.warnings } : {}),
        info: {
          model: mdl,
          mode: inferGenerationMode(tool, { reference_asset_ids: refs }),
          count: artifacts.length,
        },
      };
    }

    if (tool === 'generate_video') {
      const prompt = String(args.prompt || '').trim();
      if (!prompt) throw err(400, '缺少 prompt');
      const mdl = model || openrouterDriver.models?.video?.[0]?.id || 'google/veo-3';
      const frameImages: Array<{ type: string; image_url: { url: string } }> = [];
      if (policy.applied.first_frame_asset_id) {
        frameImages.push({
          type: 'first_frame',
          image_url: { url: assetUrl(policy.applied.first_frame_asset_id) },
        });
      }
      if (policy.applied.last_frame_asset_id) {
        frameImages.push({
          type: 'last_frame',
          image_url: { url: assetUrl(policy.applied.last_frame_asset_id) },
        });
      }
      const refs = Array.isArray(policy.applied.reference_asset_ids)
        ? policy.applied.reference_asset_ids.map(assetUrl)
        : [];
      const body: Record<string, unknown> = {
        ...opts,
        model: mdl,
        prompt,
        ...(policy.applied.duration_seconds !== undefined
          ? { duration: policy.applied.duration_seconds }
          : {}),
        ...(policy.applied.resolution ? { resolution: policy.applied.resolution } : {}),
        ...(policy.applied.aspect_ratio ? { aspect_ratio: policy.applied.aspect_ratio } : {}),
        ...(policy.applied.size ? { size: policy.applied.size } : {}),
        ...(policy.applied.generate_audio !== undefined
          ? { generate_audio: Boolean(policy.applied.generate_audio) }
          : {}),
        ...(policy.applied.seed !== undefined ? { seed: policy.applied.seed } : {}),
        ...(frameImages.length ? { frame_images: frameImages } : {}),
        ...(refs.length ? { input_references: refs } : {}),
        ...(hasProviderOpt ? { provider: providerOpt } : {}),
      };
      const j = await io.http<{ id?: string; status?: string; polling_url?: string }>(
        `${base}/videos`,
        {
          method: 'POST',
          headers: headersOf(io),
          json: body,
          timeout: 60000,
        },
      );
      const id = j?.id;
      if (!id) {
        throw err(502, 'OpenRouter 视频提交未返回 job id', {
          ambiguous: true,
          phase: 'response',
          body: j,
        });
      }
      let handle = id.startsWith('url:') ? `url:${base}/videos/${encodeURIComponent(id)}` : id;
      if (j.polling_url) {
        try {
          handle = 'url:' + validateSameOriginUrl(j.polling_url, base);
        } catch {
          // Submission already created the video. Poll the configured endpoint by ID.
        }
      }
      return {
        id,
        handle,
        state: normalizeProviderJobState(j.status || 'queued'),
        ...(policy.warnings.length ? { warnings: policy.warnings } : {}),
        info: {
          model: mdl,
          id: j.id,
          zdrIneligible: true,
          note: 'OpenRouter 异步视频任务需暂存任务状态，不适用 ZDR（Zero Data Retention）',
        },
      };
    }

    if (tool === 'generate_speech') {
      const text = String(args.text || '').trim();
      if (!text) throw err(400, '缺少 text');
      const mdl = model || openrouterDriver.models?.speech?.[0]?.id || 'openai/gpt-4o-mini-tts';
      const format = String(policy.applied.format || opts.response_format || 'mp3').toLowerCase();
      const body: Record<string, unknown> = {
        ...opts,
        model: mdl,
        input: text,
        voice: String(args.voice || opts.voice || 'alloy'),
        response_format: format,
        ...(policy.applied.speed !== undefined ? { speed: policy.applied.speed } : {}),
        ...(hasProviderOpt ? { provider: providerOpt } : {}),
      };
      const res = await io.http(`${base}/audio/speech`, {
        method: 'POST',
        headers: headersOf(io),
        json: body,
        raw: true,
        timeout: 120000,
      });
      const buf = await readResponseBytes(res);
      if (!buf.length)
        throw err(502, 'OpenRouter 语音返回空音频', { ambiguous: true, phase: 'response' });
      const mime = res.headers.get('content-type')?.split(';')[0].trim() || 'audio/mpeg';
      return {
        state: 'succeeded',
        artifacts: [{ kind: 'audio', mime, ext: `.${format}`, data: buf }],
        ...(policy.warnings.length ? { warnings: policy.warnings } : {}),
        info: { model: mdl, format },
      };
    }

    if (tool === 'transcribe_audio') {
      const fd = new FormData();
      fd.append('model', model || 'openai/whisper-1');
      if (typeof args.audio_base64 === 'string' && args.audio_base64) {
        fd.append(
          'file',
          new Blob([Buffer.from(args.audio_base64, 'base64')], { type: 'audio/wav' }),
          'audio.wav',
        );
      } else {
        throw err(400, 'transcribe_audio 需要 audio_base64');
      }
      if (typeof args.language === 'string' && args.language) fd.append('language', args.language);
      const j = await io.http<{
        text?: string;
        words?: Array<{ word?: string; start?: number; end?: number }>;
      }>(`${base}/audio/transcriptions`, {
        method: 'POST',
        headers: headersOf(io),
        body: fd,
        timeout: 120000,
      });
      return {
        state: 'succeeded',
        info: {
          text: String(j?.text ?? ''),
          ...(Array.isArray(j?.words)
            ? {
                words: j.words.map((w) => ({
                  text: String(w.word ?? ''),
                  start: Number(w.start ?? 0),
                  end: Number(w.end ?? 0),
                })),
              }
            : {}),
        },
      };
    }

    throw err(400, `OpenRouter 不支持操作：${tool}`);
  },

  async poll(io, { handle }): Promise<ProviderPollResult> {
    const base = baseOf(io);
    const pollUrl = handle.startsWith('url:')
      ? validateSameOriginUrl(handle.slice(4), base)
      : `${base}/videos/${encodeURIComponent(handle)}`;
    const j = await io.http<{
      id?: string;
      status?: string;
      url?: string;
      unsigned_urls?: string[];
      error?: { message?: string } | string;
    }>(pollUrl, { headers: headersOf(io), timeout: 60000 });
    const raw = String(j?.status || '').toLowerCase();
    const state = raw === 'completed' ? 'succeeded' : normalizeProviderJobState(raw || 'unknown');
    if (state === 'succeeded') {
      const url = j?.url || (Array.isArray(j?.unsigned_urls) ? j.unsigned_urls[0] : undefined);
      const artifact: ProviderArtifact = url
        ? { kind: 'video', url, mime: 'video/mp4', ext: '.mp4' }
        : { kind: 'video', remoteId: j?.id || handle, mime: 'video/mp4', ext: '.mp4' };
      return {
        state: 'succeeded',
        artifacts: [artifact],
        info: { id: j?.id || handle, status: j?.status },
      };
    }
    const errObj = asObject(j?.error);
    const error =
      typeof j?.error === 'string'
        ? j.error
        : typeof errObj.message === 'string'
          ? errObj.message
          : undefined;
    return { state, ...(error ? { error } : {}), info: { id: j?.id || handle, status: j?.status } };
  },

  async artifactContent(io, { id }) {
    return io.http(`${baseOf(io)}/videos/${encodeURIComponent(id)}/content`, {
      headers: headersOf(io),
      raw: true,
      timeout: 600000,
    });
  },

  async extra(io, { name, args, model }) {
    if (name === 'transcribe_audio') {
      const res = await openrouterDriver.submit(io, { tool: 'transcribe_audio', args, model });
      return res.info || {};
    }
    throw err(400, `未知工具：${name}`);
  },
};
