import fs from 'node:fs';
import path from 'node:path';
import {
  MIME_EXT,
  asObject,
  assetUrl,
  checkHttpBase,
  err,
  errorMessage,
  errorStatus,
  extOfUrl,
  privateHttpField,
  stripTrailingSlash,
} from '../shared/http.ts';
import { openApiToParameterRules, prepareAssetForDriver } from '../shared/assets.ts';
import {
  applyParameterPolicy,
  resolveProviderOptions,
  rulesToJsonSchema,
  supportsToParameterRules,
} from '../shared/parameters.ts';
import {
  applySchemaVoice,
  resolveVoiceWithStrategy,
  validateNoRawVoiceBypass,
  VOICE_AUDIO_FIELDS,
} from '../shared/voice.ts';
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
  UploadedAssetInfo,
} from '../shared/types.ts';

const DEFAULT_QUEUE_BASE = 'https://queue.fal.run';
const DEFAULT_API_BASE = 'https://api.fal.ai/v1';
const DEFAULT_OPENAPI_BASE = 'https://fal.ai/api/openapi/queue/openapi.json';
const DEFAULT_STORAGE_BASE = 'https://rest.alpha.fal.ai';

const schemaCache = new Map<string, { at: number; schema: ResolvedOperationSchema }>();
const uploadCache = new Map<
  string,
  { remote: string; remoteId?: string; expiresAt?: number; mtimeMs: number; sha256: string }
>();
const SCHEMA_TTL = 10 * 60 * 1000;

const falAuth = (io: ProviderIO) => ({ Authorization: `Key ${io.key}` });
const queueBaseOf = (io: ProviderIO) => stripTrailingSlash(io.p.queueBase || DEFAULT_QUEUE_BASE);
const apiBaseOf = (io: ProviderIO) => stripTrailingSlash(io.p.apiBase || DEFAULT_API_BASE);
const openApiBaseOf = (io: ProviderIO) =>
  stripTrailingSlash(io.p.openApiBase || DEFAULT_OPENAPI_BASE);
const storageBaseOf = (io: ProviderIO) =>
  stripTrailingSlash(io.p.storageBase || DEFAULT_STORAGE_BASE);

function sanitizeEndpointId(endpointId: unknown): string {
  const s = String(endpointId || '')
    .trim()
    .replace(/^\/+|\/+$/g, '');
  if (!s || /^https?:/i.test(s) || s.includes('..') || !/^[a-zA-Z0-9_./-]+$/.test(s)) {
    throw err(400, `fal endpoint_id 不合法：${String(endpointId)}`);
  }
  return s;
}

function splitHandle(handle: string): { endpointId: string; requestId: string } {
  const idx = handle.indexOf('::');
  if (idx <= 0) throw err(400, `fal 任务句柄格式无效：${handle}`);
  const endpointId = sanitizeEndpointId(handle.slice(0, idx));
  const requestId = handle.slice(idx + 2);
  if (
    !requestId ||
    requestId === '.' ||
    requestId === '..' ||
    !/^[A-Za-z0-9._-]+$/.test(requestId)
  ) {
    throw err(400, `fal request_id 不合法：${requestId}`);
  }
  return { endpointId, requestId };
}

function classifyCategory(rawCategory: string): ProviderCategory | null {
  const c = rawCategory.toLowerCase();
  if (c.includes('video')) return 'video';
  if (c.includes('image')) return 'image';
  if (c.includes('speech') || c.includes('tts')) return 'speech';
  if (c.includes('audio') || c.includes('music')) return 'audio';
  return null;
}

async function uploadToFalStorage(
  io: ProviderIO,
  input: { kind: string; abs?: string; data?: Buffer | Uint8Array; mime: string; rel?: string },
): Promise<UploadedAssetInfo> {
  const bytes = input.data
    ? Buffer.from(input.data)
    : input.abs && fs.existsSync(input.abs)
      ? fs.readFileSync(input.abs)
      : null;
  if (!bytes) throw err(400, 'fal.storage 上传缺少二进制内容');
  const ext = MIME_EXT[input.mime] || '.bin';
  const fileName = input.rel ? path.basename(input.rel) : `asset${ext}`;
  const initRes = await io.http<{ upload_url?: string; file_url?: string }>(
    `${storageBaseOf(io)}/storage/upload/initiate?storage_type=fal-cdn-v3`,
    {
      method: 'POST',
      headers: falAuth(io),
      preflight: true,
      json: { file_name: fileName, content_type: input.mime },
      timeout: 30000,
    },
  );
  if (!initRes?.upload_url || !initRes?.file_url) {
    throw err(502, 'fal.storage initiate 未返回 upload_url 或 file_url');
  }
  const uploaded = await io.http(initRes.upload_url, {
    transferPolicy: {
      providerBases: [io.p.storageBase, io.p.base, io.p.queueBase, io.p.apiBase],
      allowPrivateHttp: io.p.allowPrivateHttp === true || process.env.VW_ALLOW_PRIVATE_HTTP === '1',
    },
    method: 'PUT',
    headers: { 'Content-Type': input.mime },
    preflight: true,
    body: bytes,
    raw: true,
    timeout: 120000,
  });
  await uploaded?.body?.cancel();
  return { remote: initRes.file_url };
}

async function resolveFalSchema(
  io: ProviderIO,
  operation: string,
  model?: string,
  mode?: string,
): Promise<ResolvedOperationSchema | null> {
  if (!model) return null;
  const endpointId = sanitizeEndpointId(model);
  const ck = `${queueBaseOf(io)}:${openApiBaseOf(io)}:${endpointId}:${operation}:${mode || ''}`;
  const hit = schemaCache.get(ck);
  if (hit && Date.now() - hit.at < SCHEMA_TTL) return hit.schema;

  const doc = await io.http<Record<string, unknown>>(
    `${openApiBaseOf(io)}?endpoint_id=${encodeURIComponent(endpointId)}`,
    { headers: falAuth(io), timeout: 15000, preflight: true },
  );
  const schemas = asObject(asObject(doc.components).schemas);
  const inputSchema = schemas.Input || schemas.input || Object.values(schemas)[0];
  if (!inputSchema) return null;

  const { rules } = openApiToParameterRules(doc, inputSchema);
  const category: ProviderCategory =
    operation === 'generate_video' ? 'video' : operation === 'generate_speech' ? 'speech' : 'image';
  const resolved: ResolvedOperationSchema = {
    operation,
    category,
    model: endpointId,
    mode: mode || 'default',
    coreFields: rules.map((r) => r.key),
    parametersSchema: rulesToJsonSchema(rules),
    rules,
    supportsManagedVoice:
      operation === 'generate_speech' && rules.some((r) => VOICE_AUDIO_FIELDS.includes(r.key)),
    assetTransport: falDriver.assetTransport,
  };
  schemaCache.set(ck, { at: Date.now(), schema: resolved });
  return resolved;
}

function extractFalArtifacts(payload: Record<string, unknown>): ProviderArtifact[] {
  const out: ProviderArtifact[] = [];
  if (Array.isArray(payload.images)) {
    for (const img of payload.images) {
      const rec = asObject(img);
      const url = typeof rec.url === 'string' ? rec.url : typeof img === 'string' ? img : '';
      if (url) {
        out.push({
          kind: 'image',
          url,
          mime: typeof rec.content_type === 'string' ? rec.content_type : 'image/png',
          ext: extOfUrl(url) || '.png',
        });
      }
    }
  }
  const singleImg = asObject(payload.image);
  if (typeof singleImg.url === 'string' && singleImg.url) {
    out.push({
      kind: 'image',
      url: singleImg.url,
      mime: typeof singleImg.content_type === 'string' ? singleImg.content_type : 'image/png',
      ext: extOfUrl(singleImg.url) || '.png',
    });
  }
  const video = asObject(payload.video);
  if (typeof video.url === 'string' && video.url) {
    out.push({
      kind: 'video',
      url: video.url,
      mime: typeof video.content_type === 'string' ? video.content_type : 'video/mp4',
      ext: extOfUrl(video.url) || '.mp4',
    });
  }
  const audio = asObject(payload.audio);
  if (typeof audio.url === 'string' && audio.url) {
    out.push({
      kind: 'audio',
      url: audio.url,
      mime: typeof audio.content_type === 'string' ? audio.content_type : 'audio/mpeg',
      ext: extOfUrl(audio.url) || '.mp3',
    });
  }
  return out;
}

export const falDriver: ProtocolDriver = {
  id: 'fal',
  label: 'fal.ai',
  description:
    'fal.ai 队列推理平台：支持 OpenAPI 3.x 动态参数自省、fal.storage 分级上传、Queue 排队与取消。',
  supportsManagedVoice: true,
  ownsParameterPolicy: true,
  fields: [
    { key: 'queueBase', label: '队列地址', default: DEFAULT_QUEUE_BASE },
    { key: 'apiBase', label: '目录接口地址', default: DEFAULT_API_BASE },
    {
      key: 'openApiBase',
      label: 'OpenAPI 自省地址',
      optional: true,
      default: DEFAULT_OPENAPI_BASE,
    },
    privateHttpField,
    { key: 'storageBase', label: '存储上传地址', optional: true, default: DEFAULT_STORAGE_BASE },
  ],
  modes: {
    generate_image: ['t2i', 'i2i'],
    generate_video: ['t2v', 'i2v', 'kf2v'],
    generate_speech: ['tts', 'voice_clone'],
  },
  models: {
    image: [{ id: 'fal-ai/flux/dev', label: 'FLUX.1 Dev' }],
    video: [{ id: 'fal-ai/kling-video/v2/master/text-to-video', label: 'Kling v2 Master' }],
    speech: [{ id: 'fal-ai/f5-tts', label: 'F5 TTS' }],
  },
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
    generate_speech: ['text', 'voice', 'speed'],
  },
  assetTransport: {
    mode: 'hybrid',
    maxInlineBytes: 256 * 1024,
    maxUploadBytes: 100 * 1024 * 1024,
    acceptedFormats: ['data-uri', 'url'],
  },

  normalize(p: ProviderConfig): ProviderConfig {
    const policy = { allowPrivateHttp: p.allowPrivateHttp === true };
    return {
      ...p,
      queueBase: checkHttpBase(p.queueBase || DEFAULT_QUEUE_BASE, policy),
      apiBase: checkHttpBase(p.apiBase || DEFAULT_API_BASE, policy),
      ...(p.openApiBase ? { openApiBase: checkHttpBase(p.openApiBase, policy) } : {}),
      ...(p.storageBase ? { storageBase: checkHttpBase(p.storageBase, policy) } : {}),
    };
  },

  uploadAsset: uploadToFalStorage,

  resolveSchema: (io, query) => resolveFalSchema(io, query.operation, query.model, query.mode),

  async resolveVoice(io, voice) {
    return resolveVoiceWithStrategy(io, voice, async (sample, identity) => {
      const cached = sample.cached(identity);
      if (cached && /^https?:\/\//i.test(cached)) return cached;
      const prepared = await prepareAssetForDriver({
        io,
        asset: {
          id: sample.id,
          data: Buffer.from(sample.base64(), 'base64'),
          mime: sample.mime,
          kind: 'audio',
        },
        transport: falDriver.assetTransport!,
        uploadFn: uploadToFalStorage,
        cache: uploadCache,
        cachePrefix: 'fal',
      });
      const remote = prepared.remote || `data:${sample.mime};base64,${sample.base64()}`;
      if (/^https?:\/\//i.test(remote)) sample.cached(identity, remote);
      return remote;
    });
  },

  async listModels(io) {
    try {
      const j = await io.http<{
        models?: Array<{
          endpoint_id?: string;
          metadata?: { display_name?: string; category?: string; description?: string };
        }>;
      }>(`${apiBaseOf(io)}/models?limit=100`, { headers: falAuth(io), timeout: 15000 });
      const models: ProviderModels = {};
      for (const m of Array.isArray(j?.models) ? j.models : []) {
        const id = String(m?.endpoint_id || '').trim();
        if (!id) continue;
        const cat = classifyCategory(String(m?.metadata?.category || ''));
        if (!cat) continue;
        (models[cat] ||= []).push({
          id,
          ...(m.metadata?.display_name ? { label: m.metadata.display_name } : {}),
          ...(m.metadata?.description ? { note: m.metadata.description.slice(0, 120) } : {}),
        });
      }
      if (!Object.keys(models).length) {
        return { models: {}, source: 'builtin', note: 'fal /models 未返回媒体模型，使用内置清单' };
      }
      return { models, source: 'api', note: '已从 fal.ai /v1/models 同步端点清单' };
    } catch (e: unknown) {
      return {
        models: {},
        source: 'builtin',
        note: `读取 fal.ai 模型清单失败，使用内置清单：${errorMessage(e)}`,
      };
    }
  },

  async probe(io) {
    const t = Date.now();
    await io.http(`${apiBaseOf(io)}/models?limit=1`, { headers: falAuth(io), timeout: 15000 });
    return { ms: Date.now() - t, note: 'fal.ai 连接正常（Key 鉴权通过）' };
  },

  async submit(io, { tool, args, model }): Promise<ProviderSubmitResult> {
    if (tool === 'generate_speech') validateNoRawVoiceBypass(args, 'fal');
    const endpointId = sanitizeEndpointId(
      model ||
        (tool === 'generate_video'
          ? falDriver.models?.video?.[0]?.id
          : tool === 'generate_speech'
            ? falDriver.models?.speech?.[0]?.id
            : falDriver.models?.image?.[0]?.id),
    );
    const opts = resolveProviderOptions('fal', args);
    const strict = Boolean(args.strictParameters);
    const schema = await resolveFalSchema(io, tool, endpointId).catch(() => null);
    const baseRules: ParameterRule[] = schema?.rules || [];
    const schemaKeys = new Set(baseRules.map((r) => r.key));
    const numImagesRule = baseRules.find((r) => r.key === 'num_images');
    const durationRule = baseRules.find((r) => r.key === 'duration');
    const imageSizeRule = baseRules.find((r) => r.key === 'image_size');
    const policy = schema
      ? applyParameterPolicy({
          rules: [
            ...baseRules,
            ...(schemaKeys.has('image_size') && !schemaKeys.has('size')
              ? [
                  {
                    key: 'size',
                    type: 'string' as const,
                    ...(imageSizeRule?.enum ? { enum: imageSizeRule.enum } : {}),
                  },
                ]
              : []),
            ...(schemaKeys.has('num_images') && !schemaKeys.has('n')
              ? [
                  {
                    key: 'n',
                    type: 'integer' as const,
                    ...(numImagesRule?.min !== undefined ? { min: numImagesRule.min } : {}),
                    ...(numImagesRule?.max !== undefined ? { max: numImagesRule.max } : {}),
                  },
                ]
              : []),
            ...(schemaKeys.has('duration') && !schemaKeys.has('duration_seconds')
              ? [
                  {
                    key: 'duration_seconds',
                    type: 'number' as const,
                    ...(durationRule?.min !== undefined ? { min: durationRule.min } : {}),
                    ...(durationRule?.max !== undefined ? { max: durationRule.max } : {}),
                  },
                ]
              : []),
            ...((schemaKeys.has('image_url') || schemaKeys.has('first_frame_image_url')) &&
            !schemaKeys.has('first_frame_asset_id')
              ? [{ key: 'first_frame_asset_id', type: 'string' as const }]
              : []),
            ...((schemaKeys.has('tail_image_url') || schemaKeys.has('last_frame_image_url')) &&
            !schemaKeys.has('last_frame_asset_id')
              ? [{ key: 'last_frame_asset_id', type: 'string' as const }]
              : []),
            ...((schemaKeys.has('image_urls') || schemaKeys.has('image_url')) &&
            !schemaKeys.has('reference_asset_ids')
              ? [
                  {
                    key: 'reference_asset_ids',
                    type: 'array' as const,
                    ...(!schemaKeys.has('image_urls') ? { maxItems: 1 } : {}),
                  },
                ]
              : []),
          ],
          coreArgs: args as Record<string, unknown>,
          strictParameters: false,
        })
      : applyParameterPolicy({
          rules: supportsToParameterRules(falDriver.supports?.[tool] || []).map((r) =>
            r.key === 'reference_asset_ids' ? { ...r, maxItems: 1 } : r,
          ),
          coreArgs: args as Record<string, unknown>,
          strictParameters: false,
        });

    const warnings: ProviderWarning[] = [...policy.warnings];
    const strictCheck = () => {
      if (!strict) return;
      const blocking = warnings.filter(
        (w) => w.code === 'unsupported' || w.code === 'mapped' || w.code === 'clamped',
      );
      if (blocking.length) {
        throw err(
          400,
          `严格参数校验未通过：${blocking.map((w) => w.detail || `${w.field} (${w.code})`).join('；')}`,
          { code: 'UNSUPPORTED_PARAMETERS', warnings, retryableOnFallback: true },
        );
      }
    };

    const body: Record<string, unknown> = { ...opts };
    if (tool === 'generate_image' || tool === 'generate_video') {
      const prompt = String(args.prompt || '').trim();
      if (!prompt) throw err(400, '缺少 prompt');
      const firstKey =
        schemaKeys.has('first_frame_image_url') && !schemaKeys.has('image_url')
          ? 'first_frame_image_url'
          : 'image_url';
      const lastKey =
        schemaKeys.has('last_frame_image_url') && !schemaKeys.has('tail_image_url')
          ? 'last_frame_image_url'
          : 'tail_image_url';
      const first = policy.applied.first_frame_asset_id;
      const refs = Array.isArray(policy.applied.reference_asset_ids)
        ? policy.applied.reference_asset_ids
        : [];
      if (first && refs.length && !schemaKeys.has('image_urls') && firstKey === 'image_url') {
        warnings.push({
          code: 'unsupported',
          field: 'reference_asset_ids',
          requested: args.reference_asset_ids,
          detail:
            'fal 模型仅支持单个 image_url 槽位，已使用 first_frame_asset_id 并忽略 reference_asset_ids',
        });
      }
      strictCheck();
      body.prompt = prompt;
      if (policy.applied.negative_prompt) body.negative_prompt = policy.applied.negative_prompt;
      if (policy.applied.aspect_ratio) body.aspect_ratio = policy.applied.aspect_ratio;
      if (policy.applied.size) body.image_size = policy.applied.size;
      if (policy.applied.n !== undefined) body.num_images = policy.applied.n;
      if (policy.applied.seed !== undefined) body.seed = policy.applied.seed;
      if (policy.applied.duration_seconds !== undefined)
        body.duration = String(policy.applied.duration_seconds);
      if (policy.applied.resolution) body.resolution = policy.applied.resolution;

      if (first) {
        body[firstKey] = assetUrl(first);
      }
      if (policy.applied.last_frame_asset_id) {
        body[lastKey] = assetUrl(policy.applied.last_frame_asset_id);
      }
      if (refs.length) {
        const urls = refs.map(assetUrl);
        if (schemaKeys.has('image_urls')) body.image_urls = urls;
        else if (!body.image_url) body.image_url = urls[0];
      }
    } else if (tool === 'generate_speech') {
      const text = String(args.text || '').trim();
      if (!text) throw err(400, '缺少 text');
      strictCheck();
      body[schemaKeys.has('gen_text') ? 'gen_text' : 'text'] = text;
      if (policy.applied.speed !== undefined && policy.applied.speed !== '') {
        body.speed = policy.applied.speed;
      }
      await applySchemaVoice(body, schemaKeys, args, falDriver, io, endpointId);
    } else {
      throw err(400, `fal.ai 不支持操作：${tool}`);
    }

    const j = await io.http<{ request_id?: string }>(`${queueBaseOf(io)}/${endpointId}`, {
      method: 'POST',
      headers: falAuth(io),
      json: body,
      timeout: 60000,
    });
    if (!j?.request_id) {
      throw err(502, 'fal.ai 队列提交未返回 request_id', {
        ambiguous: true,
        phase: 'response',
        body: j,
      });
    }
    return {
      id: j.request_id,
      handle: `${endpointId}::${j.request_id}`,
      state: 'queued',
      ...(warnings.length ? { warnings } : {}),
      info: { endpoint_id: endpointId, request_id: j.request_id },
    };
  },

  async poll(io, { handle }): Promise<ProviderPollResult> {
    const { endpointId, requestId } = splitHandle(handle);
    const qBase = queueBaseOf(io);
    const st = await io.http<{
      status?: string;
      queue_position?: number;
      logs?: unknown[];
      metrics?: Record<string, unknown>;
    }>(`${qBase}/${endpointId}/requests/${encodeURIComponent(requestId)}/status?logs=1`, {
      headers: falAuth(io),
      timeout: 60000,
    });
    const raw = String(st?.status || '').toUpperCase();
    if (raw === 'IN_QUEUE') {
      return { state: 'queued', info: { queue_position: st?.queue_position, logs: st?.logs } };
    }
    if (raw === 'IN_PROGRESS') {
      return { state: 'running', info: { logs: st?.logs, metrics: st?.metrics } };
    }
    if (raw === 'COMPLETED') {
      const res = await io.http<Record<string, unknown>>(
        `${qBase}/${endpointId}/requests/${encodeURIComponent(requestId)}`,
        { headers: falAuth(io), timeout: 60000 },
      );
      const payload = asObject(res.response ?? res);
      const artifacts = extractFalArtifacts(payload);
      if (!artifacts.length) {
        return { state: 'succeeded', artifacts: [], info: { ...payload, status: 'COMPLETED' } };
      }
      return {
        state: 'succeeded',
        artifacts,
        info: { endpoint_id: endpointId, metrics: st?.metrics },
      };
    }
    return { state: 'unknown', info: { status: st?.status } };
  },

  async cancel(io, { handle }) {
    const { endpointId, requestId } = splitHandle(handle);
    try {
      const response = await io.http(
        `${queueBaseOf(io)}/${endpointId}/requests/${encodeURIComponent(requestId)}/cancel`,
        { method: 'PUT', headers: falAuth(io), timeout: 30000 },
      );
      return response?.status === 'ALREADY_COMPLETED'
        ? { ...response, state: 'succeeded' }
        : response;
    } catch (e: unknown) {
      const bodyStatus = (e as { body?: { status?: unknown } })?.body?.status;
      if (
        errorStatus(e) === 400 &&
        (bodyStatus === 'ALREADY_COMPLETED' ||
          /ALREADY_COMPLETED|already\s+completed/i.test(errorMessage(e)))
      ) {
        return { state: 'succeeded', status: 'ALREADY_COMPLETED' };
      }
      throw e;
    }
  },
};
