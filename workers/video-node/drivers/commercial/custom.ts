import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { Readable } from 'node:stream';
import { bearerAuth, checkHttpBase, localKeyField, privateHttpField, err } from '../shared/http.ts';
import { resolveProviderOptions } from '../shared/parameters.ts';
import {
  assertManagedVoice,
  resolveVoiceWithStrategy,
  validateNoRawVoiceBypass,
} from '../shared/voice.ts';
import {
  ASSET_FIELDS,
  CANONICAL_OPERATIONS,
  type CatalogCapability,
  type CatalogDefinition,
  type CatalogExtra,
  type CatalogTool,
  type JsonSchema,
  type ModelInfo,
  type ProtocolDriver,
  type ProviderCatalog,
  type ProviderCategory,
  type ProviderIO,
  type ProviderModels,
  type ProviderSupports,
  type ProviderWarning,
  type ResolvedOperationSchema,
} from '../shared/types.ts';
import { normalizeProviderJobState } from '../../src/shared/provider-runtime.ts';

const DEFAULT_BASE = 'http://127.0.0.1:18982';
const TASK_TOOLS = new Set([
  'browse_media',
  'list_media_models',
  'import_media',
  'get_job',
  'list_jobs',
  'cancel_job',
  'get_artifact',
]);
const INTERNAL_VOICE_TOOLS = new Set([
  'search_voices',
  'list_voices',
  'register_voice',
  'update_voice',
]);
const ARTIFACT_ID = /^(?:[a-z][a-z0-9-]*__)?(artifact_[A-Za-z0-9_-]+)$/;
const auth = (io: ProviderIO) => bearerAuth(io.key);
const rawArtifactId = (s: unknown) => {
  const m = ARTIFACT_ID.exec(String(s ?? '').trim());
  return m ? m[1] : null;
};

const typeOk = (prop: JsonSchema | undefined, v: unknown) => {
  if (!prop) return false;
  const types: string[] = Array.isArray(prop.type)
    ? prop.type
    : prop.type
      ? [String(prop.type)]
      : [];
  if (!types.length) return true;
  const t = Array.isArray(v) ? 'array' : v === null ? 'null' : typeof v;
  if (t === 'number' && !Number.isFinite(v)) return false;
  return types.includes(t) || (t === 'number' && types.includes('integer') && Number.isInteger(v));
};

const remoteOf = (value: unknown): unknown =>
  value && typeof value === 'object' && 'remote' in value
    ? (value as { remote?: unknown }).remote
    : undefined;

async function fetchCustomCatalog(
  io: ProviderIO,
): Promise<ProviderCatalog & { categories: string[]; extras: CatalogExtra[] }> {
  const cat = (await io.http(`${io.p.base}/v1/media/catalog`, {
    headers: auth(io),
    timeout: 10000,
  })) as {
    tools?: CatalogTool[];
    definitions?: Record<string, CatalogDefinition>;
    capabilities?: CatalogCapability[];
    models?: unknown[];
  };
  const tools = new Map<string, CatalogTool>((cat.tools || []).map((t) => [t.name, t]));
  const cats = new Map<string, Set<string>>();
  const jobTools = new Set<string>();
  for (const d of Object.values(cat.definitions || {})) {
    if (!d?.category?.id || !d.group) continue;
    let set = cats.get(d.category.id);
    if (!set) {
      set = new Set();
      cats.set(d.category.id, set);
    }
    for (const n of [d.group, ...(d.category.companions || [])]) set.add(n);
    jobTools.add(d.group);
  }
  const supports: ProviderSupports = {};
  for (const n of CANONICAL_OPERATIONS) {
    const t = tools.get(n);
    if (t) supports[n] = Object.keys(t.inputSchema?.properties || {});
  }
  if (supports.generate_speech?.includes('references')) supports.generate_speech.push('voice');
  const extras: CatalogExtra[] = [];
  for (const [cid, names] of cats)
    for (const n of names) {
      if (
        INTERNAL_VOICE_TOOLS.has(n) ||
        (CANONICAL_OPERATIONS as readonly string[]).includes(n) ||
        TASK_TOOLS.has(n)
      )
        continue;
      const t = tools.get(n);
      if (!t) continue;
      const props = t.inputSchema?.properties || {};
      const supportsInlineAudio = Boolean(
        props.audio_base64 || props.audio_asset_id || props.reference_asset_id || props.audio,
      );
      extras.push({
        name: n,
        description: t.description,
        inputSchema: t.inputSchema,
        category: cid,
        job: jobTools.has(n),
        ...(supportsInlineAudio ? { supportsInlineAudio: true } : {}),
      });
    }
  const models: ProviderModels = {};
  for (const c of cat.capabilities || []) {
    const cid = cat.definitions?.[c.capability]?.category?.id;
    if (!cid || !/^[a-z][a-z0-9_-]{0,31}$/.test(cid)) continue;
    const category = cid as ProviderCategory;
    const list = (models[category] ||= []);
    for (const id of [c.primary, ...(c.fallbacks || [])])
      if (id && !list.some((m: ModelInfo) => m.id === id))
        list.push({
          id,
          note: `${c.label || c.capability}${id === c.primary ? '（主推）' : '（降级）'}`,
        });
  }
  const speechProps = tools.get('generate_speech')?.inputSchema?.properties || {};
  const supportsManagedVoice = tools.has('generate_speech')
    ? Boolean(speechProps.references || speechProps.voice || tools.has('register_voice'))
    : false;
  const schemas: ProviderCatalog['schemas'] = {};
  for (const [n, t] of tools) if (t.inputSchema) schemas[n] = t.inputSchema;
  return {
    categories: [...cats.keys()],
    supports,
    models,
    extras,
    supportsManagedVoice,
    schemas,
    raw: { models: cat.models || [] },
  };
}

async function importCustomAsset(
  io: ProviderIO,
  input: { kind: string; abs: string } | { kind: string; data: Buffer<ArrayBuffer> },
) {
  const { kind } = input;
  const r = await io.http(`${io.p.base}/v1/media/assets?kind=${kind}`, {
    method: 'POST',
    headers: { ...auth(io), 'Content-Type': 'application/octet-stream' },
    preflight: true,
    body:
      'data' in input
        ? input.data
        : (Readable.toWeb(fs.createReadStream(input.abs)) as unknown as BodyInit),
    timeout: 120000,
  });
  if (typeof r?.asset_id !== 'string' || !r.asset_id.trim())
    throw err(502, '网关上传没有返回 asset_id');
  return { id: r.asset_id, info: r };
}

async function resolveVoice(
  io: ProviderIO,
  voice: unknown,
  catalog: ProviderCatalog,
): Promise<string | Record<string, string>> {
  const sample = assertManagedVoice(voice);
  const ref = catalog.schemas?.generate_speech?.properties?.references?.items?.properties || {};
  const labels = {
    ...(ref.text ? { text: sample.transcript } : {}),
    ...(ref.transcript ? { transcript: sample.transcript } : {}),
    ...(ref.mime ? { mime: sample.mime } : {}),
  };
  if (ref.audio_base64?.type === 'string') return { audio_base64: sample.base64(), ...labels };
  const inline = ['audio', 'audio_url'].find(
    (k) =>
      ref[k]?.type === 'string' &&
      (ref[k].contentEncoding === 'base64' || ref[k].format === 'data-url'),
  );
  if (inline)
    return {
      [inline]:
        ref[inline].contentEncoding === 'base64'
          ? sample.base64()
          : `data:${sample.mime};base64,${sample.base64()}`,
      ...labels,
    };
  const direct = ['audio_asset_id', 'reference_asset_id'].find((k) => ref[k]?.type === 'string');
  if (direct) {
    const upload = await importCustomAsset(io, {
      kind: 'audio',
      data: Buffer.from(sample.base64(), 'base64'),
    });
    return { [direct]: upload.id, ...labels };
  }

  return resolveVoiceWithStrategy(io, sample, async (s, identity) => {
    const cache = s.cached(identity);
    if (cache && rawArtifactId(cache)) return cache;
    const schema = catalog.schemas?.register_voice;
    if (!schema) throw err(400, '服务商未声明参考音频输入或 register_voice，不能使用本机样音');
    const props = schema.properties || {};
    let job = cache?.startsWith('job:') ? cache.slice(4) : '';
    if (!job) {
      const field = ['audio_asset_id', 'reference_asset_id', 'asset_id'].find(
        (k) => props[k]?.type === 'string',
      );
      if (!field)
        throw err(
          400,
          'register_voice 没有声明可识别的样音素材字段（audio_asset_id / reference_asset_id / asset_id）',
        );
      const args: Record<string, string> = {};
      for (const [k, v] of Object.entries({
        name: s.label,
        transcript: s.transcript,
        text: s.transcript,
        request_id: createHash('sha256')
          .update(JSON.stringify([s.id, s.sha256, s.transcript, identity]))
          .digest('hex'),
      }))
        if (props[k]) args[k] = v;
      args[field] = '';
      const missing = (schema.required || []).filter((k) => !(k in args));
      if (missing.length) throw err(400, 'register_voice 仍缺少必填参数：' + missing.join('、'));
      const upload = await importCustomAsset(io, {
        kind: 'audio',
        data: Buffer.from(s.base64(), 'base64'),
      });
      args[field] = upload.id;
      const r = await submitCustom(io, { tool: 'register_voice', args, catalog });
      if (!r.id) throw err(502, '音色注册没有返回任务 ID');
      job = r.id;
      s.cached(identity, 'job:' + job);
    }
    for (let attempt = 0; attempt < 6; attempt++) {
      const result = await pollCustom(io, { handle: job, wait: 10 });
      if (result.state === 'failed' || result.state === 'canceled') {
        s.cached(identity, '');
        throw err(400, '参考音频注册失败：' + (result.error || result.state));
      }
      if (result.state === 'succeeded') {
        const ids = (result.artifacts || [])
          .map((a) => a.remoteId)
          .filter((id): id is string => Boolean(rawArtifactId(id)));
        if (ids.length !== 1) throw err(502, '音色注册未返回唯一作品句柄');
        s.cached(identity, ids[0]);
        return ids[0];
      }
    }
    throw err(409, '音色注册仍在进行，稍后重试会继续查询原任务');
  });
}

type CustomArtifact = {
  kind?: string;
  mime_type?: string;
  media?: string;
  artifact_id?: string;
  url?: string;
};
function gatewayArtifacts(artifacts: CustomArtifact[]) {
  return artifacts.map((a) => ({
    kind: a.kind,
    mime: a.mime_type,
    media: a.media,
    remoteId: a.artifact_id,
    ...(a.url ? { url: a.url } : {}),
  }));
}

async function submitCustom(
  io: ProviderIO,
  { tool, args, model, catalog }: Parameters<ProtocolDriver['submit']>[1],
) {
  if (tool === 'generate_speech') {
    validateNoRawVoiceBypass(args);
    if (
      args.voice &&
      (typeof args.voice !== 'object' || (args.voice as { kind?: string }).kind !== 'managed-voice')
    )
      throw err(400, '先把样音登记进音色库');
  }
  const warnings: ProviderWarning[] = [];
  let body: Record<string, unknown>;
  if ((CANONICAL_OPERATIONS as readonly string[]).includes(tool)) {
    const props = catalog?.schemas?.[tool]?.properties || {};
    const opts = resolveProviderOptions('custom', args);
    const { options: _o, providerOptions: _po, strictParameters, voice, ...rest } = args;
    body = {};
    for (const [k, v] of Object.entries(rest)) {
      if (v === undefined || v === '' || (Array.isArray(v) && v.length === 0)) continue;
      const val = (ASSET_FIELDS as readonly string[]).includes(k)
        ? Array.isArray(v)
          ? v.map(remoteOf)
          : remoteOf(v)
        : v;
      const prop = props[k];
      if (!typeOk(prop, val)) {
        if (!['request_id', 'prompt', 'text'].includes(k)) {
          warnings.push({
            code: 'unsupported',
            field: k,
            requested: v,
            detail: prop
              ? `网关工具 ${tool} 参数 ${k} 类型不匹配`
              : `网关工具 ${tool} 未声明字段 ${k}`,
          });
        }
        continue;
      }
      let nextVal = val;
      if (Array.isArray(prop?.enum) && prop.enum.length) {
        const exact = prop.enum.includes(nextVal);
        if (!exact) {
          const lowerStr = typeof nextVal === 'string' ? nextVal.toLowerCase() : null;
          const ciMatch =
            lowerStr !== null
              ? prop.enum.find((e) => typeof e === 'string' && e.toLowerCase() === lowerStr)
              : undefined;
          if (ciMatch !== undefined) {
            nextVal = ciMatch;
          } else {
            warnings.push({
              code: 'unsupported',
              field: k,
              requested: v,
              detail: `${k}「${String(v)}」不在支持列表（${prop.enum.map(String).join(' / ')}）内`,
            });
            continue;
          }
        }
      }
      if (typeof nextVal === 'number') {
        const lo = typeof prop?.minimum === 'number' ? prop.minimum : -Infinity;
        const hi = typeof prop?.maximum === 'number' ? prop.maximum : Infinity;
        if (nextVal < lo || nextVal > hi) {
          const clamped = Math.min(Math.max(nextVal, lo), hi);
          warnings.push({
            code: 'clamped',
            field: k,
            requested: v,
            applied: clamped,
            detail: `${k} 已钳制到 [${typeof prop?.minimum === 'number' ? prop.minimum : '-∞'}, ${typeof prop?.maximum === 'number' ? prop.maximum : '∞'}]`,
          });
          nextVal = clamped;
        }
      }
      if (
        Array.isArray(nextVal) &&
        typeof prop?.maxItems === 'number' &&
        nextVal.length > prop.maxItems
      ) {
        const sliced = nextVal.slice(0, prop.maxItems);
        warnings.push({
          code: 'clamped',
          field: k,
          requested: nextVal.length,
          applied: sliced.length,
          detail: `${k} 最多 ${prop.maxItems} 项，已截断多余输入`,
        });
        nextVal = sliced;
      }
      body[k] = nextVal;
    }
    if (strictParameters && warnings.length) {
      throw err(400, `严格参数校验未通过：${warnings.map((w) => w.detail || w.field).join('；')}`, {
        code: 'UNSUPPORTED_PARAMETERS',
        warnings,
        retryableOnFallback: true,
      });
    }
    Object.assign(body, opts);
    if (voice) {
      const activeCatalog: ProviderCatalog = catalog || { supports: {} };
      if (typeof voice === 'object' && (voice as { kind?: string }).kind === 'managed-voice') {
        if (!props.references && !props.voice) throw err(400, '服务商没有声明音色输入');
        const resolved = await resolveVoice(io, voice, activeCatalog);
        if (props.references)
          body.references = [
            typeof resolved === 'string' ? { voice_artifact_id: resolved } : resolved,
          ];
        else if (typeof resolved === 'string' && typeOk(props.voice, resolved))
          body.voice = resolved;
        else throw err(400, '服务商音色输入与参考格式不符');
      } else if (props.voice && typeOk(props.voice, voice)) body.voice = voice;
      else if (props.references)
        body.references = [{ voice_artifact_id: await resolveVoice(io, voice, activeCatalog) }];
    }
    if (model) body.model = model;
  } else body = { ...args };
  const r = await io.http<{ job_id?: string; state?: string; artifacts?: CustomArtifact[] }>(
    `${io.p.base}/v1/media/jobs`,
    {
      method: 'POST',
      headers: auth(io),
      json: { tool, arguments: body },
    },
  );
  if (
    (typeof r?.job_id !== 'string' || !r.job_id.trim()) &&
    normalizeProviderJobState(r?.state) !== 'succeeded'
  ) {
    throw err(502, '网关提交没有返回 job_id', { ambiguous: true, phase: 'response' });
  }
  return {
    id: r.job_id,
    handle: r.job_id,
    state: normalizeProviderJobState(r.state || 'queued'),
    ...(Array.isArray(r.artifacts) ? { artifacts: gatewayArtifacts(r.artifacts) } : {}),
    ...(warnings.length ? { warnings } : {}),
    info: r,
  };
}

async function pollCustom(io: ProviderIO, { handle, wait = 0 }: { handle: string; wait?: number }) {
  const j = await io.http<{
    state?: unknown;
    error?: { message?: string; code?: string } | string;
    artifacts?: CustomArtifact[];
  }>(`${io.p.base}/v1/media/jobs/${encodeURIComponent(handle)}?wait_seconds=${wait}`, {
    headers: auth(io),
    timeout: (wait + 15) * 1000,
  });
  const strip = (v: unknown): unknown =>
    Array.isArray(v)
      ? v.map(strip)
      : v && typeof v === 'object'
        ? Object.fromEntries(
            Object.entries(v as Record<string, unknown>)
              .filter(([k]) => k !== 'local_path')
              .map(([k, x]) => [k, strip(x)]),
          )
        : v;
  const info = strip(j) as Record<string, unknown>;
  const errMsg = j.error
    ? typeof j.error === 'string'
      ? j.error
      : j.error.message || j.error.code || String(j.error)
    : undefined;
  return {
    state: normalizeProviderJobState(j.state),
    info,
    error: errMsg,
    artifacts: gatewayArtifacts(j.artifacts || []),
  };
}

export const customKind: ProtocolDriver = {
  id: 'custom',
  label: '自定义（工作台生成协议）',
  description:
    '本机 llm-backend 网关，或任何实现工作台生成协议的服务（/v1/media/catalog + /jobs + /assets）。',
  supportsManagedVoice: true,
  ownsParameterPolicy: true,
  fields: [
    privateHttpField,
    localKeyField,
    {
      key: 'base',
      label: '地址',
      default: DEFAULT_BASE,
      placeholder: 'http://127.0.0.1:18982 或 https://…',
    },
  ],
  assetTransport: {
    mode: 'upload-only',
    maxUploadBytes: 128 * 1024 * 1024,
    acceptedFormats: ['remote-id'],
  },
  normalize(p) {
    return {
      ...p,
      base: checkHttpBase(p.base || DEFAULT_BASE, {
        allowPrivateHttp: p.allowPrivateHttp === true,
      }),
    };
  },
  catalog: fetchCustomCatalog,
  resolveSchema(_io, query): ResolvedOperationSchema | null {
    const schema = query.catalog?.schemas?.[query.operation];
    if (!schema) return null;
    const category: ProviderCategory =
      query.operation === 'generate_video'
        ? 'video'
        : query.operation === 'generate_speech'
          ? 'speech'
          : 'image';
    return {
      operation: query.operation,
      category,
      ...(query.model ? { model: query.model } : {}),
      ...(query.mode ? { mode: query.mode } : {}),
      coreFields: Object.keys(schema.properties || {}),
      parametersSchema: schema as Record<string, unknown>,
      rules: [],
      supportsManagedVoice: query.catalog?.supportsManagedVoice,
      assetTransport: customKind.assetTransport,
    };
  },
  resolveVoice: (io, voice, ctx) => resolveVoice(io, voice, ctx.catalog || { supports: {} }),
  async listModels(io) {
    const c = await fetchCustomCatalog(io);
    return {
      models: c.models || {},
      source: 'catalog',
      note: `来自网关目录（${c.categories.join(' / ') || '没有分类'}）`,
    };
  },
  async probe(io) {
    const t = Date.now();
    const c = await fetchCustomCatalog(io);
    return {
      ms: Date.now() - t,
      note: `${c.extras.length + Object.keys(c.supports).length} 个工具（${c.categories.join(' / ')}）`,
      categories: c.categories,
    };
  },
  submit: submitCustom,
  poll: pollCustom,
  async cancel(io, { handle }) {
    return io.http(`${io.p.base}/v1/media/jobs/${encodeURIComponent(handle)}/cancel`, {
      method: 'POST',
      headers: auth(io),
    });
  },
  async listJobs(io, { offset = 0, limit = 10 }) {
    const r = await io.http<{
      jobs?: Array<{
        job_id: string;
        state: string;
        tool?: string;
        request_id?: string;
        created_at?: string;
      }>;
    }>(
      `${io.p.base}/v1/media/jobs?${new URLSearchParams({ offset: String(offset), limit: String(limit) })}`,
      { headers: auth(io) },
    );
    return (r.jobs || []).map((j) => ({
      id: j.job_id,
      state: j.state,
      tool: j.tool,
      request_id: j.request_id,
      at: j.created_at,
    }));
  },
  importAsset: importCustomAsset,
  async uploadAsset(io, { kind, abs }) {
    if (!abs) throw err(400, '自定义网关上传需要本地文件路径');
    const res = await importCustomAsset(io, { kind, abs });
    return { remote: res.id, remoteId: res.id };
  },
  async artifact(io, { id }) {
    const { local_path: _l, ...m } = await io.http(
      `${io.p.base}/v1/media/artifacts/${encodeURIComponent(id)}`,
      { headers: auth(io) },
    );
    return m;
  },
  async artifactContent(io, { id }) {
    return io.http(`${io.p.base}/v1/media/artifacts/${encodeURIComponent(id)}/content`, {
      headers: auth(io),
      raw: true,
      timeout: 600000,
    });
  },
  async extra(_io, { name }) {
    throw err(
      400,
      INTERNAL_VOICE_TOOLS.has(name)
        ? '音色目录由工作台管理，请用 vw_assets；远端注册仅在生成时内部执行'
        : '不认识的工具：' + name,
    );
  },
};

export const customDriver = customKind;
