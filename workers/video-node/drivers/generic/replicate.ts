import fs from 'node:fs';
import path from 'node:path';
import {
  MIME_EXT,
  asObject,
  assetUrl,
  bearerAuth,
  checkHttpBase,
  err,
  errorMessage,
  extOfUrl,
  stripTrailingSlash,
  toStringArray,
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

const DEFAULT_BASE = 'https://api.replicate.com/v1';

const schemaCache = new Map<string, { at: number; schema: ResolvedOperationSchema }>();
const uploadCache = new Map<
  string,
  { remote: string; remoteId?: string; expiresAt?: number; mtimeMs: number; sha256: string }
>();
const SCHEMA_TTL = 10 * 60 * 1000;

const baseOf = (io: ProviderIO) => stripTrailingSlash(io.p.base || DEFAULT_BASE);

function parseModelRef(raw: string): { owner: string; name: string; version?: string } {
  const s = raw.trim();
  const colonIdx = s.indexOf(':');
  const slug = colonIdx >= 0 ? s.slice(0, colonIdx) : s;
  const version = colonIdx >= 0 ? s.slice(colonIdx + 1).trim() : undefined;
  const [owner, name] = slug.split('/');
  if (!owner || !name)
    throw err(400, `Replicate 模型格式应为 owner/name 或 owner/name:version：${raw}`);
  return { owner, name, ...(version ? { version } : {}) };
}

async function uploadToReplicateFiles(
  io: ProviderIO,
  input: { kind: string; abs?: string; data?: Buffer | Uint8Array; mime: string; rel?: string },
): Promise<UploadedAssetInfo> {
  const bytes = input.data
    ? Buffer.from(input.data)
    : input.abs && fs.existsSync(input.abs)
      ? fs.readFileSync(input.abs)
      : null;
  if (!bytes) throw err(400, 'Replicate /files 上传缺少二进制内容');
  const ext = MIME_EXT[input.mime] || '.bin';
  const fileName = input.rel ? path.basename(input.rel) : `asset${ext}`;
  const fd = new FormData();
  fd.append('content', new Blob([bytes], { type: input.mime }), fileName);

  const r = await io.http<{
    id?: string;
    urls?: { get?: string };
    expires_at?: string;
  }>(`${baseOf(io)}/files`, {
    method: 'POST',
    headers: bearerAuth(io.key),
    body: fd,
    preflight: true,
    timeout: 120000,
  });
  if (!r?.urls?.get) throw err(502, 'Replicate /files 未返回 urls.get');
  const expiresAt = r.expires_at ? Date.parse(r.expires_at) : Date.now() + 23 * 3600 * 1000;
  return {
    remote: r.urls.get,
    remoteId: r.id,
    expiresAt: Number.isFinite(expiresAt) ? expiresAt : Date.now() + 23 * 3600 * 1000,
  };
}

async function resolveCogSchema(
  io: ProviderIO,
  operation: string,
  model?: string,
  mode?: string,
): Promise<ResolvedOperationSchema | null> {
  if (!model) return null;
  const parsed = parseModelRef(model);
  const ck = `${baseOf(io)}:${parsed.owner}/${parsed.name}:${parsed.version || 'latest'}:${operation}:${mode || ''}`;
  const hit = schemaCache.get(ck);
  if (hit && Date.now() - hit.at < SCHEMA_TTL) return hit.schema;

  const base = baseOf(io);
  let openApiDoc: Record<string, unknown> | undefined;
  if (parsed.version) {
    const ver = await io.http<{ openapi_schema?: Record<string, unknown> }>(
      `${base}/models/${encodeURIComponent(parsed.owner)}/${encodeURIComponent(parsed.name)}/versions/${encodeURIComponent(parsed.version)}`,
      { headers: bearerAuth(io.key), timeout: 15000, preflight: true },
    );
    openApiDoc = ver?.openapi_schema;
  } else {
    const mdl = await io.http<{ latest_version?: { openapi_schema?: Record<string, unknown> } }>(
      `${base}/models/${encodeURIComponent(parsed.owner)}/${encodeURIComponent(parsed.name)}`,
      { headers: bearerAuth(io.key), timeout: 15000, preflight: true },
    );
    openApiDoc = mdl?.latest_version?.openapi_schema;
  }
  if (!openApiDoc) return null;

  const schemas = asObject(asObject(openApiDoc.components).schemas);
  const inputSchema = schemas.Input;
  if (!inputSchema) return null;

  const { rules } = openApiToParameterRules(openApiDoc, inputSchema);
  const category: ProviderCategory =
    operation === 'generate_video' ? 'video' : operation === 'generate_speech' ? 'speech' : 'image';
  const resolved: ResolvedOperationSchema = {
    operation,
    category,
    model,
    mode: mode || 'default',
    coreFields: rules.map((r) => r.key),
    parametersSchema: rulesToJsonSchema(rules),
    rules,
    supportsManagedVoice:
      operation === 'generate_speech' && rules.some((r) => VOICE_AUDIO_FIELDS.includes(r.key)),
    assetTransport: replicateDriver.assetTransport,
  };
  schemaCache.set(ck, { at: Date.now(), schema: resolved });
  return resolved;
}

function mapPredictionState(rawStatus: unknown): ProviderPollResult['state'] {
  switch (String(rawStatus || '').toLowerCase()) {
    case 'starting':
      return 'queued';
    case 'processing':
      return 'running';
    case 'succeeded':
      return 'succeeded';
    case 'failed':
    case 'aborted':
      return 'failed';
    case 'canceled':
    case 'cancelled':
      return 'canceled';
    default:
      return 'unknown';
  }
}

function outputToArtifacts(
  output: unknown,
  fallbackKind: 'image' | 'video' | 'audio' = 'image',
): ProviderArtifact[] {
  const urls = toStringArray(output);
  if (!urls.length && output && typeof output === 'object' && !Array.isArray(output)) {
    const rec = output as Record<string, unknown>;
    if (typeof rec.url === 'string') urls.push(rec.url);
    if (typeof rec.audio === 'string') urls.push(rec.audio);
    if (typeof rec.video === 'string') urls.push(rec.video);
  }
  return urls.map((url) => {
    const ext = extOfUrl(url);
    const kind = /\.(mp4|mov|webm)$/i.test(ext)
      ? 'video'
      : /\.(mp3|wav|flac|ogg|opus)$/i.test(ext)
        ? 'audio'
        : /\.(png|jpg|jpeg|webp|gif)$/i.test(ext)
          ? 'image'
          : fallbackKind;
    return {
      kind,
      url,
      ...(ext ? { ext } : {}),
    };
  });
}

export const replicateDriver: ProtocolDriver = {
  id: 'replicate',
  label: 'Replicate',
  description:
    'Replicate Predictions 平台：支持 Cog openapi_schema（allOf + $ref + x-order）自省、Prefer: wait 同步回退与 /v1/files 上传。',
  supportsManagedVoice: true,
  ownsParameterPolicy: true,
  fields: [
    { key: 'base', label: '接口地址', default: DEFAULT_BASE },
    {
      key: 'preferWaitSeconds',
      label: '同步等待秒数（0–60）',
      optional: true,
      default: '0',
      placeholder: '0 表示立即异步；1–60 使用 Prefer: wait=N',
    },
  ],
  modes: {
    generate_image: ['t2i', 'i2i'],
    generate_video: ['t2v', 'i2v'],
    generate_speech: ['tts', 'voice_clone'],
  },
  models: {
    image: [{ id: 'black-forest-labs/flux-schnell', label: 'FLUX Schnell' }],
    video: [{ id: 'minimax/video-01', label: 'MiniMax Video 01' }],
    speech: [{ id: 'resemble-ai/chatterbox', label: 'Chatterbox TTS' }],
  },
  supports: {
    generate_image: ['prompt', 'negative_prompt', 'reference_asset_ids', 'aspect_ratio', 'seed'],
    generate_video: ['prompt', 'first_frame_asset_id', 'duration_seconds', 'aspect_ratio', 'seed'],
    generate_speech: ['text', 'voice', 'speed'],
  },
  assetTransport: {
    mode: 'hybrid',
    maxInlineBytes: 256 * 1024,
    maxUploadBytes: 100 * 1024 * 1024,
    acceptedFormats: ['data-uri', 'url'],
  },

  normalize(p: ProviderConfig): ProviderConfig {
    const base = checkHttpBase(p.base || DEFAULT_BASE);
    if (p.preferWaitSeconds !== undefined && p.preferWaitSeconds !== '') {
      const n = Number(p.preferWaitSeconds);
      if (!Number.isInteger(n) || n < 0 || n > 60) {
        throw err(400, 'preferWaitSeconds 必须是 0–60 的整数');
      }
    }
    return { ...p, base };
  },

  uploadAsset: uploadToReplicateFiles,

  resolveSchema: (io, query) => resolveCogSchema(io, query.operation, query.model, query.mode),

  async resolveVoice(io, voice) {
    return resolveVoiceWithStrategy(io, voice, async (sample, identity) => {
      const cached = sample.cached(identity);
      if (cached?.startsWith('{')) {
        try {
          const { url, expiresAt } = JSON.parse(cached);
          if (
            typeof url === 'string' &&
            /^https?:\/\//i.test(url) &&
            Number(expiresAt) > Date.now()
          )
            return url;
        } catch {
          /* Refresh malformed or legacy unversioned entries. */
        }
      }
      const prepared = await prepareAssetForDriver({
        io,
        asset: {
          id: sample.id,
          data: Buffer.from(sample.base64(), 'base64'),
          mime: sample.mime,
          kind: 'audio',
        },
        transport: replicateDriver.assetTransport!,
        uploadFn: uploadToReplicateFiles,
        cache: uploadCache,
        cachePrefix: 'replicate',
      });
      const remote = prepared.remote || `data:${sample.mime};base64,${sample.base64()}`;
      if (/^https?:\/\//i.test(remote) && prepared.expiresAt) {
        sample.cached(identity, JSON.stringify({ url: remote, expiresAt: prepared.expiresAt }));
      }
      return remote;
    });
  },

  async listModels(io) {
    try {
      const j = await io.http<{
        results?: Array<{ owner?: string; name?: string; description?: string }>;
      }>(`${baseOf(io)}/models`, { headers: bearerAuth(io.key), timeout: 15000 });
      const models: ProviderModels = {};
      for (const m of Array.isArray(j?.results) ? j.results : []) {
        if (!m?.owner || !m?.name) continue;
        const id = `${m.owner}/${m.name}`;
        const desc = `${id} ${m.description || ''}`.toLowerCase();
        const cat: ProviderCategory = /video|animate|sora/.test(desc)
          ? 'video'
          : /speech|tts|voice/.test(desc)
            ? 'speech'
            : 'image';
        (models[cat] ||= []).push({
          id,
          ...(m.description ? { note: m.description.slice(0, 120) } : {}),
        });
      }
      return {
        models,
        source: Object.keys(models).length ? 'api' : 'builtin',
        note: '已从 Replicate /v1/models 同步模型清单',
      };
    } catch (e: unknown) {
      return {
        models: {},
        source: 'builtin',
        note: `读取 Replicate 模型清单失败，使用内置清单：${errorMessage(e)}`,
      };
    }
  },

  async probe(io) {
    const t = Date.now();
    const acct = await io.http<{ username?: string }>(`${baseOf(io)}/account`, {
      headers: bearerAuth(io.key),
      timeout: 15000,
    });
    return {
      ms: Date.now() - t,
      note: `Replicate 连接正常${acct?.username ? `（账号 ${acct.username}）` : ''}`,
    };
  },

  async submit(io, { tool, args, model }): Promise<ProviderSubmitResult> {
    if (tool === 'generate_speech') validateNoRawVoiceBypass(args, 'replicate');
    const mdl =
      model ||
      (tool === 'generate_video'
        ? replicateDriver.models?.video?.[0]?.id
        : tool === 'generate_speech'
          ? replicateDriver.models?.speech?.[0]?.id
          : replicateDriver.models?.image?.[0]?.id) ||
      'black-forest-labs/flux-schnell';
    const parsed = parseModelRef(mdl);
    const opts = resolveProviderOptions('replicate', args);
    const strict = Boolean(args.strictParameters);
    const schema = await resolveCogSchema(io, tool, mdl).catch(() => null);
    const baseRules: ParameterRule[] = schema?.rules || [];
    const schemaKeys = new Set(baseRules.map((r) => r.key));
    const durationRule = baseRules.find((r) => r.key === 'duration');
    const policy = schema
      ? applyParameterPolicy({
          rules: [
            ...baseRules,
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
            ...((schemaKeys.has('first_frame_image') || schemaKeys.has('image')) &&
            !schemaKeys.has('first_frame_asset_id')
              ? [{ key: 'first_frame_asset_id', type: 'string' as const }]
              : []),
            ...((schemaKeys.has('image_input') || schemaKeys.has('image')) &&
            !schemaKeys.has('reference_asset_ids')
              ? [
                  {
                    key: 'reference_asset_ids',
                    type: 'array' as const,
                    ...(!schemaKeys.has('image_input') ? { maxItems: 1 } : {}),
                  },
                ]
              : []),
          ],
          coreArgs: args as Record<string, unknown>,
          strictParameters: false,
        })
      : applyParameterPolicy({
          rules: supportsToParameterRules(replicateDriver.supports?.[tool] || []).map((r) =>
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

    const input: Record<string, unknown> = { ...opts };
    if (tool === 'generate_image' || tool === 'generate_video') {
      const prompt = String(args.prompt || '').trim();
      if (!prompt) throw err(400, '缺少 prompt');
      const firstKey = schemaKeys.has('first_frame_image') ? 'first_frame_image' : 'image';
      const first = policy.applied.first_frame_asset_id;
      const refs = Array.isArray(policy.applied.reference_asset_ids)
        ? policy.applied.reference_asset_ids
        : [];
      if (first && refs.length && !schemaKeys.has('image_input') && firstKey === 'image') {
        warnings.push({
          code: 'unsupported',
          field: 'reference_asset_ids',
          requested: args.reference_asset_ids,
          detail:
            'Replicate 模型仅支持单个 image 槽位，已使用 first_frame_asset_id 并忽略 reference_asset_ids',
        });
      }
      strictCheck();
      input.prompt = prompt;
      if (policy.applied.negative_prompt) input.negative_prompt = policy.applied.negative_prompt;
      if (policy.applied.aspect_ratio) input.aspect_ratio = policy.applied.aspect_ratio;
      if (policy.applied.seed !== undefined) input.seed = policy.applied.seed;
      if (policy.applied.duration_seconds !== undefined)
        input.duration = policy.applied.duration_seconds;
      if (first) {
        input[firstKey] = assetUrl(first);
      }
      if (refs.length) {
        const urls = refs.map(assetUrl);
        if (schemaKeys.has('image_input')) input.image_input = urls;
        else if (!input.image) input.image = urls[0];
      }
    } else if (tool === 'generate_speech') {
      const text = String(args.text || '').trim();
      if (!text) throw err(400, '缺少 text');
      strictCheck();
      input.text = text;
      if (policy.applied.speed !== undefined && policy.applied.speed !== '') {
        input.speed = policy.applied.speed;
      }
      await applySchemaVoice(input, schemaKeys, args, replicateDriver, io, mdl);
    } else {
      throw err(400, `Replicate 不支持操作：${tool}`);
    }

    const waitSec = Number(io.p.preferWaitSeconds || 0);
    const headers: Record<string, string> = {
      ...bearerAuth(io.key),
      ...(waitSec >= 1 && waitSec <= 60 ? { Prefer: `wait=${Math.round(waitSec)}` } : {}),
    };
    const base = baseOf(io);
    const url = parsed.version
      ? `${base}/predictions`
      : `${base}/models/${encodeURIComponent(parsed.owner)}/${encodeURIComponent(parsed.name)}/predictions`;
    const body = parsed.version ? { version: parsed.version, input } : { input };

    const j = await io.http<{
      id?: string;
      status?: string;
      output?: unknown;
      error?: string;
    }>(url, {
      method: 'POST',
      headers,
      json: body,
      timeout: Math.max(60000, (waitSec + 10) * 1000),
    });

    if (!j?.id) {
      throw err(502, 'Replicate 提交未返回 prediction id', {
        ambiguous: true,
        phase: 'response',
        body: j,
      });
    }
    const state = mapPredictionState(j.status || 'starting');
    if (state === 'succeeded') {
      const fallbackKind =
        tool === 'generate_video' ? 'video' : tool === 'generate_speech' ? 'audio' : 'image';
      const artifacts = outputToArtifacts(j.output, fallbackKind);
      return {
        id: j.id,
        handle: j.id,
        state: 'succeeded',
        artifacts,
        ...(warnings.length ? { warnings } : {}),
        info: { id: j.id, model: mdl, expiresNote: 'Replicate 输出文件 URL 约 1 小时后过期' },
      };
    }
    return {
      id: j.id,
      handle:
        tool === 'generate_video'
          ? `video:${j.id}`
          : tool === 'generate_speech'
            ? `audio:${j.id}`
            : j.id,
      state,
      ...(j.error ? { error: j.error } : {}),
      ...(warnings.length ? { warnings } : {}),
      info: { id: j.id, model: mdl },
    };
  },

  async poll(io, { handle, operation }): Promise<ProviderPollResult> {
    if (!handle) throw err(400, '缺少 prediction id');
    const kind =
      handle.startsWith('audio:') || operation === 'generate_speech'
        ? 'audio'
        : handle.startsWith('video:') || operation === 'generate_video'
          ? 'video'
          : 'image';
    handle = handle.replace(/^(video|audio):/, '');
    const j = await io.http<{
      id?: string;
      status?: string;
      output?: unknown;
      error?: string;
      logs?: string;
    }>(`${baseOf(io)}/predictions/${encodeURIComponent(handle)}`, {
      headers: bearerAuth(io.key),
      timeout: 60000,
    });
    const state = mapPredictionState(j?.status);
    if (state === 'succeeded') {
      const artifacts = outputToArtifacts(j?.output, kind);
      if (!artifacts.length) {
        return {
          jobId: handle,
          state: 'failed',
          error: 'Replicate 预测成功但未返回输出产物',
          info: { id: handle },
        };
      }
      return {
        jobId: handle,
        state: 'succeeded',
        artifacts,
        info: { id: j?.id || handle, status: j?.status },
      };
    }
    return {
      jobId: handle,
      state,
      ...(j?.error ? { error: String(j.error) } : {}),
      info: { id: j?.id || handle, status: j?.status, ...(j?.logs ? { logs: j.logs } : {}) },
    };
  },

  async cancel(io, { handle }) {
    if (!handle) throw err(400, '缺少 prediction id');
    return io.http(
      `${baseOf(io)}/predictions/${encodeURIComponent(handle.replace(/^(video|audio):/, ''))}/cancel`,
      {
        method: 'POST',
        headers: bearerAuth(io.key),
        timeout: 30000,
      },
    );
  },
};
