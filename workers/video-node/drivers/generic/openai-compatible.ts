import fs from 'node:fs';
import {
  MIME_EXT,
  asObject,
  assetKind,
  assetUrl,
  bearerAuth,
  checkHttpBase,
  localKeyField,
  readResponseBytes,
  privateHttpField,
  decodeBase64Artifact,
  err,
  errorMessage,
  extOfUrl,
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
  ProviderCategory,
  ProviderConfig,
  ProviderIO,
  ProviderModels,
  ProviderPollResult,
  ProviderSubmitResult,
  ProviderWarning,
  ResolvedOperationSchema,
} from '../shared/types.ts';
import { normalizeProviderJobState } from '../../src/shared/provider-runtime.ts';
import { assertManagedVoice, validateNoRawVoiceBypass } from '../shared/voice.ts';

const DEFAULT_BASE = 'https://api.openai.com/v1';
const CLONE_PROTOCOLS = ['references', 'reference_audio', 'prompt_audio'];
const CLONE_ENCODINGS = ['data-uri', 'base64'];

async function resolveVoice(io: ProviderIO, voice: unknown) {
  const sample = assertManagedVoice(voice);
  const base64 = sample.base64();
  const audio =
    io.p.voiceCloneEncoding === 'base64' ? base64 : `data:${sample.mime};base64,${base64}`;
  return { audio, transcript: sample.transcript };
}

function parseCustomHeaders(raw: unknown): Record<string, string> {
  if (!raw || typeof raw !== 'string' || !raw.trim()) return {};
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw err(400, 'customHeaders 必须是合法 JSON 对象');
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw err(400, 'customHeaders 必须是 JSON 对象');
  }
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
    if (typeof v !== 'string') throw err(400, `customHeaders.${k} 必须是字符串`);
    out[k] = v;
  }
  return out;
}

function authHeaders(io: ProviderIO): Record<string, string> {
  const out: Record<string, string> = {
    ...parseCustomHeaders(io.p.customHeaders),
    ...bearerAuth(io.key),
  };
  if (typeof io.p.organization === 'string' && io.p.organization.trim()) {
    out['OpenAI-Organization'] = io.p.organization.trim();
  }
  return out;
}

const baseOf = (io: ProviderIO) => stripTrailingSlash(io.p.base || DEFAULT_BASE);

function classifyModel(id: string): ProviderCategory[] {
  const s = id.toLowerCase();
  if (/tts|cosyvoice|fish|speech(?!-to-text)/.test(s)) return ['speech'];
  if (/whisper|transcribe|speech-to-text|stt/.test(s)) return ['audio'];
  if (/text-to-image|wan.*(?:[-/]image|t2i)|jimeng.*image/.test(s)) return ['image'];
  if (
    /sora|video|veo|kling|runway|seedance|hailuo|(?:^|[/-])wan(?:[-.\d]|$)|vidu|luma|pika|minimax/.test(
      s,
    )
  )
    return ['video'];
  if (
    /dall-e|gpt-image|flux|imagen|seedream|image|sdxl|sd3|midjourney|kolors|cogview|jimeng|nano-banana/.test(
      s,
    )
  )
    return ['image'];
  return [];
}

function assetToBlob(a: unknown, fallbackName = 'input.png'): { blob: Blob; filename: string } {
  if (a && typeof a === 'object') {
    const obj = a as { data?: Buffer | Uint8Array; abs?: string; mime?: string; rel?: string };
    const mime = obj.mime || 'application/octet-stream';
    if (obj.data) {
      return {
        blob: new Blob([Buffer.from(obj.data)], { type: mime }),
        filename: obj.rel || fallbackName,
      };
    }
    if (obj.abs && fs.existsSync(obj.abs)) {
      return {
        blob: new Blob([fs.readFileSync(obj.abs)], { type: mime }),
        filename: obj.rel || fallbackName,
      };
    }
  }
  const u = assetUrl(a);
  const m = /^data:([^;,]+);base64,(.*)$/is.exec(u);
  if (m) {
    const mime = m[1].toLowerCase();
    const ext = MIME_EXT[mime] || '.bin';
    return {
      blob: new Blob([Buffer.from(m[2], 'base64')], { type: mime }),
      filename: `asset${ext}`,
    };
  }
  throw err(400, 'OpenAI 兼容接口的 multipart 上传需要本地文件或 data URI');
}

function rulesFor(operation: string, mode: string): ParameterRule[] {
  if (operation === 'generate_image') {
    const rules: ParameterRule[] = [
      {
        key: 'size',
        label: '输出尺寸',
        type: 'string',
        description: '尺寸，如 1024x1024、1536x1024',
        order: 1,
      },
      {
        key: 'n',
        label: '生成数量',
        type: 'integer',
        min: 1,
        max: 10,
        description: '生成数量',
        order: 2,
      },
      {
        key: 'reference_asset_ids',
        label: '参考图列表',
        type: 'array',
        maxItems: 16,
        description: '参考图 / 编辑图列表',
        order: 3,
      },
    ];
    if (mode !== 'i2i') {
      rules.push(
        {
          key: 'negative_prompt',
          label: '反向提示词',
          type: 'string',
          description: '反向提示词（兼容透传）',
          order: 4,
        },
        {
          key: 'seed',
          label: '随机种子',
          type: 'integer',
          description: '随机种子（部分兼容站支持）',
          order: 5,
        },
      );
    }
    return rules;
  }
  if (operation === 'generate_video') {
    return [
      {
        key: 'size',
        label: '输出尺寸',
        type: 'string',
        description: '分辨率尺寸，如 1280x720',
        order: 1,
      },
      {
        key: 'aspect_ratio',
        label: '画幅比例',
        type: 'string',
        description: '画幅，如 16:9',
        order: 2,
      },
      {
        key: 'duration_seconds',
        label: '时长（秒）',
        type: 'number',
        min: 1,
        max: 60,
        description: '时长（秒）',
        order: 3,
      },
      {
        key: 'first_frame_asset_id',
        label: '首帧图',
        type: 'string',
        description: '首帧图',
        order: 4,
      },
      {
        key: 'reference_asset_ids',
        label: '参考图列表',
        type: 'array',
        maxItems: 1,
        description: '参考图',
        order: 5,
      },
    ];
  }
  if (operation === 'generate_speech') {
    return [
      {
        key: 'format',
        label: '输出格式',
        type: 'string',
        enum: ['mp3', 'opus', 'aac', 'flac', 'wav', 'pcm'],
        description: '音频编码格式',
        order: 1,
      },
      {
        key: 'speed',
        label: '语速',
        type: 'number',
        min: 0.25,
        max: 4,
        description: '语速倍率（0.25–4）',
        order: 2,
      },
    ];
  }
  return [];
}

function buildSchema(operation: string, model?: string, mode?: string): ResolvedOperationSchema {
  const m =
    mode ||
    (operation === 'generate_image' ? 't2i' : operation === 'generate_video' ? 't2v' : 'tts');
  const rules = rulesFor(operation, m);
  const category: ProviderCategory =
    operation === 'generate_video'
      ? 'video'
      : operation === 'generate_speech'
        ? 'speech'
        : operation === 'transcribe_audio'
          ? 'audio'
          : 'image';
  return {
    operation,
    category,
    ...(model ? { model } : {}),
    mode: operation === 'generate_speech' && m !== 'voice_clone' ? 'tts' : m,
    ...(operation === 'generate_speech' ? { supportsManagedVoice: true } : {}),
    coreFields: rules.map((r) => r.key),
    parametersSchema: rulesToJsonSchema(rules),
    rules,
    assetTransport: openaiCompatibleDriver.assetTransport,
  };
}

export const openaiCompatibleDriver: ProtocolDriver = {
  id: 'openai-compatible',
  label: 'OpenAI 兼容网关',
  description:
    '标准 OpenAI / New API / One API 兼容网关：支持生图、视频生成、语音合成、语音转写与模型列表拉取。',
  ownsParameterPolicy: true,
  supportsManagedVoice: true,
  fields: [
    privateHttpField,
    localKeyField,
    {
      key: 'voiceCloneProtocol',
      label: '零样本克隆协议',
      optional: true,
      default: 'references',
      options: CLONE_PROTOCOLS.map((value) => ({ value, label: value })),
    },
    {
      key: 'voiceCloneEncoding',
      label: '参考音频编码',
      optional: true,
      default: 'data-uri',
      options: CLONE_ENCODINGS.map((value) => ({ value, label: value })),
    },
    {
      key: 'base',
      label: '接口地址',
      default: DEFAULT_BASE,
      placeholder: 'https://api.openai.com/v1 或兼容网关地址',
    },
    {
      key: 'organization',
      label: 'Organization ID',
      optional: true,
      placeholder: '可选 OpenAI-Organization',
    },
    {
      key: 'customHeaders',
      label: '自定义请求头（JSON）',
      optional: true,
      placeholder: '可选，如 {"X-Proxy-Tag":"vw"}',
    },
  ],
  modes: {
    generate_image: ['t2i', 'i2i'],
    generate_video: ['t2v', 'i2v'],
    generate_speech: ['tts', 'voice_clone'],
    transcribe_audio: ['stt'],
  },
  models: {
    image: [
      { id: 'gpt-image-1', label: 'GPT Image 1' },
      { id: 'dall-e-3', label: 'DALL·E 3' },
    ],
    video: [{ id: 'sora-2', label: 'Sora 2' }],
    speech: [
      { id: 'gpt-4o-mini-tts', label: 'GPT-4o Mini TTS' },
      { id: 'tts-1', label: 'TTS 1' },
    ],
    audio: [{ id: 'whisper-1', label: 'Whisper 1' }],
  },
  supports: {
    generate_image: ['prompt', 'negative_prompt', 'reference_asset_ids', 'size', 'n', 'seed'],
    generate_video: [
      'prompt',
      'first_frame_asset_id',
      'reference_asset_ids',
      'duration_seconds',
      'aspect_ratio',
      'size',
    ],
    generate_speech: ['text', 'voice', 'speed', 'format'],
  },
  extras: [
    {
      name: 'transcribe_audio',
      category: 'audio',
      description: '语音转写（返回正文与词级时间戳）',
      job: false,
      supportsInlineAudio: true,
      inputSchema: {
        type: 'object',
        properties: {
          audio_base64: { type: 'string', description: 'Base64 音频内容' },
          language: { type: 'string', description: '可选语言代码，如 zh / en' },
        },
      },
    },
  ],
  assetTransport: {
    mode: 'inline-only',
    maxInlineBytes: 20 * 1024 * 1024,
    acceptedFormats: ['data-uri', 'url'],
  },
  optionsDoc: {
    image:
      '透传到 /images/generations 或 /images/edits：quality、background、style、response_format、moderation。',
    video: '透传到 /videos：seconds、size、input_reference。',
    speech: '透传到 /audio/speech：voice、instructions、response_format、speed。',
    audio: '透传到 /audio/transcriptions：language、prompt、temperature。',
  },

  normalize(p: ProviderConfig): ProviderConfig {
    const base = checkHttpBase(p.base || DEFAULT_BASE, {
      allowPrivateHttp: p.allowPrivateHttp === true,
    });
    if (p.customHeaders !== undefined && p.customHeaders !== '') {
      parseCustomHeaders(p.customHeaders);
    }
    const { voiceCloneProtocol = 'references', voiceCloneEncoding = 'data-uri' } = p;
    if (typeof voiceCloneProtocol !== 'string' || !CLONE_PROTOCOLS.includes(voiceCloneProtocol)) {
      throw err(400, `voiceCloneProtocol 必须是 ${CLONE_PROTOCOLS.join(' / ')}`);
    }
    if (typeof voiceCloneEncoding !== 'string' || !CLONE_ENCODINGS.includes(voiceCloneEncoding)) {
      throw err(400, `voiceCloneEncoding 必须是 ${CLONE_ENCODINGS.join(' / ')}`);
    }
    return { ...p, base, voiceCloneProtocol, voiceCloneEncoding };
  },

  resolveVoice,

  resolveSchema(_io, query) {
    return buildSchema(query.operation, query.model, query.mode);
  },

  async listModels(io) {
    try {
      const j = await io.http<{ data?: Array<{ id?: string; owned_by?: string }> }>(
        `${baseOf(io)}/models`,
        { headers: authHeaders(io), timeout: 15000 },
      );
      const models: ProviderModels = {};
      const seen = new Set<string>();
      for (const m of Array.isArray(j?.data) ? j.data : []) {
        const id = String(m?.id || '').trim();
        if (!id) continue;
        for (const cat of classifyModel(id)) {
          if (seen.has(`${cat}:${id}`)) continue;
          seen.add(`${cat}:${id}`);
          (models[cat] ||= []).push({
            id,
            ...(m.owned_by ? { note: `owned_by ${m.owned_by}` } : {}),
          });
        }
      }
      if (!Object.keys(models).length) {
        return {
          models: {},
          source: 'builtin',
          note: '/models 未返回可识别的多模态模型，保留内置清单',
        };
      }
      return { models, source: 'api', note: '已从 /models 同步可用模型' };
    } catch (e: unknown) {
      return {
        models: {},
        source: 'builtin',
        note: `读取 /models 失败，使用内置清单：${errorMessage(e)}`,
      };
    }
  },

  async probe(io) {
    const t = Date.now();
    const j = await io.http<{ data?: unknown[] }>(`${baseOf(io)}/models`, {
      headers: authHeaders(io),
      timeout: 15000,
    });
    if (!Array.isArray(j?.data)) throw err(502, '/models 未返回有效的 data 模型列表');
    const count = j.data.length;
    return {
      ms: Date.now() - t,
      note: `连接正常（/models 返回 ${count} 个模型）`,
    };
  },

  async submit(io, { tool, args, model }): Promise<ProviderSubmitResult> {
    const {
      model: _model,
      input: _input,
      ...opts
    } = resolveProviderOptions('openai-compatible', args);
    if (tool === 'generate_image' || tool === 'generate_video') delete opts.prompt;
    const strict = Boolean(args.strictParameters);
    const mode = inferGenerationMode(tool, {
      first_frame_asset_id: args.first_frame_asset_id,
      last_frame_asset_id: args.last_frame_asset_id,
      reference_asset_ids: args.reference_asset_ids,
      voice: args.voice,
    });
    const rules = rulesFor(tool, mode);

    if (tool === 'generate_image') {
      const prompt = String(args.prompt || '').trim();
      if (!prompt) throw err(400, '缺少 prompt');
      const policy = applyParameterPolicy({
        rules,
        coreArgs: args as Record<string, unknown>,
        strictParameters: strict,
      });
      const warnings: ProviderWarning[] = [...policy.warnings];
      const refs = Array.isArray(policy.applied.reference_asset_ids)
        ? policy.applied.reference_asset_ids
        : [];
      const mdl = model || 'gpt-image-1';
      let j: {
        data?: Array<{ url?: string; b64_json?: string; revised_prompt?: string }>;
      };

      if (refs.length) {
        const fd = new FormData();
        fd.append('model', mdl);
        fd.append('prompt', prompt);
        if (policy.applied.size) fd.append('size', String(policy.applied.size));
        if (policy.applied.n !== undefined) fd.append('n', String(policy.applied.n));
        for (const [k, v] of Object.entries(opts)) {
          if (v !== undefined && v !== null) fd.append(k, String(v));
        }
        for (let i = 0; i < refs.length; i++) {
          const { blob, filename } = assetToBlob(refs[i], `ref-${i}.png`);
          fd.append(refs.length > 1 ? 'image[]' : 'image', blob, filename);
        }
        j = await io.http(`${baseOf(io)}/images/edits`, {
          method: 'POST',
          headers: authHeaders(io),
          body: fd,
          timeout: 120000,
        });
      } else {
        const body: Record<string, unknown> = {
          ...opts,
          model: mdl,
          prompt,
          ...(policy.applied.size ? { size: policy.applied.size } : {}),
          ...(policy.applied.n !== undefined ? { n: policy.applied.n } : {}),
          ...(policy.applied.seed !== undefined ? { seed: policy.applied.seed } : {}),
          ...(policy.applied.negative_prompt
            ? { negative_prompt: policy.applied.negative_prompt }
            : {}),
        };
        j = await io.http(`${baseOf(io)}/images/generations`, {
          method: 'POST',
          headers: authHeaders(io),
          json: body,
          timeout: 120000,
        });
      }

      const artifacts: ProviderArtifact[] = [];
      for (const item of Array.isArray(j?.data) ? j.data : []) {
        if (item?.url) {
          const ext = extOfUrl(item.url) || '.png';
          artifacts.push({ kind: 'image', url: item.url, ext, mime: 'image/png' });
        } else if (item?.b64_json) {
          artifacts.push(decodeBase64Artifact(item.b64_json, 'image', 'image/png'));
        }
      }
      if (!artifacts.length) {
        throw err(502, 'OpenAI 兼容接口出图未返回图像数据', {
          ambiguous: true,
          phase: 'response',
          body: j,
        });
      }
      return {
        state: 'succeeded',
        artifacts,
        ...(warnings.length ? { warnings } : {}),
        info: { model: mdl, mode, count: artifacts.length },
      };
    }

    if (tool === 'generate_video') {
      const prompt = String(args.prompt || '').trim();
      if (!prompt) throw err(400, '缺少 prompt');
      const policy = applyParameterPolicy({
        rules,
        coreArgs: args as Record<string, unknown>,
        strictParameters: false,
      });
      const warnings: ProviderWarning[] = [...policy.warnings];
      const first = policy.applied.first_frame_asset_id;
      const refs = Array.isArray(policy.applied.reference_asset_ids)
        ? policy.applied.reference_asset_ids
        : [];
      if (first && refs.length) {
        warnings.push({
          code: 'unsupported',
          field: 'reference_asset_ids',
          requested: args.reference_asset_ids,
          detail:
            'OpenAI 兼容视频接口仅支持单个 input_reference，已使用 first_frame_asset_id 并忽略 reference_asset_ids',
        });
      }
      if (strict) {
        const blocking = warnings.filter(
          (w) => w.code === 'unsupported' || w.code === 'mapped' || w.code === 'clamped',
        );
        if (blocking.length) {
          throw err(
            400,
            `严格参数校验未通过：${blocking.map((w) => w.detail || `${w.field} (${w.code})`).join('；')}`,
            {
              code: 'UNSUPPORTED_PARAMETERS',
              warnings,
              retryableOnFallback: true,
            },
          );
        }
      }
      const mdl = model || 'sora-2';
      const body: Record<string, unknown> = {
        ...opts,
        model: mdl,
        prompt,
        ...(policy.applied.size ? { size: policy.applied.size } : {}),
        ...(policy.applied.aspect_ratio ? { aspect_ratio: policy.applied.aspect_ratio } : {}),
        ...(policy.applied.duration_seconds !== undefined
          ? { seconds: String(policy.applied.duration_seconds) }
          : {}),
      };
      if (first) body.input_reference = assetUrl(first);
      else if (refs.length) body.input_reference = assetUrl(refs[0]);

      const j = await io.http<{ id?: string; status?: string } & Record<string, unknown>>(
        `${baseOf(io)}/videos`,
        {
          method: 'POST',
          headers: authHeaders(io),
          json: body,
          timeout: 60000,
        },
      );
      if (!j?.id) {
        throw err(502, 'OpenAI 兼容视频接口未返回任务 ID', {
          ambiguous: true,
          phase: 'response',
          body: j,
        });
      }
      return {
        id: j.id,
        handle: j.id,
        state: normalizeProviderJobState(j.status || 'queued'),
        ...(warnings.length ? { warnings } : {}),
        info: { model: mdl, id: j.id, status: j.status },
      };
    }

    if (tool === 'generate_speech') {
      validateNoRawVoiceBypass(args, 'openai-compatible');
      const text = String(args.text || '').trim();
      if (!text) throw err(400, '缺少 text');
      const policy = applyParameterPolicy({
        rules,
        coreArgs: args as Record<string, unknown>,
        strictParameters: strict,
      });
      const mdl = model || 'gpt-4o-mini-tts';
      const format = String(policy.applied.format || opts.response_format || 'mp3').toLowerCase();
      const { voice: preset, ...speechOptions } = opts;
      const body: Record<string, unknown> = {
        ...speechOptions,
        model: mdl,
        input: text,
        response_format: format,
        ...(policy.applied.speed !== undefined ? { speed: policy.applied.speed } : {}),
      };
      if (args.voice !== undefined) {
        const { audio, transcript } = await resolveVoice(io, args.voice);
        switch (io.p.voiceCloneProtocol) {
          case undefined:
          case 'references':
            body.references = [{ audio, text: transcript }];
            break;
          case 'reference_audio':
            body.reference_audio = audio;
            body.reference_text = transcript;
            break;
          case 'prompt_audio':
            body.prompt_audio = audio;
            body.prompt_text = transcript;
            break;
          default:
            throw err(400, '不支持的 voiceCloneProtocol');
        }
      } else if (typeof preset === 'string') {
        body.voice = preset;
      }
      const res = await io.http(`${baseOf(io)}/audio/speech`, {
        method: 'POST',
        headers: authHeaders(io),
        json: body,
        raw: true,
        timeout: 120000,
      });
      const buf = await readResponseBytes(res);
      if (!buf.length) {
        throw err(502, 'OpenAI 兼容语音接口返回空音频', { ambiguous: true, phase: 'response' });
      }
      const ext = format === 'opus' ? '.opus' : format === 'aac' ? '.aac' : `.${format}`;
      const mime =
        res.headers.get('content-type')?.split(';')[0].trim() ||
        (format === 'wav' ? 'audio/wav' : 'audio/mpeg');
      return {
        state: 'succeeded',
        artifacts: [{ kind: 'audio', mime, ext, data: buf }],
        ...(policy.warnings.length ? { warnings: policy.warnings } : {}),
        info: { model: mdl, format },
      };
    }

    if (tool === 'transcribe_audio') {
      const mdl = model || 'whisper-1';
      const fd = new FormData();
      fd.append('model', mdl);
      fd.append('response_format', 'verbose_json');
      fd.append('timestamp_granularities[]', 'word');
      if (typeof args.audio_base64 === 'string' && args.audio_base64) {
        const buf = Buffer.from(args.audio_base64, 'base64');
        fd.append('file', new Blob([buf], { type: 'audio/wav' }), 'audio.wav');
      } else if (Array.isArray(args.assets) && args.assets.length) {
        const { blob, filename } = assetToBlob(args.assets[0], 'audio.wav');
        fd.append('file', blob, filename);
      } else if (typeof args.audio === 'string' && args.audio) {
        const buf = Buffer.from(args.audio, 'base64');
        fd.append('file', new Blob([buf], { type: 'audio/wav' }), 'audio.wav');
      } else {
        throw err(400, 'transcribe_audio 需要音频输入');
      }
      if (typeof args.language === 'string' && args.language) fd.append('language', args.language);
      for (const [k, v] of Object.entries(opts)) {
        if (v !== undefined && v !== null) fd.append(k, String(v));
      }
      const j = await io.http<{
        text?: string;
        words?: Array<{ word?: string; text?: string; start?: number; end?: number }>;
      }>(`${baseOf(io)}/audio/transcriptions`, {
        method: 'POST',
        headers: authHeaders(io),
        body: fd,
        timeout: 120000,
      });
      const words = Array.isArray(j?.words)
        ? j.words
            .filter((w) => typeof (w.word ?? w.text) === 'string')
            .map((w) => ({
              text: String(w.word ?? w.text),
              start: Number(w.start ?? 0),
              end: Number(w.end ?? 0),
            }))
        : undefined;
      return {
        state: 'succeeded',
        info: {
          text: String(j?.text ?? ''),
          ...(words ? { words } : {}),
        },
      };
    }

    throw err(400, `OpenAI 兼容驱动不支持操作：${tool}`);
  },

  async poll(io, { handle }): Promise<ProviderPollResult> {
    if (!handle) throw err(400, '缺少任务句柄');
    const j = await io.http<{
      id?: string;
      status?: string;
      progress?: number;
      error?: { message?: string } | string;
      url?: string;
    }>(`${baseOf(io)}/videos/${encodeURIComponent(handle)}`, {
      headers: authHeaders(io),
      timeout: 60000,
    });
    const raw = String(j?.status || '').toLowerCase();
    const state = raw === 'completed' ? 'succeeded' : normalizeProviderJobState(raw || 'unknown');
    const errObj = asObject(j?.error);
    const errorMsg =
      typeof j?.error === 'string'
        ? j.error
        : typeof errObj.message === 'string'
          ? errObj.message
          : undefined;
    if (state === 'succeeded') {
      const artifact: ProviderArtifact = j?.url
        ? { kind: 'video', url: j.url, mime: 'video/mp4', ext: '.mp4' }
        : { kind: 'video', remoteId: handle, mime: 'video/mp4', ext: '.mp4' };
      return {
        state: 'succeeded',
        artifacts: [artifact],
        info: { id: j?.id || handle, status: j?.status },
      };
    }
    return {
      state,
      ...(typeof j?.progress === 'number' ? { progress: j.progress } : {}),
      ...(errorMsg ? { error: errorMsg } : {}),
      info: { id: j?.id || handle, status: j?.status },
    };
  },

  async cancel(io, { handle }) {
    if (!handle) throw err(400, '缺少任务句柄');
    return io.http(`${baseOf(io)}/videos/${encodeURIComponent(handle)}`, {
      method: 'DELETE',
      headers: authHeaders(io),
      timeout: 30000,
    });
  },

  async artifactContent(io, { id }) {
    return io.http(`${baseOf(io)}/videos/${encodeURIComponent(id)}/content`, {
      headers: authHeaders(io),
      raw: true,
      timeout: 600000,
    });
  },

  async extra(io, { name, args, model }) {
    if (name === 'transcribe_audio') {
      const res = await openaiCompatibleDriver.submit(io, {
        tool: 'transcribe_audio',
        args,
        model,
      });
      return res.info || {};
    }
    throw err(400, `未知工具：${name}`);
  },
};

void assetKind;
