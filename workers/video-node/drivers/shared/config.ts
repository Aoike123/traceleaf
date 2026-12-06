import fs from 'node:fs';
import { providerRouteIds } from '../../src/shared/provider-runtime.ts';
import { err } from './http.ts';
import type {
  ModelInfo,
  ProtocolDriver,
  ProviderArtifact,
  ProviderAsset,
  ProviderCatalog,
  ProviderConfig,
  ProviderIO,
  ProviderModelSelection,
  ProviderModels,
  ProviderToolArgs,
  ProviderWarning,
} from './types.ts';
import type {
  ProviderCategory,
  ProviderRuntimeArtifact,
  ProviderRuntimeAssetInput,
  ProviderRuntimeCapability,
  ProviderRuntimeInvocation,
} from '../../src/shared/provider-runtime.ts';

export const PROVIDER_ID_RE = /^[a-z][a-z0-9-]{0,23}$/;
export const CATEGORY_ID_RE = /^[a-z][a-z0-9_-]{0,31}$/;
export const RESERVED_PROVIDER_KEYS = new Set([
  'id',
  'kind',
  'label',
  'keyRef',
  'models',
  'unavailable',
]);
const PREFIXED_ID = /^([a-z0-9][a-z0-9.-]{0,65})__((?:job|asset|artifact)_[A-Za-z0-9_-]+)$/;

export interface PreferredModelEntry {
  providerId: string;
  model: string;
}

export type ProviderModelOverrides = Record<string, ProviderModelSelection>;

export function cleanModelOverrides(
  raw: unknown,
  ids: Set<string>,
  categories: string[],
  { strict = true }: { strict?: boolean } = {},
): ProviderModelOverrides | null {
  if (!strict && !raw) return null;
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw err(400, 'models 要是对象');
  const out: ProviderModelOverrides = {};
  for (const [pid, v] of Object.entries(raw as Record<string, unknown>)) {
    if (!ids.has(pid)) {
      if (strict) throw err(400, `models 里的服务商不存在：${pid}`);
      continue;
    }
    if (!v || typeof v !== 'object' || Array.isArray(v)) throw err(400, `models.${pid} 要是对象`);
    const one: ProviderModelSelection = {};
    for (const [c, m] of Object.entries(v as Record<string, unknown>)) {
      if (!categories.includes(c) || m === undefined || m === null || m === '') continue;
      if (typeof m !== 'string') throw err(400, `models.${pid}.${c} 要是字符串`);
      const t = m.trim().slice(0, 120);
      if (t) one[c] = t;
    }
    if (Object.keys(one).length) out[pid] = one;
  }
  return Object.keys(out).length ? out : null;
}

export function normalizeModels(
  raw: ProviderModels | undefined = {},
  fallback: ProviderModels | undefined = {},
  categories: string[],
): ProviderModels {
  const out: ProviderModels = {};
  const allCats = new Set([
    ...categories,
    ...Object.keys(raw || {}),
    ...Object.keys(fallback || {}),
  ]);
  for (const c of allCats) {
    if (!categories.includes(c)) continue;
    const seen = new Set<string>();
    const list: ModelInfo[] = [];
    const add = (m: ModelInfo | string) => {
      if (typeof m === 'string') {
        if (m && !seen.has(m)) {
          seen.add(m);
          list.push({ id: m });
        }
        return;
      }
      const id = m?.id;
      if (!id || seen.has(id)) return;
      seen.add(id);
      const one: ModelInfo = { id };
      if (m.label && m.label !== id) one.label = String(m.label).slice(0, 80);
      if (m.note) one.note = String(m.note).slice(0, 200);
      list.push(one);
    };
    for (const m of raw?.[c] || []) add(m);
    for (const m of fallback?.[c] || []) add(m);
    if (list.length) out[c] = list.slice(0, 300);
  }
  return out;
}

export function cleanRoutes(
  raw: unknown,
  ids: Set<string>,
  categories: string[],
  { partial = false, strict = true }: { partial?: boolean; strict?: boolean } = {},
): Record<string, string[]> {
  if (strict && (!raw || typeof raw !== 'object' || Array.isArray(raw)))
    throw err(400, 'routes 要是对象');
  if (
    strict &&
    Object.keys((raw as Record<string, unknown>) || {}).some((c) => !categories.includes(c))
  )
    throw err(400, '路由类别不属于当前包');
  const source =
    raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {};
  const out: Record<string, string[]> = {};
  for (const c of categories) {
    if (!raw || source[c] === undefined) {
      if (!partial) out[c] = [];
      continue;
    }
    if (!Array.isArray(source[c])) {
      if (strict) throw err(400, `routes.${c} 要是服务商 id 数组`);
      if (!partial) out[c] = [];
      continue;
    }
    if (strict && source[c].some((x) => typeof x !== 'string'))
      throw err(400, `routes.${c} 里的服务商 id 要是字符串`);
    const seen = new Set<string>();
    const list = strict
      ? source[c].map(String)
      : source[c].filter((x): x is string => typeof x === 'string');
    out[c] = list.filter((id) => {
      if (!ids.has(id)) {
        if (strict) throw err(400, `routes.${c} 里的服务商不存在：${id}`);
        return false;
      }
      if (seen.has(id)) return false;
      seen.add(id);
      return true;
    });
  }
  return out;
}

export function cleanPreferredModels(
  raw: unknown,
  ids: Set<string>,
  categories: string[],
  { strict = true }: { strict?: boolean } = {},
): Record<string, PreferredModelEntry> | null {
  if (!strict && !raw) return null;
  if (!raw || typeof raw !== 'object' || Array.isArray(raw))
    throw err(400, 'preferredModels 要是对象');
  const out: Record<string, PreferredModelEntry> = {};
  for (const [c, val] of Object.entries(raw as Record<string, unknown>)) {
    if (!categories.includes(c)) {
      if (strict) throw err(400, `首选模型类别不属于当前包：${c}`);
      continue;
    }
    if (val === null || val === undefined) continue;
    if (!val || typeof val !== 'object' || Array.isArray(val))
      throw err(400, `preferredModels.${c} 要是对象`);
    const rec = val as Record<string, unknown>;
    const providerId = typeof rec.providerId === 'string' ? rec.providerId.trim() : '';
    const model = typeof rec.model === 'string' ? rec.model.trim().slice(0, 120) : '';
    if (!providerId || !ids.has(providerId)) {
      if (strict) throw err(400, `preferredModels.${c} 的服务商不存在：${providerId}`);
      continue;
    }
    if (!model) {
      if (strict) throw err(400, `preferredModels.${c} 缺少 model`);
      continue;
    }
    out[c] = { providerId, model };
  }
  return Object.keys(out).length ? out : null;
}

export function cleanProviderConfig({
  raw,
  strict,
  categories,
  keyRefOf,
  getKind,
  supportsCategory,
}: {
  raw: unknown;
  strict: boolean;
  categories: string[];
  keyRefOf: (id: string) => string;
  getKind: (kindId: string) => ProtocolDriver | null | undefined;
  supportsCategory: (kind: ProtocolDriver, cat: string) => boolean;
}): ProviderConfig {
  if (strict && (!raw || typeof raw !== 'object' || Array.isArray(raw)))
    throw err(400, '服务商配置要是对象');
  const source =
    raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {};
  const id =
    typeof source.id === 'string' ? source.id.trim() : strict ? '' : String(source.id || '').trim();
  if (!PROVIDER_ID_RE.test(id))
    throw err(400, `服务商 id 只能是小写字母开头的字母 / 数字 / 连字符（≤24）：${id}`);
  if (id === 'file') throw err(400, 'id「file」保留给工作区素材，换一个');
  if (
    strict &&
    source.label !== undefined &&
    source.label !== null &&
    typeof source.label !== 'string'
  )
    throw err(400, 'label 要是字符串');
  if (strict && typeof source.kind !== 'string') throw err(400, 'kind 要是字符串');
  if (strict && source.base !== undefined && typeof source.base !== 'string')
    throw err(400, 'base 要是字符串');
  const kindId = typeof source.kind === 'string' ? source.kind : String(source.kind || '');
  const kind = getKind(kindId === 'host-service' ? 'custom' : kindId);
  if (
    strict &&
    source.models !== undefined &&
    (!source.models || typeof source.models !== 'object' || Array.isArray(source.models))
  )
    throw err(400, 'models 要是对象');
  const models: ProviderModelSelection = {};
  const srcModels =
    source.models && typeof source.models === 'object' && !Array.isArray(source.models)
      ? (source.models as Record<string, unknown>)
      : {};
  for (const [c, m] of Object.entries(srcModels)) {
    if (!categories.includes(c)) continue;
    if (strict && m !== undefined && m !== null && m !== '' && typeof m !== 'string')
      throw err(400, `models.${c} 要是字符串`);
    if (typeof m === 'string' && m.trim()) models[c] = m.trim().slice(0, 120);
  }
  const base: ProviderConfig = {
    ...Object.fromEntries(Object.entries(source).filter(([k]) => !RESERVED_PROVIDER_KEYS.has(k))),
    id,
    kind: kindId,
    label:
      String(source.label || id)
        .trim()
        .slice(0, 24) || id,
    keyRef: keyRefOf(id),
    ...(Object.keys(models).length ? { models } : {}),
  };
  if (strict && Object.keys(srcModels).some((c) => !categories.includes(c)))
    throw err(400, '模型类别不属于当前包');
  if (kindId === 'host-service' && kind) return { id, label: base.label, kind: kindId, models };
  if (kind && strict && !kind.catalog && !categories.some((c) => supportsCategory(kind, c)))
    throw err(400, '服务商类型没有本包的能力');
  if (!kind) {
    if (strict) throw err(400, `不认识的服务商类型：${kindId}`);
    return { ...base, unavailable: true };
  }
  let invalidField = false;
  for (const f of kind.fields || []) {
    if (f.type === 'boolean') {
      if (base[f.key] === 'true') base[f.key] = true;
      if (base[f.key] === 'false') base[f.key] = false;
      if (base[f.key] !== undefined && typeof base[f.key] !== 'boolean') {
        if (strict) throw err(400, `${f.key} 要是布尔值`);
        invalidField = true;
      }
    } else if (!f.options && base[f.key] !== undefined && typeof base[f.key] !== 'string') {
      if (strict) throw err(400, `${f.key} 要是字符串`);
      invalidField = true;
    }
    if (base[f.key] === undefined || base[f.key] === '') {
      if (f.default !== undefined) base[f.key] = f.default;
      else delete base[f.key];
    }
  }
  for (const k of Object.keys(base))
    if (
      !['id', 'kind', 'label', 'keyRef', 'models'].includes(k) &&
      !(kind.fields || []).some((f) => f.key === k)
    )
      delete base[k];
  for (const f of kind.fields || []) {
    if (f.options && base[f.key] !== undefined && !f.options.some((o) => o.value === base[f.key])) {
      if (strict)
        throw err(400, `「${f.label}」只能是：${f.options.map((o) => o.label).join('、')}`);
      invalidField = true;
    }
    if (!f.optional && (base[f.key] === undefined || base[f.key] === '')) {
      if (strict) throw err(400, `「${base.label}」缺少「${f.label}」`);
      invalidField = true;
    }
  }
  if (!strict && invalidField) return { ...base, unavailable: true };
  try {
    return kind.normalize(base);
  } catch (e: unknown) {
    if (strict) throw e;
    return { ...base, unavailable: true };
  }
}

export function cleanProviderList(
  raw: unknown,
  opts: Omit<Parameters<typeof cleanProviderConfig>[0], 'raw'>,
): ProviderConfig[] {
  if (!Array.isArray(raw)) {
    if (opts.strict) throw err(400, 'providers 要是数组');
    return [];
  }
  const seen = new Set<string>();
  const out: ProviderConfig[] = [];
  for (const p of raw) {
    let c: ProviderConfig;
    try {
      c = cleanProviderConfig({ ...opts, raw: p });
    } catch (e: unknown) {
      if (opts.strict) throw e;
      continue;
    }
    if (seen.has(c.id)) {
      if (opts.strict) throw err(400, `服务商 id 重复：${c.id}`);
      continue;
    }
    seen.add(c.id);
    out.push(c);
  }
  return out;
}

export function buildCapabilitiesList(
  kind: ProtocolDriver,
  cat: ProviderCatalog,
  packCategories: readonly ProviderCategory[],
  canonicalLookup: (
    op: string,
  ) => { category: string; description: string; schema: Record<string, unknown> } | undefined,
  supportsManagedVoice: boolean,
): ProviderRuntimeCapability[] {
  const list: ProviderRuntimeCapability[] = [];
  for (const [op, fields] of Object.entries(cat.supports || {})) {
    const entry = canonicalLookup(op);
    if (!entry || !packCategories.includes(entry.category as ProviderCategory)) continue;
    list.push({
      operation: op,
      category: entry.category as ProviderCategory,
      description: entry.description,
      job: true,
      canonical: true,
      parametersSchema: entry.schema,
      supportsFields: [...fields],
      ...(kind.modes?.[op] ? { modes: kind.modes[op] } : {}),
      ...(cat.modelSchemas ? { modelSchemas: cat.modelSchemas } : {}),
      ...(kind.providerOptionsSchema ? { providerOptionsSchema: kind.providerOptionsSchema } : {}),
      ...(kind.assetTransport ? { assetTransport: kind.assetTransport } : {}),
      ...(op === 'generate_speech' ? { supportsManagedVoice } : {}),
    });
  }
  for (const extra of cat.extras || []) {
    if (!packCategories.includes(extra.category as ProviderCategory)) continue;
    const props = extra.inputSchema?.properties || {};
    const supportsInlineAudio = Boolean(
      extra.supportsInlineAudio ??
        (props.audio_base64 || props.audio_asset_id || props.reference_asset_id || props.audio),
    );
    list.push({
      operation: extra.name,
      category: extra.category as ProviderCategory,
      description: extra.description || '',
      job: Boolean(extra.job),
      canonical: false,
      parametersSchema: (extra.inputSchema as Record<string, unknown>) || {
        type: 'object',
        properties: {},
      },
      ...(supportsInlineAudio ? { supportsInlineAudio: true } : {}),
    });
  }
  return list;
}

export function parsePrefixedAssetId(id: string): { owner: string; raw: string } | null {
  const m = PREFIXED_ID.exec(id);
  return m ? { owner: m[1], raw: m[2] } : null;
}

export function stripPrefixForProvider(providerId: string, value: string): string {
  const m = PREFIXED_ID.exec(value);
  return m && m[1] === providerId ? m[2] : value;
}

export function redactInfo(providerId: string, info: unknown): Record<string, unknown> | undefined {
  if (!info || typeof info !== 'object' || Array.isArray(info)) return undefined;
  const visited = new WeakSet<object>();
  function redact(value: unknown, depth: number): unknown {
    if (!value || typeof value !== 'object')
      return depth === 1 &&
        typeof value === 'string' &&
        /^(?:job|asset|artifact)_[A-Za-z0-9_-]+$/.test(value)
        ? `${providerId}__${value}`
        : value;
    if (depth >= 16 || visited.has(value)) return null;
    visited.add(value);
    const result = Array.isArray(value)
      ? value.map((v) => redact(v, depth + 1))
      : Object.fromEntries(
          Object.entries(value)
            .filter(
              ([k]) =>
                !/^(?:key|api_key|apikey|authorization|token|secret|password|local_path)$/i.test(k),
            )
            .map(([k, v]) => [k, redact(v, depth + 1)]),
        );
    visited.delete(value);
    return result;
  }
  const out = redact(info, 0) as Record<string, unknown>;
  return Object.keys(out).length ? out : undefined;
}

export async function normalizeArtifacts(
  artifacts: ProviderArtifact[] | undefined,
): Promise<ProviderRuntimeArtifact[] | undefined> {
  if (!artifacts?.length) return undefined;
  const out: ProviderRuntimeArtifact[] = [];
  for (const a of artifacts) {
    let data = a.data;
    if (!data && a.body) data = Buffer.from(await a.body.arrayBuffer());
    const kind = (
      ['image', 'video', 'audio', 'text', 'file'].includes(String(a.kind || '')) ? a.kind : 'file'
    ) as ProviderRuntimeArtifact['kind'];
    out.push({
      ...(a.remoteId ? { remoteId: a.remoteId } : {}),
      kind,
      ...(a.mime ? { mime: a.mime } : {}),
      ...(a.ext ? { ext: a.ext } : {}),
      ...(a.url ? { url: a.url } : {}),
      ...(data ? { data } : {}),
      ...(a.media && typeof a.media === 'object'
        ? { media: a.media as Record<string, unknown> }
        : typeof a.media === 'string'
          ? { media: { raw: a.media } }
          : {}),
    });
  }
  return out.length ? out : undefined;
}

export function supportsManagedVoiceFor(kind: ProtocolDriver, cat: ProviderCatalog): boolean {
  if (typeof cat.supportsManagedVoice === 'boolean') return cat.supportsManagedVoice;
  if (typeof kind.supportsManagedVoice === 'boolean') return kind.supportsManagedVoice;
  const speechProps = cat.schemas?.generate_speech?.properties || {};
  return Boolean(speechProps.references || cat.schemas?.register_voice);
}

export function buildCanonicalRawFields(req: ProviderRuntimeInvocation): Record<string, unknown> {
  const raw: Record<string, unknown> = { request_id: req.requestId };
  const assign: Array<[string, unknown]> = [
    ['prompt', req.inputs.prompt],
    ['negative_prompt', req.inputs.negativePrompt],
    ['text', req.inputs.text],
    ['voice', req.inputs.voice],
    ['aspect_ratio', req.parameters.aspectRatio],
    ['size', req.parameters.size],
    ['n', req.parameters.n],
    ['seed', req.parameters.seed],
    ['duration_seconds', req.parameters.durationSeconds],
    ['resolution', req.parameters.resolution],
    ['fps', req.parameters.fps],
    ['generate_audio', req.parameters.generateAudio],
    ['speed', req.parameters.speed],
    ['format', req.parameters.format],
  ];
  for (const [k, v] of assign) if (v !== undefined) raw[k] = v;
  if (req.inputs.assets?.length) {
    const first = req.inputs.assets.find((a) => a.role === 'first_frame');
    const last = req.inputs.assets.find((a) => a.role === 'last_frame');
    const refs = req.inputs.assets.filter(
      (a) => a.role !== 'first_frame' && a.role !== 'last_frame',
    );
    if (first) raw.first_frame_asset_id = first;
    if (last) raw.last_frame_asset_id = last;
    if (refs.length) raw.reference_asset_ids = refs;
  }
  return raw;
}

export function resolveInvocationChain<T extends ProviderConfig>(opts: {
  all: T[];
  pinnedId?: string;
  pinned?: T;
  allowFallback: boolean;
  catKey?: ProviderCategory;
  preferred?: PreferredModelEntry;
  preferredModels?: Partial<Record<ProviderCategory, PreferredModelEntry>>;
  effRoutes: Partial<Record<ProviderCategory, string[]>>;
  packCategories: readonly ProviderCategory[];
}): T[] {
  const { all, pinnedId, pinned, allowFallback, catKey, preferred, effRoutes, packCategories } =
    opts;
  const preferredModels =
    catKey && preferred ? { ...opts.preferredModels, [catKey]: preferred } : opts.preferredModels;
  const view = { effective: effRoutes, preferredModels };
  const isPinned = Boolean(pinnedId && pinned);
  const categories = catKey ? [catKey] : isPinned ? [] : packCategories;
  const byId = new Map(all.map((p) => [p.id, p]));
  const chain: T[] = isPinned && pinned ? [pinned] : [];
  const seen = new Set(chain.map((p) => p.id));
  for (const category of categories) {
    for (const id of providerRouteIds(view, category)) {
      const provider = byId.get(id);
      if (provider && !seen.has(id)) {
        seen.add(id);
        chain.push(provider);
      }
    }
  }
  return allowFallback ? chain : chain.slice(0, 1);
}

export function buildKindView(
  k: ProtocolDriver,
  categories: string[],
  supportsCategory: (kind: ProtocolDriver, cat: string) => boolean,
) {
  return {
    id: k.id,
    label: k.label,
    description: k.description || '',
    fields: k.fields || [],
    models: Object.fromEntries(
      Object.entries(k.models || {}).filter(([c]) => categories.includes(c)),
    ),
    categories: k.catalog ? null : categories.filter((c) => supportsCategory(k, c)),
  };
}

export function buildCategoryCatalog(
  categories: string[],
  builtin: ReadonlyArray<{ id: string; label: string; summary: string }>,
  categoryMeta?: Record<string, { label?: string; summary?: string }>,
) {
  return categories.map((id) => {
    const cMeta = categoryMeta?.[id];
    const base = builtin.find((c) => c.id === id);
    return {
      id,
      label: cMeta?.label || base?.label || id,
      summary: cMeta?.summary || base?.summary || '',
    };
  });
}

export async function prepareExtraInvocationArgs(opts: {
  providerRuntimeId: string;
  req: ProviderRuntimeInvocation;
  kind: ProtocolDriver;
  io: ProviderIO;
  cat: ProviderCatalog;
  scopedOpts: Record<string, unknown>;
}): Promise<ProviderToolArgs> {
  const { providerRuntimeId, req, kind, io, cat, scopedOpts } = opts;
  const extraDef = (cat.extras || []).find((x) => x.name === req.operation);
  const props = (cat.schemas?.[req.operation]?.properties ||
    extraDef?.inputSchema?.properties ||
    {}) as Record<string, { type?: string }>;
  const out: ProviderToolArgs = {
    ...(req.requestId ? { request_id: req.requestId } : {}),
    ...(req.inputs.extra || {}),
    ...scopedOpts,
  };
  if (req.inputs.text !== undefined && out.text === undefined) out.text = req.inputs.text;
  if (req.inputs.prompt !== undefined && out.prompt === undefined) out.prompt = req.inputs.prompt;
  const audio =
    req.inputs.assets?.find((a) => a.kind === 'audio' || a.role === 'audio') ||
    req.inputs.assets?.[0];
  if (audio) {
    const b64 = () =>
      audio.data
        ? Buffer.from(audio.data).toString('base64')
        : audio.abs
          ? fs.readFileSync(audio.abs).toString('base64')
          : '';
    if (props.audio_base64) out.audio_base64 = b64();
    else if (props.audio_asset_id || props.reference_asset_id) {
      const field = props.audio_asset_id ? 'audio_asset_id' : 'reference_asset_id';
      if (!audio.abs)
        throw err(
          400,
          audio.data
            ? '该服务商需要先上传音频文件（缺少文件路径）'
            : `音频素材缺少路径：${audio.id}`,
        );
      if (!kind.importAsset && !kind.uploadAsset)
        throw err(400, `「${providerRuntimeId}」不支持上传音频素材`);
      const up = kind.uploadAsset
        ? await kind.uploadAsset(io, {
            kind: 'audio',
            abs: audio.abs,
            mime: audio.mime || 'audio/wav',
            rel: audio.rel,
          })
        : await kind.importAsset!(io, { kind: 'audio', abs: audio.abs, rel: audio.rel }).then(
            (r) => ({
              remote: r.id,
            }),
          );
      out[field] = up.remote;
    } else if (props.audio) out.audio = b64();
  }
  return out;
}

export async function resolveCanonicalInvocationArgs(opts: {
  req: ProviderRuntimeInvocation;
  kind: ProtocolDriver;
  io: ProviderIO;
  cat: ProviderCatalog;
  chosenModel?: string;
  scopedOpts: Record<string, unknown>;
  assetFields: readonly string[];
  toAsset: (asset: ProviderRuntimeAssetInput) => Promise<ProviderAsset>;
}): Promise<{ args: ProviderToolArgs; ignoredParameters: string[]; warnings: ProviderWarning[] }> {
  const { req, kind, io, cat, chosenModel, scopedOpts, assetFields, toAsset } = opts;
  const { CORE_PARAMETER_KEYS, inferGenerationMode, applyParameterPolicy } = await import(
    './parameters.ts'
  );
  const ignoredParameters: string[] = [];
  const warnings: ProviderWarning[] = [];
  const sup = new Set(cat.supports?.[req.operation] || []);
  const mode = inferGenerationMode(req.operation, {
    assets: req.inputs.assets,
    voice: req.inputs.voice,
  });
  const resolvedSchema = kind.resolveSchema
    ? await Promise.resolve()
        .then(() =>
          kind.resolveSchema!(io, {
            operation: req.operation,
            model: chosenModel,
            mode,
            catalog: cat,
          }),
        )
        .catch(() => null)
    : null;
  const rawFields = buildCanonicalRawFields(req);
  const hasCanonicalRule = Boolean(
    resolvedSchema?.rules?.some((r) => (CORE_PARAMETER_KEYS as readonly string[]).includes(r.key)),
  );
  if (!kind.ownsParameterPolicy && resolvedSchema?.rules?.length && hasCanonicalRule) {
    const policy = applyParameterPolicy({
      rules: resolvedSchema.rules,
      coreArgs: rawFields,
      strictParameters: Boolean(req.parameters.strictParameters),
    });
    warnings.push(...policy.warnings);
    Object.assign(rawFields, policy.applied);
    for (const w of policy.warnings) {
      if (w.code === 'unsupported') {
        if (!ignoredParameters.includes(w.field)) ignoredParameters.push(w.field);
        delete rawFields[w.field];
      }
    }
  }
  const kept: Array<[string, unknown]> = [];
  for (const [k, v] of Object.entries(rawFields)) {
    if (v === undefined || v === '' || (Array.isArray(v) && v.length === 0)) continue;
    if (!sup.has(k) && !['request_id', 'prompt', 'text'].includes(k)) {
      if (!ignoredParameters.includes(k)) {
        ignoredParameters.push(k);
        warnings.push({ code: 'unsupported', field: k, requested: v });
      }
      continue;
    }
    kept.push([k, v]);
  }
  if (req.parameters.strictParameters && warnings.some((w) => w.code === 'unsupported')) {
    throw err(400, `严格参数校验未通过：${warnings.map((w) => w.field).join('、')}`, {
      code: 'UNSUPPORTED_PARAMETERS',
      warnings,
      retryableOnFallback: true,
    });
  }
  const out: ProviderToolArgs = {};
  for (const [k, v] of kept) {
    out[k] = assetFields.includes(k)
      ? Array.isArray(v)
        ? await Promise.all((v as ProviderRuntimeAssetInput[]).map(toAsset))
        : await toAsset(v as ProviderRuntimeAssetInput)
      : v;
  }
  if (Object.keys(scopedOpts).length) out.options = scopedOpts;
  if (req.parameters.providerOptions) out.providerOptions = req.parameters.providerOptions;
  if (req.parameters.strictParameters) out.strictParameters = true;
  return { args: out, ignoredParameters, warnings };
}

export function mergeV1Providers(
  rawProviders: unknown,
  cleaned: ProviderConfig[],
  keyRefOf: (id: string) => string,
): ProviderConfig[] {
  if (!Array.isArray(rawProviders)) return cleaned;
  return cleaned.map((p) => {
    const orig = (rawProviders as Array<Record<string, unknown>>).find(
      (o) => o && typeof o === 'object' && o.id === p.id,
    );
    return p.unavailable && orig
      ? ({ ...orig, keyRef: p.keyRef || keyRefOf(p.id) } as ProviderConfig)
      : p;
  });
}

export function computeEffectiveModels(
  providers: ProviderConfig[],
  overrides: ProviderModelOverrides,
  categories: string[],
): Record<string, ProviderModelSelection> {
  const out: Record<string, ProviderModelSelection> = {};
  for (const p of providers) {
    const m = Object.fromEntries(
      Object.entries({ ...(p.models || {}), ...(overrides[p.id] || {}) }).filter(([c]) =>
        categories.includes(c),
      ),
    );
    if (Object.keys(m).length) out[p.id] = m;
  }
  return out;
}

export function cleanScopedModels(
  raw: unknown,
  ids: Set<string>,
  categories: string[],
  options: { strict?: boolean } = {},
): ProviderModelOverrides | null {
  if (options.strict !== false && (!raw || typeof raw !== 'object' || Array.isArray(raw)))
    throw err(400, 'models 要是对象');
  if (
    options.strict !== false &&
    Object.values((raw as Record<string, unknown>) || {}).some(
      (v) =>
        v &&
        typeof v === 'object' &&
        !Array.isArray(v) &&
        Object.keys(v as Record<string, unknown>).some((c) => !categories.includes(c)),
    )
  )
    throw err(400, '模型类别不属于当前包');
  const clean = cleanModelOverrides(raw, ids, categories, options);
  return (
    clean &&
    Object.fromEntries(
      Object.entries(clean).map(([id, m]) => [
        id,
        Object.fromEntries(Object.entries(m).filter(([c]) => categories.includes(c))),
      ]),
    )
  );
}

export function computeProviderSettingsNext(opts: {
  body: Record<string, unknown>;
  currentProviders: ProviderConfig[];
  currentFallbackRoutes: Record<string, string[]>;
  categories: string[];
  hasKind: (kindId: string) => boolean;
  supportsRoute: (p: ProviderConfig, category: string) => boolean;
  cleanProvider: (raw: unknown) => ProviderConfig;
}): { providers: ProviderConfig[]; routes: Record<string, string[]> } {
  const {
    body: b,
    currentProviders,
    currentFallbackRoutes,
    categories,
    hasKind,
    cleanProvider,
  } = opts;
  let providers: ProviderConfig[] = currentProviders;
  if (b.providers !== undefined) {
    if (!Array.isArray(b.providers)) throw err(400, 'providers 要是服务商数组');
    providers = b.providers.map((raw) => {
      const input =
        raw && typeof raw === 'object' && !Array.isArray(raw)
          ? (raw as Record<string, unknown>)
          : {};
      const old =
        typeof input.id === 'string' ? currentProviders.find((c) => c.id === input.id) : undefined;
      const oldMissing =
        old?.unavailable && !hasKind(old.kind === 'host-service' ? 'custom' : old.kind);
      return oldMissing && old && input.kind === old.kind ? old : cleanProvider(raw);
    });
  }
  if (new Set(providers.map((p) => p.id)).size !== providers.length)
    throw err(400, '服务商 id 重复');
  const ids = new Set(providers.map((p) => p.id));
  const existingIds = new Set(currentProviders.map((p) => p.id));
  const added = providers.filter((p) => !existingIds.has(p.id));
  const rawRoutes = Object.hasOwn(b, 'fallbackRoutes') ? b.fallbackRoutes : b.routes;
  const base =
    rawRoutes !== undefined
      ? rawRoutes
      : Object.fromEntries(
          categories.map((c) => [
            c,
            [
              ...new Set([
                ...(currentFallbackRoutes[c] || []).filter((id) => ids.has(id)),
                ...added.filter((p) => opts.supportsRoute(p, c)).map((p) => p.id),
              ]),
            ],
          ]),
        );
  return { providers, routes: cleanRoutes(base, ids, categories) };
}

export function applyProviderOverridePatch(opts: {
  body: Record<string, unknown>;
  ids: Set<string>;
  categories: string[];
  existing: Record<string, unknown>;
}): Record<string, unknown> {
  const { body: b, ids, categories, existing } = opts;
  const hasRoutes =
    Object.prototype.hasOwnProperty.call(b, 'routes') ||
    Object.prototype.hasOwnProperty.call(b, 'fallbackRoutes');
  const hasModels = Object.prototype.hasOwnProperty.call(b, 'models');
  const hasPref = Object.prototype.hasOwnProperty.call(b, 'preferredModels');
  if (!hasRoutes && !hasModels && !hasPref)
    throw err(400, '要给 fallbackRoutes / routes / preferredModels / models');
  const rawRoutesVal = Object.prototype.hasOwnProperty.call(b, 'fallbackRoutes')
    ? b.fallbackRoutes
    : b.routes;
  const nextRoutes = hasRoutes
    ? rawRoutesVal === null
      ? null
      : cleanRoutes(rawRoutesVal, ids, categories, { partial: true })
    : undefined;
  const nextModels = hasModels
    ? b.models === null
      ? null
      : cleanScopedModels(b.models, ids, categories)
    : undefined;
  const nextPref = hasPref
    ? b.preferredModels === null
      ? null
      : cleanPreferredModels(b.preferredModels, ids, categories)
    : undefined;
  const gen = { ...existing };
  if (nextRoutes !== undefined) {
    if (nextRoutes && Object.keys(nextRoutes).length) {
      gen.fallbackRoutes = nextRoutes;
      gen.routes = nextRoutes;
    } else {
      delete gen.fallbackRoutes;
      delete gen.routes;
    }
  }
  if (nextModels !== undefined) {
    if (nextModels && Object.keys(nextModels).length) gen.models = nextModels;
    else delete gen.models;
  }
  if (nextPref !== undefined) {
    if (nextPref && Object.keys(nextPref).length) gen.preferredModels = nextPref;
    else delete gen.preferredModels;
  }
  return gen;
}
