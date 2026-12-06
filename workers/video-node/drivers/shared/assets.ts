import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { EXT_MIME, err } from './http.ts';
import type {
  AssetTransportSpec,
  JsonSchema,
  ParameterRule,
  ProviderAsset,
  ProviderIO,
  UploadedAssetInfo,
} from './types.ts';

export const DEFAULT_MAX_INLINE_BYTES = 256 * 1024;
type AssetIO = ProviderIO & {
  signal?: AbortSignal;
  /** Bind the underlying HTTP client independently of the invoking task. */
  withUploadSignal?: (signal: AbortSignal) => ProviderIO;
};
interface SharedUpload {
  sharedCtrl: AbortController;
  promise: Promise<UploadedAssetInfo>;
  activeWaiters: number;
}
const uploads = new Map<string, SharedUpload>();

async function waitForUpload(entry: SharedUpload, signal?: AbortSignal) {
  entry.activeWaiters++;
  let onAbort: (() => void) | undefined;
  try {
    if (!signal) return await entry.promise;
    const canceled = new Promise<never>((_, reject) => {
      onAbort = () => {
        if (--entry.activeWaiters === 0) entry.sharedCtrl.abort(signal.reason);
        reject(signal.reason);
      };
      if (signal.aborted) onAbort();
      else signal.addEventListener('abort', onAbort, { once: true });
    });
    return await Promise.race([canceled, entry.promise]);
  } finally {
    if (onAbort) signal?.removeEventListener('abort', onAbort);
    if (!signal?.aborted) entry.activeWaiters--;
  }
}

export interface AssetUploadCacheEntry {
  remote: string;
  remoteId?: string;
  expiresAt?: number;
  mtimeMs: number;
  sha256: string;
}

export function computeAssetSha256(abs?: string, data?: Buffer | Uint8Array): string {
  const h = createHash('sha256');
  if (data) {
    h.update(data);
    return h.digest('hex');
  }
  if (!abs || !fs.existsSync(abs)) return '';
  h.update(fs.readFileSync(abs));
  return h.digest('hex');
}

export function assetDataUri(asset: {
  id: string;
  abs?: string;
  mime?: string;
  data?: Buffer | Uint8Array;
}): string {
  const mime = asset.mime || 'application/octet-stream';
  if (asset.data) {
    return `data:${mime};base64,${Buffer.from(asset.data).toString('base64')}`;
  }
  if (!asset.abs || !fs.existsSync(asset.abs)) {
    throw err(400, `素材缺少内容：${asset.id}`);
  }
  return `data:${mime};base64,${fs.readFileSync(asset.abs).toString('base64')}`;
}

export async function prepareAssetForDriver({
  io,
  asset,
  transport,
  uploadFn,
  cache,
  cachePrefix = '',
  now = Date.now(),
}: {
  io: AssetIO;
  asset: ProviderAsset;
  transport: AssetTransportSpec;
  uploadFn?: (
    io: ProviderIO & { signal: AbortSignal },
    input: { kind: string; abs?: string; data?: Buffer | Uint8Array; mime: string; rel?: string },
  ) => Promise<UploadedAssetInfo>;
  cache?: Map<string, AssetUploadCacheEntry>;
  cachePrefix?: string;
  now?: number;
}): Promise<ProviderAsset> {
  if (asset.remote) return asset;
  const abs = asset.abs;
  const mime =
    asset.mime ||
    (abs ? EXT_MIME[abs.slice(abs.lastIndexOf('.')).toLowerCase()] : '') ||
    'application/octet-stream';

  let size = asset.size ?? asset.data?.byteLength;
  let mtimeMs = 0;
  if (abs && fs.existsSync(abs)) {
    const st = fs.statSync(abs);
    if (size === undefined) size = st.size;
    mtimeMs = st.mtimeMs;
  }

  const dataUri = () => assetDataUri({ id: asset.id, abs, mime, data: asset.data });
  const desc: ProviderAsset = {
    ...asset,
    mime,
    ...(size !== undefined ? { size } : {}),
    dataUri,
  };

  const inlineLimit = transport.maxInlineBytes ?? DEFAULT_MAX_INLINE_BYTES;
  const uploadLimit = transport.maxUploadBytes ?? Infinity;
  const fileSize = size ?? 0;

  const canInline =
    transport.mode === 'inline-only' || (transport.mode === 'hybrid' && fileSize <= inlineLimit);

  if (canInline) {
    if (transport.maxInlineBytes !== undefined && fileSize > transport.maxInlineBytes) {
      throw err(
        400,
        `素材「${asset.rel || asset.id}」大小 ${(fileSize / 1024).toFixed(0)} KiB 超过内联上限 ${(transport.maxInlineBytes / 1024).toFixed(0)} KiB`,
      );
    }
    desc.remote = dataUri();
    return desc;
  }

  if (fileSize > uploadLimit) {
    throw err(
      400,
      `素材「${asset.rel || asset.id}」大小 ${(fileSize / (1024 * 1024)).toFixed(1)} MiB 超过上传上限 ${(uploadLimit / (1024 * 1024)).toFixed(1)} MiB`,
    );
  }

  if (!uploadFn) {
    throw err(
      400,
      `服务商「${io.p.label}」未提供上传端点，无法传输大素材「${asset.rel || asset.id}」`,
    );
  }

  const credHash = createHash('sha256')
    .update(io.key || '')
    .digest('hex')
    .slice(0, 16);
  io.signal?.throwIfAborted();
  const data =
    asset.data ?? (abs ? await fs.promises.readFile(abs, { signal: io.signal }) : undefined);
  io.signal?.throwIfAborted();
  const sha = computeAssetSha256(undefined, data);
  const ck = JSON.stringify([
    cachePrefix,
    io.p.id,
    io.p.kind,
    io.p.base,
    io.p.queueBase,
    credHash,
    sha || asset.id,
  ]);
  const hit = cache?.get(ck);
  if (cache && hit && (!hit.expiresAt || hit.expiresAt > now)) {
    cache.delete(ck);
    cache.set(ck, hit);
    desc.remote = hit.remote;
    desc.expiresAt = hit.expiresAt;
    return desc;
  }

  let pending = uploads.get(ck);
  if (!pending || pending.sharedCtrl.signal.aborted) {
    const sharedCtrl = new AbortController();
    const signal = sharedCtrl.signal;
    const promise = Promise.resolve().then(() => {
      signal.throwIfAborted();
      return uploadFn(
        { ...(io.withUploadSignal?.(signal) ?? io), signal },
        {
          kind: asset.kind || 'image',
          ...(abs ? { abs } : {}),
          ...(data ? { data } : {}),
          mime,
          ...(asset.rel ? { rel: asset.rel } : {}),
        },
      );
    });
    pending = { sharedCtrl, promise, activeWaiters: 0 };
    uploads.set(ck, pending);
  }
  try {
    const uploaded = await waitForUpload(pending, io.signal);
    desc.remote = uploaded.remote;
    desc.expiresAt = uploaded.expiresAt;
    cache?.delete(ck);
    cache?.set(ck, {
      remote: uploaded.remote,
      remoteId: uploaded.remoteId,
      expiresAt: uploaded.expiresAt,
      mtimeMs,
      sha256: sha,
    });
    while (cache && cache.size > 256) cache.delete(cache.keys().next().value!);
    return desc;
  } finally {
    if (!pending.activeWaiters && uploads.get(ck) === pending) uploads.delete(ck);
  }
}

/** Resolve a JSON Pointer $ref against root OpenAPI/JSON Schema document. */
export function resolveJsonSchemaRef(
  rootDoc: Record<string, unknown>,
  node: unknown,
  seen = new Set<string>(),
): JsonSchema {
  if (!node || typeof node !== 'object' || Array.isArray(node)) return {};
  const obj = node as JsonSchema;
  if (typeof obj.$ref === 'string' && obj.$ref.startsWith('#/')) {
    if (seen.has(obj.$ref)) return {};
    seen.add(obj.$ref);
    const parts = obj.$ref
      .slice(2)
      .split('/')
      .map((s) => s.replace(/~1/g, '/').replace(/~0/g, '~'));
    let cur: unknown = rootDoc;
    for (const part of parts) {
      if (!cur || typeof cur !== 'object' || Array.isArray(cur)) {
        cur = undefined;
        break;
      }
      cur = (cur as Record<string, unknown>)[part];
    }
    const resolved = resolveJsonSchemaRef(rootDoc, cur, seen);
    const { $ref: _r, ...rest } = obj;
    return { ...resolved, ...rest };
  }
  return obj;
}

/** Flatten Cog-style `allOf: [{ $ref }]` and nested `$ref` properties into a flat JsonSchema. */
export function flattenCogSchema(
  rootDoc: Record<string, unknown>,
  schemaNode: unknown,
): JsonSchema {
  let resolved = resolveJsonSchemaRef(rootDoc, schemaNode);
  if (Array.isArray(resolved.allOf) && resolved.allOf.length) {
    let merged: JsonSchema = { ...resolved };
    delete merged.allOf;
    for (const branch of resolved.allOf) {
      const sub = flattenCogSchema(rootDoc, branch);
      merged = {
        ...sub,
        ...merged,
        properties: { ...(sub.properties || {}), ...(merged.properties || {}) },
        required: [...new Set([...(sub.required || []), ...(merged.required || [])])],
        ...(merged.enum || sub.enum ? { enum: merged.enum || sub.enum } : {}),
        ...(merged.type || sub.type ? { type: merged.type || sub.type } : {}),
      };
    }
    resolved = merged;
  }
  if (resolved.properties && typeof resolved.properties === 'object') {
    const props: Record<string, JsonSchema> = {};
    for (const [k, v] of Object.entries(resolved.properties)) {
      props[k] = flattenCogSchema(rootDoc, v);
    }
    resolved = { ...resolved, properties: props };
  }
  if (resolved.items) {
    resolved = { ...resolved, items: flattenCogSchema(rootDoc, resolved.items) };
  }
  return resolved;
}

/** Convert an OpenAPI / Cog Input schema into sorted ParameterRule[]. */
export function openApiToParameterRules(
  rootDoc: Record<string, unknown>,
  inputSchema: unknown,
): { flatSchema: JsonSchema; rules: ParameterRule[] } {
  const flatSchema = flattenCogSchema(rootDoc, inputSchema);
  const props = flatSchema.properties || {};
  const reqSet = new Set(flatSchema.required || []);
  const rules: ParameterRule[] = [];

  for (const [key, rawProp] of Object.entries(props)) {
    const prop = flattenCogSchema(rootDoc, rawProp);
    const rawType = Array.isArray(prop.type) ? prop.type[0] : prop.type;
    const type = (
      ['string', 'integer', 'number', 'boolean', 'array', 'object'].includes(String(rawType))
        ? rawType
        : prop.enum
          ? typeof prop.enum[0] === 'number'
            ? 'number'
            : 'string'
          : 'string'
    ) as ParameterRule['type'];

    const orderVal = (prop as Record<string, unknown>)['x-order'];
    rules.push({
      key,
      type,
      ...(typeof prop.title === 'string' ? { label: prop.title } : {}),
      ...(Array.isArray(prop.enum) ? { enum: prop.enum } : {}),
      ...(typeof prop.minimum === 'number' ? { min: prop.minimum } : {}),
      ...(typeof prop.maximum === 'number' ? { max: prop.maximum } : {}),
      ...(prop.default !== undefined ? { default: prop.default } : {}),
      ...(reqSet.has(key) ? { required: true } : {}),
      ...(typeof orderVal === 'number' ? { order: orderVal } : {}),
      ...(typeof prop.description === 'string' ? { description: prop.description } : {}),
    });
  }

  rules.sort((a, b) => (a.order ?? 999) - (b.order ?? 999) || a.key.localeCompare(b.key));
  return { flatSchema, rules };
}
