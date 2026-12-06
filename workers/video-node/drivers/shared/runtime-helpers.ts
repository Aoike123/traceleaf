import fs from 'node:fs';
import { createHash } from 'node:crypto';
import { readBodyBytes } from '../../src/shared/http-body-bytes.ts';
import { prepareAssetForDriver, type AssetUploadCacheEntry } from './assets.ts';
import {
  buildCapabilitiesList,
  cleanRoutes,
  mergeV1Providers,
  normalizeArtifacts,
  normalizeModels,
  parsePrefixedAssetId,
  redactInfo,
  supportsManagedVoiceFor,
  type PreferredModelEntry,
} from './config.ts';
import {
  err,
  errorMessage,
  errorRecord,
  errorStatus,
  makeHttp,
  isLoopbackBase,
  guardedTransfer,
  type HttpClient,
  type HttpOptions,
} from './http.ts';
import type {
  ProtocolDriver,
  ProviderAsset,
  ProviderCatalog,
  ProviderConfig,
  ProviderIO,
  ProviderModels,
  ProviderPollResult,
  ProviderSubmitResult,
  ProviderToolArgs,
  ProviderWarning,
} from './types.ts';
import {
  normalizeProviderJobState,
  type ProviderCategory,
  type ProviderJobState,
  type ProviderRuntimeAssetInput,
  type ProviderRuntimeInvocation,
  type ProviderRuntimeJobResult,
} from '../../src/shared/provider-runtime.ts';

export function filterCatalogByCategories(
  cat: ProviderCatalog,
  cats: readonly string[],
  canonicalCategoryOf: (op: string) => string | undefined,
): ProviderCatalog {
  return {
    ...cat,
    supports: Object.fromEntries(
      Object.entries(cat.supports || {}).filter(([n]) =>
        cats.includes(canonicalCategoryOf(n) || ''),
      ),
    ),
    extras: (cat.extras || []).filter((x) => cats.includes(x.category)),
    models: Object.fromEntries(Object.entries(cat.models || {}).filter(([c]) => cats.includes(c))),
    ...(cat.categories ? { categories: cat.categories.filter((c) => cats.includes(c)) } : {}),
  };
}

export function resolveInvokeModelAndNotes(opts: {
  preferredModel?: string;
  effectiveModel?: string;
  agentModelToken: string;
  requestedModel?: string;
  kindHasCatalog: boolean;
  catalogModels?: ProviderModels;
  resolvedCategory: ProviderCategory;
}): { chosenModel?: string; ignoredModel?: string; chosenLabel: string } {
  const {
    preferredModel,
    effectiveModel,
    agentModelToken,
    requestedModel,
    kindHasCatalog,
    catalogModels,
    resolvedCategory,
  } = opts;
  const chosen = String(preferredModel || effectiveModel || '').trim();
  const allowAgent = chosen === agentModelToken;
  const reqM = typeof requestedModel === 'string' ? requestedModel.trim() || undefined : undefined;
  let chosenModel = allowAgent ? reqM : chosen || undefined;
  const ignoredModel = !allowAgent && reqM && reqM !== chosenModel ? reqM : undefined;
  if (!chosenModel) {
    chosenModel = kindHasCatalog
      ? undefined
      : catalogModels?.[resolvedCategory]?.[0]?.id || undefined;
  }
  return { chosenModel, ignoredModel, chosenLabel: chosen || chosenModel || '服务商默认' };
}

export function buildDegradedInfo(opts: {
  fallbackNotes: string[];
  ignoredModel?: string;
  chosenLabel: string;
  ignoredParameters: string[];
  providerLabel: string;
}): ProviderRuntimeJobResult['degraded'] {
  const { fallbackNotes, ignoredModel, chosenLabel, ignoredParameters, providerLabel } = opts;
  const notes = [...fallbackNotes];
  if (ignoredModel) {
    notes.push(`模型由项目设置选定为「${chosenLabel}」；指定模型「${ignoredModel}」已忽略`);
  }
  if (ignoredParameters.length) {
    notes.push(`「${providerLabel}」不支持 ${ignoredParameters.join('、')}，已忽略`);
  }
  if (!ignoredParameters.length && !ignoredModel && !notes.length) return undefined;
  return {
    ...(ignoredParameters.length ? { ignoredParameters } : {}),
    ...(ignoredModel ? { ignoredModel } : {}),
    ...(notes.length ? { notes } : {}),
  };
}

export function classifyInvokeFailure(opts: {
  error: unknown;
  attempted: boolean;
  allowFallback: boolean;
  providerId: string;
  providerLabel: string;
  operation: string;
  resolvedCategory: ProviderCategory;
  chosenModel?: string;
  degraded?: ProviderRuntimeJobResult['degraded'];
}): { ambiguousResult?: ProviderRuntimeJobResult; fallbackNote?: string; rethrow?: unknown } {
  const {
    error,
    attempted,
    allowFallback,
    providerId,
    providerLabel,
    operation,
    resolvedCategory,
    chosenModel,
    degraded,
  } = opts;
  const rec = errorRecord(error);
  const msg = errorMessage(error);
  if (attempted && rec?.ambiguous === true) {
    return {
      ambiguousResult: {
        providerId,
        providerLabel,
        operation,
        category: resolvedCategory,
        ...(chosenModel ? { model: chosenModel } : {}),
        state: 'unknown',
        ambiguous: true,
        error: msg,
        ...(degraded ? { degraded } : {}),
      },
    };
  }
  const status = errorStatus(error) ?? 0;
  const network = Boolean(rec?.network);
  const retryableFallback = rec?.retryableOnFallback === true && rec?.ambiguous !== true;
  const soft =
    retryableFallback ||
    (!attempted
      ? network ||
        status === 502 ||
        status === 504 ||
        status === 429 ||
        status === 503 ||
        /还没有 key|尚未配置密钥|没有注册|不可用/.test(msg)
      : (network && rec?.ambiguous === false) ||
        status === 429 ||
        (status === 503 && rec?.ambiguous === false));
  if (!allowFallback || !soft) return { rethrow: error };
  return { fallbackNote: `「${providerLabel}」不可用，降级：${msg}` };
}

export async function formatPollJobResult(opts: {
  providerId: string;
  providerLabel: string;
  operation: string;
  category: ProviderCategory;
  handle: string;
  res: ProviderPollResult;
}): Promise<ProviderRuntimeJobResult> {
  const { providerId, providerLabel, operation, category, handle, res } = opts;
  const artifacts = await normalizeArtifacts(res.artifacts);
  const info = redactInfo(providerId, res.info);
  return {
    jobId: `${providerId}__${res.jobId || handle}`,
    providerId,
    providerLabel,
    operation,
    category,
    handle,
    state: normalizeProviderJobState(res.state),
    ...(typeof res.progress === 'number' ? { progress: res.progress } : {}),
    ...(artifacts ? { artifacts } : {}),
    ...(res.error ? { error: res.error } : {}),
    ...(res.warnings ? { warnings: res.warnings } : {}),
    ...(info ? { info } : {}),
  };
}

export function formatCancelJobResult(
  providerId: string,
  rawResult: unknown,
): { state: ProviderJobState; error?: string; info?: Record<string, unknown> } {
  const r = rawResult as Record<string, unknown> | undefined;
  const rawState = r?.state || r?.status || r?.action;
  const state: ProviderJobState = rawState ? normalizeProviderJobState(rawState) : 'canceling';
  const info = redactInfo(providerId, r);
  return { state: state === 'unknown' ? 'canceling' : state, ...(info ? { info } : {}) };
}

export function formatCapabilitiesEntry(opts: {
  p: ProviderConfig;
  kind: ProtocolDriver;
  catalog: ProviderCatalog;
  packCategories: readonly ProviderCategory[];
  canonicalLookup: (
    op: string,
  ) => { category: string; description: string; schema: Record<string, unknown> } | undefined;
}) {
  const { p, kind, catalog, packCategories, canonicalLookup } = opts;
  const caps = buildCapabilitiesList(
    kind,
    catalog,
    packCategories,
    canonicalLookup,
    supportsManagedVoiceFor(kind, catalog),
  );
  const optionsDoc = Object.fromEntries(
    Object.entries(kind.optionsDoc || {}).filter(([c]) =>
      packCategories.includes(c as ProviderCategory),
    ),
  ) as Partial<Record<ProviderCategory, string>>;
  return {
    id: p.id,
    label: p.label,
    categories: [...new Set(caps.map((c) => c.category))],
    capabilities: caps,
    models: (catalog.models || {}) as Partial<
      Record<ProviderCategory, Array<{ id: string; label?: string; note?: string }>>
    >,
    ...(Object.keys(optionsDoc).length ? { optionsDoc } : {}),
  };
}

export function resolveEffectiveRoutes(
  categories: string[],
  globalRoutes: Record<string, string[]>,
  dirRoutes: Record<string, unknown> | null,
  ids: Set<string>,
): Record<string, string[]> {
  const o = dirRoutes || {};
  return Object.fromEntries(
    categories.map((c) => [
      c,
      Array.isArray(o[c])
        ? (o[c] as unknown[]).filter((id): id is string => typeof id === 'string' && ids.has(id))
        : globalRoutes[c] || [],
    ]),
  );
}

export async function parseJsonObjectBody(req: unknown): Promise<Record<string, unknown>> {
  const bytes = await readBodyBytes(req, 1e5);
  let parsed: unknown;
  try {
    parsed = JSON.parse(bytes.toString('utf8') || '{}');
  } catch {
    throw err(400, '请求体不是 JSON');
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw err(400, '请求体必须是 JSON 对象');
  }
  return parsed as Record<string, unknown>;
}

export interface ModelCacheEntry {
  at: number;
  credential?: string;
  value: {
    provider: string;
    models: ProviderModels;
    source: string;
    note?: string;
    error?: string;
    at: number;
  };
}

type ModelFlight = {
  generation: number;
  refresh: boolean;
  result: Promise<ModelCacheEntry['value']>;
};
type ModelRequests = { generation: number; flights: Map<string, ModelFlight> };
const modelRequests = new WeakMap<Map<string, unknown>, Map<string, ModelRequests>>();

export async function fetchProviderModelsCached(opts: {
  p: ProviderConfig;
  kind: ProtocolDriver;
  configured: boolean;
  categories: string[];
  refresh: boolean;
  cache: Map<string, ModelCacheEntry>;
  ttlMs: number;
  ioOf: () => Promise<ProviderIO>;
}) {
  const { p, kind, configured, categories, refresh, cache, ttlMs, ioOf } = opts;
  const filterM = (m: ProviderModels) =>
    Object.fromEntries(Object.entries(m).filter(([c]) => categories.includes(c))) as ProviderModels;
  const fallback = kind.models || {};
  if (!configured) {
    return {
      provider: p.id,
      models: filterM(normalizeModels(fallback, undefined, categories)),
      source: 'builtin',
      note: '尚未配置密钥：先显示预置清单，填好密钥后点「刷新」拉取最新清单',
    };
  }
  if (!kind.listModels) {
    return {
      provider: p.id,
      models: filterM(normalizeModels(fallback, undefined, categories)),
      source: 'builtin',
      note: kind.catalog ? '模型由服务商目录给出' : '这个类型没有模型列表接口',
    };
  }
  const ck = `${p.id}:${p.kind}:${p.base || ''}:${p.speechBase || ''}`;
  let requests = modelRequests.get(cache);
  if (!requests) modelRequests.set(cache, (requests = new Map()));
  let state = requests.get(ck);
  if (!state) requests.set(ck, (state = { generation: 0, flights: new Map() }));
  // Reserve the order before resolving credentials, which can itself complete out of order.
  const generation = ++state.generation;
  const failed = (e: unknown) => {
    const msg = errorMessage(e);
    return {
      provider: p.id,
      models: filterM(normalizeModels({}, fallback, categories)),
      source: 'builtin',
      note: `读取模型清单失败，显示内置清单：${msg}`,
      error: msg,
      at: Date.now(),
    };
  };
  let io: ProviderIO;
  try {
    io = await ioOf();
  } catch (e) {
    return failed(e);
  }
  const credential = createHash('sha256')
    .update(io.key || '')
    .digest('hex');
  const pending = state.flights.get(credential);
  if (pending && (!refresh || pending.refresh || pending.generation > generation)) {
    pending.generation = Math.max(pending.generation, generation);
    return pending.result;
  }
  const hit = cache.get(ck);
  if (
    !refresh &&
    hit?.credential === credential &&
    Date.now() - hit.at < (hit.value.error ? 15_000 : ttlMs)
  )
    return { ...hit.value, cached: true };

  const listModels = kind.listModels.bind(kind);
  const fetchModels = async () => {
    try {
      const r = await listModels(io);
      return {
        provider: p.id,
        models: filterM(normalizeModels(r?.models, fallback, categories)),
        source: r?.source || 'api',
        note: r?.note,
        at: Date.now(),
      };
    } catch (e) {
      return failed(e);
    }
  };
  const flight: ModelFlight = { generation, refresh, result: fetchModels() };
  state.flights.set(credential, flight);
  try {
    const value = await flight.result;
    if (
      modelRequests.get(cache) === requests &&
      flight.generation === state.generation &&
      (!value.error || !hit || hit.value.error)
    )
      cache.set(ck, { at: value.at, credential, value });
    return value;
  } finally {
    if (state.flights.get(credential) === flight) state.flights.delete(credential);
  }
}

export function readAndMigrateGlobalConfig(opts: {
  file: string;
  pack: string;
  categories: string[];
  keyRefOf: (id: string) => string;
  migratingFiles: Set<string>;
  migrate?: boolean;
  cleanProviders: (raw: unknown) => ProviderConfig[];
  writeGlobal: (cfg: {
    version: 1 | 2;
    providers: ProviderConfig[];
    routes: Record<string, string[]>;
    fallbackRoutes?: Record<string, string[]>;
  }) => void;
  readPlain: (p: string, max: number) => string;
  safePath: (p: string, dir?: boolean) => boolean;
  atomicWrite: (p: string, content: string) => void;
}) {
  const {
    file,
    pack,
    categories,
    keyRefOf,
    migratingFiles,
    cleanProviders,
    writeGlobal,
    readPlain,
    safePath,
    atomicWrite,
  } = opts;
  if (!safePath(file)) {
    const empty = Object.fromEntries(categories.map((c) => [c, []]));
    return {
      version: 2 as const,
      providers: [] as ProviderConfig[],
      routes: empty,
      fallbackRoutes: { ...empty },
    };
  }
  const rawText = readPlain(file, 1024 * 1024);
  const j = JSON.parse(rawText);
  if ((j?.version !== 1 && j?.version !== 2) || j.pack !== pack) {
    throw err(409, '包服务商配置身份不符');
  }
  const providers = cleanProviders(j.providers);
  const rawRoutes = j.version === 2 ? (j.fallbackRoutes ?? j.routes) : j.routes;
  const routes = cleanRoutes(rawRoutes, new Set(providers.map((p) => p.id)), categories, {
    strict: false,
  });
  if (j.version === 1 && opts.migrate !== false && !migratingFiles.has(file)) {
    migratingFiles.add(file);
    try {
      const bakFile = `${file}.v1.bak`;
      if (fs.existsSync(bakFile)) {
        let validBak = false;
        try {
          const st = fs.lstatSync(bakFile);
          if (!st.isSymbolicLink() && st.isFile()) {
            const bak = JSON.parse(readPlain(bakFile, 1024 * 1024));
            validBak = bak?.version === 1 && bak?.pack === pack;
          }
        } catch {
          validBak = false;
        }
        if (!validBak) throw err(409, '服务商配置 v1 备份冲突或已损坏');
      } else {
        safePath(bakFile);
        atomicWrite(bakFile, rawText);
        try {
          fs.chmodSync(bakFile, 0o600);
        } catch {
          /* ignore */
        }
      }
      const migrated = mergeV1Providers(j.providers, providers, keyRefOf);
      writeGlobal({ version: 2, providers: migrated, routes, fallbackRoutes: routes });
    } finally {
      migratingFiles.delete(file);
    }
  }
  return { version: 2 as const, providers, routes, fallbackRoutes: routes };
}

export function withSignal(io: ProviderIO, signal?: AbortSignal): ProviderIO {
  if (!signal) return io;
  signal.throwIfAborted();
  return {
    ...io,
    http: ((url: string, options?: HttpOptions) => {
      signal.throwIfAborted();
      return io.http(url, {
        ...options,
        signal: options?.signal ? AbortSignal.any([options.signal, signal]) : signal,
      } as Parameters<HttpClient>[1]);
    }) as HttpClient,
  };
}

export async function executeProviderInvocation<
  T extends ProviderConfig & { localId: string; pack: string },
>(opts: {
  req: ProviderRuntimeInvocation;
  signal?: AbortSignal;
  onBeforeDispatch?: (attempt: {
    providerId: string;
    model?: string;
    requestId: string;
  }) => void | Promise<void>;
  chain: T[];
  canonical?: { category: string; description: string; schema: Record<string, unknown> };
  packCategories: readonly ProviderCategory[];
  preferredModels?: Partial<Record<ProviderCategory, PreferredModelEntry>>;
  preferred?: PreferredModelEntry;
  effModels: Partial<Record<string, Partial<Record<ProviderCategory, string>>>>;
  agentModelToken: string;
  catalogFor: (p: T) => Promise<{ kind: ProtocolDriver; io: ProviderIO; catalog: ProviderCatalog }>;
  prepareArgs: (
    providerRuntimeId: string,
    req: ProviderRuntimeInvocation,
    kind: ProtocolDriver,
    io: ProviderIO,
    cat: ProviderCatalog,
    isCanonical: boolean,
    chosenModel?: string,
  ) => Promise<{
    args: ProviderToolArgs;
    ignoredParameters: string[];
    warnings: ProviderWarning[];
  }>;
}): Promise<ProviderRuntimeJobResult> {
  const {
    req,
    signal,
    onBeforeDispatch,
    chain,
    canonical,
    packCategories,
    preferredModels,
    effModels,
    agentModelToken,
    catalogFor,
    prepareArgs,
  } = opts;
  const fallbackNotes: string[] = [];
  for (const p of chain) {
    signal?.throwIfAborted();
    let attempted = false;
    let resolvedCategory: ProviderCategory =
      (canonical?.category as ProviderCategory) || packCategories[0];
    let chosenModel: string | undefined;
    let degraded: ProviderRuntimeJobResult['degraded'];
    try {
      const { kind, io, catalog } = await catalogFor(p);
      signal?.throwIfAborted();
      const extraDef = !canonical
        ? (catalog.extras || []).find((x) => x.name === req.operation)
        : undefined;
      if ((canonical && !catalog.supports?.[req.operation]) || (!canonical && !extraDef)) {
        fallbackNotes.push(`「${p.label}」不支持 ${req.operation}，跳过`);
        continue;
      }
      if (extraDef) {
        if (!packCategories.includes(extraDef.category as ProviderCategory)) {
          throw err(403, '服务商调用不属于此功能模块的能力范围');
        }
        resolvedCategory = extraDef.category as ProviderCategory;
      }
      if (
        req.operation === 'generate_speech' &&
        req.inputs.voice &&
        !supportsManagedVoiceFor(kind, catalog)
      ) {
        throw err(400, '所选服务不支持样音合成，不能退回服务商音色');
      }
      const preferred = preferredModels?.[resolvedCategory] ?? opts.preferred;
      const pick = resolveInvokeModelAndNotes({
        preferredModel: preferred?.providerId === p.id ? preferred.model : undefined,
        effectiveModel: effModels?.[p.id]?.[resolvedCategory],
        agentModelToken,
        requestedModel: req.providerSelection?.model,
        kindHasCatalog: Boolean(kind.catalog),
        catalogModels: catalog.models,
        resolvedCategory,
      });
      chosenModel = pick.chosenModel;
      const { args, ignoredParameters, warnings } = await prepareArgs(
        p.id,
        req,
        kind,
        io,
        catalog,
        Boolean(canonical),
        chosenModel,
      );
      signal?.throwIfAborted();
      degraded = buildDegradedInfo({
        fallbackNotes,
        ignoredModel: pick.ignoredModel,
        chosenLabel: pick.chosenLabel,
        ignoredParameters,
        providerLabel: p.label,
      });
      let dispatched = false;
      const dispatchIo: ProviderIO = {
        ...io,
        http: (async (url: string, options?: HttpOptions) => {
          signal?.throwIfAborted();
          if (!options?.preflight && !dispatched) {
            dispatched = true;
            await onBeforeDispatch?.({
              providerId: p.id,
              ...(chosenModel ? { model: chosenModel } : {}),
              requestId: req.requestId,
            });
          }
          signal?.throwIfAborted();
          if (!options?.preflight) attempted = true;
          return io.http(url, options as Parameters<typeof io.http>[1]);
        }) as HttpClient,
      };
      let res: ProviderSubmitResult;
      if (!canonical && !extraDef?.job && kind.extra) {
        const r = await kind.extra(dispatchIo, {
          name: req.operation,
          model: chosenModel,
          args: args as Record<string, unknown>,
        });
        res = {
          state: 'succeeded',
          info: r && typeof r === 'object' ? (r as Record<string, unknown>) : { result: r },
        };
      } else {
        res = await kind.submit(dispatchIo, {
          tool: req.operation,
          args,
          model: chosenModel,
          catalog,
        });
      }
      const allWarnings = [...warnings, ...(res.warnings || [])];
      const artifacts = await normalizeArtifacts(res.artifacts);
      const info = redactInfo(p.id, res.info);
      return {
        ...(res.id ? { jobId: `${p.id}__${res.id}` } : {}),
        providerId: p.id,
        providerLabel: p.label,
        operation: req.operation,
        category: resolvedCategory,
        ...(chosenModel ? { model: chosenModel } : {}),
        ...(res.handle || res.id ? { handle: res.handle || res.id } : {}),
        state: normalizeProviderJobState(res.state),
        ...(artifacts ? { artifacts } : {}),
        ...(res.error ? { error: res.error } : {}),
        ...(allWarnings.length ? { warnings: allWarnings } : {}),
        ...(degraded ? { degraded } : {}),
        ...(info ? { info } : {}),
      };
    } catch (error: unknown) {
      signal?.throwIfAborted();
      const outcome = classifyInvokeFailure({
        error,
        attempted,
        allowFallback: Boolean(
          req.providerSelection?.allowFallback ?? !req.providerSelection?.providerId,
        ),
        providerId: p.id,
        providerLabel: p.label,
        operation: req.operation,
        resolvedCategory,
        chosenModel,
        degraded,
      });
      if (outcome.ambiguousResult) return outcome.ambiguousResult;
      if (outcome.rethrow !== undefined) throw outcome.rethrow;
      if (outcome.fallbackNote) fallbackNotes.push(outcome.fallbackNote);
    }
  }
  throw err(503, `链上的服务商都不可用：\n${fallbackNotes.join('\n') || '没有支持该操作的服务商'}`);
}

export async function fetchRuntimeArtifact(opts: {
  providerLabel: string;
  providerBases?: readonly unknown[];
  signal?: AbortSignal;
  allowPrivateHttp?: boolean;
  kind: ProtocolDriver;
  ioOf: () => Promise<ProviderIO>;
  artifact: { remoteId?: string; url?: string; mime?: string; ext?: string };
  timeout: number;
  stripId: (id: string) => string;
  fetchImpl?: typeof fetch;
}) {
  const { providerLabel, kind, ioOf, artifact, timeout, stripId, fetchImpl } = opts;
  const deadline = AbortSignal.timeout(timeout);
  const signal = opts.signal ? AbortSignal.any([deadline, opts.signal]) : deadline;
  signal.throwIfAborted();
  if (artifact.remoteId) {
    if (!kind.artifactContent) throw err(404, `「${providerLabel}」不支持按作品 ID 下载`);
    const res = await kind.artifactContent(withSignal(await ioOf(), signal), {
      id: stripId(artifact.remoteId),
    });
    const mime = res.headers.get('content-type')?.split(';')[0].trim() || artifact.mime;
    return {
      response: res,
      ...(mime ? { mime } : {}),
      ...(artifact.ext ? { ext: artifact.ext } : {}),
    };
  }
  if (artifact.url) {
    const parseUrl = (location: string, base?: URL) => {
      try {
        return new URL(location, base);
      } catch {
        throw err(400, '作品地址无效');
      }
    };
    let url = parseUrl(artifact.url);
    let res: Response;
    for (let hop = 0; ; hop++) {
      try {
        res = (await guardedTransfer(
          url.href,
          {
            method: 'GET',
            redirect: 'manual',
            credentials: 'omit',
            signal,
          },
          opts,
          fetchImpl,
        )) as Response;
      } catch (e) {
        signal.throwIfAborted();
        if (errorStatus(e)) throw e;
        throw err(503, `「${providerLabel}」作品下载失败：${errorMessage(e)}`, { network: true });
      }
      if (![301, 302, 303, 307, 308].includes(res.status)) break;
      const location = res.headers.get('location');
      await res.body?.cancel();
      if (!location || hop >= 5) throw err(502, '作品重定向无效或超过五跳');
      url = parseUrl(location, url);
    }
    if (!res.ok) {
      await res.body?.cancel();
      throw err(res.status, `「${providerLabel}」作品下载返回 ${res.status}`, {
        upstreamStatus: res.status,
      });
    }
    const mime = res.headers.get('content-type')?.split(';')[0].trim() || artifact.mime;
    return {
      response: res,
      ...(mime ? { mime } : {}),
      ...(artifact.ext ? { ext: artifact.ext } : {}),
    };
  }
  throw err(400, '作品缺少可读取的来源');
}

export interface ScopedCredentialPort {
  describe?(keyRef: string): Promise<{
    configured?: boolean;
    source?: string;
    writable?: boolean;
    corrupted?: boolean;
    error?: string;
  }>;
  resolve?(keyRef: string): Promise<{ value?: string } | null>;
  set?(keyRef: string, value: string): Promise<unknown>;
  unset?(keyRef: string): Promise<unknown>;
}

export async function resolveKeyStatusHelper(opts: {
  p: ProviderConfig;
  keyRef: string;
  creds: ScopedCredentialPort | null;
  hostConnection: () => { base: string; key: string };
  statuses: Map<string, boolean>;
}) {
  const { p, keyRef, creds, hostConnection, statuses } = opts;
  const optionalKey = permitsKeylessLocal(p) ? { optional: true } : {};
  if (p.kind === 'host-service') {
    let configured = true;
    try {
      hostConnection();
    } catch {
      configured = false;
    }
    statuses.set(p.id, configured);
    return { configured, source: 'host', writable: false };
  }
  try {
    if (creds?.describe) {
      const d = await creds.describe(keyRef);
      statuses.set(p.id, !!d?.configured);
      return {
        ...optionalKey,
        configured: !!d?.configured,
        source: d?.source || null,
        writable: d?.writable !== false,
        ...(d?.corrupted ? { corrupted: true, error: d.error } : {}),
      };
    }
  } catch {
    /* treat as missing */
  }
  statuses.set(p.id, !!process.env[keyRef]);
  return {
    ...optionalKey,
    configured: !!process.env[keyRef],
    source: process.env[keyRef] ? 'env' : null,
    writable: false,
  };
}

export async function updateKeySecretHelper(opts: {
  p: ProviderConfig;
  keyRef: string;
  value: string | null;
  creds: ScopedCredentialPort | null;
  statuses: Map<string, boolean>;
  modelCache: Map<string, unknown>;
}) {
  const { p, keyRef, value, creds, statuses, modelCache } = opts;
  if (p.kind === 'host-service') throw err(403, '宿主凭据由宿主管理');
  if (!creds?.set) {
    throw err(501, '当前运行环境暂不支持保存服务商密钥，请联系管理员配置环境密钥');
  }
  try {
    if (value === null || value === '') {
      if (!creds.unset) throw err(501, '当前运行环境暂不支持清除已保存的密钥');
      await creds.unset(keyRef);
    } else {
      await creds.set(keyRef, String(value));
    }
  } catch (e: unknown) {
    if (errorStatus(e) === 501 || errorRecord(e)?.code === 'CREDENTIAL_STORE_CORRUPTED') throw e;
    throw err(502, '凭据库更新失败');
  }
  statuses.set(p.id, value !== null && value !== '');
  modelCache.clear();
  modelRequests.delete(modelCache);
}

export async function buildProviderViewPayload(opts: {
  pack: string;
  categories: string[];
  categoryCatalog: Array<{ id: string; label: string; summary: string }>;
  kinds: Array<{
    id: string;
    label: string;
    description?: string;
    fields?: unknown[];
    models?: Record<string, unknown>;
    catalog?: unknown;
    supports?: Record<string, unknown>;
    extras?: Array<{ category: string }>;
  }>;
  hasCustomHostService: boolean;
  readGlobal: () => { providers: ProviderConfig[]; fallbackRoutes: Record<string, string[]> };
  gen: { routes: Record<string, unknown> | null; models: unknown; preferredModels: unknown };
  dir?: string;
  supportsCategory: (k: ProtocolDriver, c: string) => boolean;
  keyStatus: (p: ProviderConfig) => Promise<{
    configured: boolean;
    source: string | null;
    writable: boolean;
    optional?: boolean;
  }>;
  effective: (dir?: string) => Record<string, string[]>;
  effectiveModels: (dir?: string) => Record<string, unknown>;
  effectivePreferredModels: (dir?: string) => Record<string, unknown>;
  cleanScopedModelsFn: (raw: unknown, ids: Set<string>) => Record<string, unknown> | null;
}) {
  const {
    pack,
    categories,
    categoryCatalog,
    kinds,
    hasCustomHostService,
    readGlobal,
    gen,
    dir,
    supportsCategory,
    keyStatus,
    effective,
    effectiveModels,
    effectivePreferredModels,
    cleanScopedModelsFn,
  } = opts;
  const g = readGlobal();
  let overrideModels: Record<string, unknown> | null = null;
  try {
    overrideModels = cleanScopedModelsFn(gen.models, new Set(g.providers.map((p) => p.id)));
  } catch {
    overrideModels = null;
  }
  return {
    kinds: [
      ...kinds
        .map((k) => {
          const drv = k as ProtocolDriver;
          return {
            id: drv.id,
            label: drv.label,
            description: drv.description || '',
            fields: drv.fields || [],
            models: Object.fromEntries(
              Object.entries(drv.models || {}).filter(([c]) => categories.includes(c)),
            ),
            categories: drv.catalog ? null : categories.filter((c) => supportsCategory(drv, c)),
          };
        })
        .filter((k) => !k.categories || k.categories.length),
      ...(hasCustomHostService
        ? [{ id: 'host-service', label: '宿主服务', fields: [], models: {}, categories }]
        : []),
    ],
    pack,
    categories: categoryCatalog,
    providers: await Promise.all(g.providers.map(async (p) => ({ ...p, key: await keyStatus(p) }))),
    routes: g.fallbackRoutes,
    fallbackRoutes: g.fallbackRoutes,
    override: gen.routes,
    overrideFallbackRoutes: gen.routes,
    overrideModels,
    preferredModels: dir ? effectivePreferredModels(dir) : {},
    effective: dir ? effective(dir) : g.fallbackRoutes,
    effectiveModels: effectiveModels(dir),
  };
}

export async function resolveRuntimeCatalogHelper(opts: {
  rawCfg: ProviderConfig;
  kind: ProtocolDriver;
  io: ProviderIO;
  fresh: boolean;
  cache: Map<string, { at: number; value: ProviderCatalog }>;
  ttlMs: number;
  filterCat: (cat: ProviderCatalog) => ProviderCatalog;
}) {
  const { rawCfg, kind, io, fresh, cache, ttlMs, filterCat } = opts;
  if (!kind.catalog) {
    return {
      kind,
      io,
      catalog: filterCat({
        supports: kind.supports || {},
        extras: kind.extras || [],
        models: kind.models || {},
        ...(kind.supportsManagedVoice !== undefined
          ? { supportsManagedVoice: kind.supportsManagedVoice }
          : {}),
      }),
    };
  }
  const ck = `${rawCfg.id}:${rawCfg.kind}:${rawCfg.base || ''}:${rawCfg.speechBase || ''}`;
  const hit = cache.get(ck);
  if (!fresh && hit && Date.now() - hit.at < ttlMs) return { kind, io, catalog: hit.value };
  const catalog = filterCat(await kind.catalog(io));
  cache.set(ck, { at: Date.now(), value: catalog });
  return { kind, io, catalog };
}

export async function toProviderAssetHelper(opts: {
  providerRuntimeId: string;
  localId: string;
  pack: string;
  asset: ProviderRuntimeAssetInput;
  kind: ProtocolDriver;
  io: ProviderIO;
  cache: Map<string, AssetUploadCacheEntry>;
}): Promise<ProviderAsset> {
  const { providerRuntimeId, localId, pack, asset, kind, io, cache } = opts;
  const parsed = parsePrefixedAssetId(String(asset.id || ''));
  if (parsed && parsed.owner !== 'file') {
    if (parsed.owner !== providerRuntimeId && parsed.owner !== localId) {
      throw err(400, `素材 ${asset.id} 不属于当前服务商`);
    }
    return { id: asset.id, remote: parsed.raw, kind: asset.kind };
  }
  const transport = kind.assetTransport || {
    mode: kind.inlineAssets ? 'inline-only' : kind.importAsset ? 'upload-only' : 'inline-only',
  };
  const importFile = kind.importAsset
    ? async (
        uIo: ProviderIO,
        input: { kind: string; abs?: string; data?: Buffer | Uint8Array; rel?: string },
      ) => {
        if (!input.abs) throw err(400, '上传素材需要本地文件路径');
        const r = await kind.importAsset!(uIo, { ...input, abs: input.abs });
        return { remote: r.id, remoteId: r.id };
      }
    : undefined;
  // The custom gateway's importer accepts the hashed bytes; its uploadAsset reopens the path.
  const uploadFn =
    kind.id === 'custom' && asset.abs && importFile ? importFile : kind.uploadAsset || importFile;
  return prepareAssetForDriver({ io, asset, transport, uploadFn, cache, cachePrefix: pack });
}

export interface MinimalJsonRes {
  statusCode: number;
  headersSent?: boolean;
  setHeader(name: string, value: string): void;
  end(body?: string): void;
}

export interface MinimalJsonReq {
  method?: string;
  url?: string;
  [Symbol.asyncIterator]?: unknown;
}

export function makeJsonRouter() {
  const sendJson = (res: MinimalJsonRes, code: number, body: unknown) => {
    res.statusCode = code;
    res.setHeader('content-type', 'application/json; charset=utf-8');
    res.setHeader('cache-control', 'no-store');
    res.end(JSON.stringify(body));
  };
  const route =
    <Req extends MinimalJsonReq, Res extends MinimalJsonRes>(
      fn: (req: Req, q: URLSearchParams) => Promise<unknown>,
    ) =>
    async (req: Req, res: Res) => {
      try {
        sendJson(res, 200, await fn(req, new URL(req.url ?? '/', 'http://x').searchParams));
      } catch (e: unknown) {
        if (res.headersSent) return res.end();
        const detail = errorRecord(e);
        sendJson(res, errorStatus(e) || 500, {
          error: errorMessage(e),
          ...(detail?.code ? { code: detail.code } : {}),
          ...(detail?.upstreamStatus ? { upstreamStatus: detail.upstreamStatus } : {}),
          ...(detail?.ambiguous !== undefined ? { ambiguous: detail.ambiguous } : {}),
        });
      }
    };
  const post = (req: MinimalJsonReq) => {
    if (req.method !== 'POST') throw err(405, '只接受 POST');
    return parseJsonObjectBody(req);
  };
  return { route, post };
}

export async function resolveProviderKeyHelper(
  p: ProviderConfig,
  keyRef: string,
  creds: ScopedCredentialPort | null,
): Promise<string> {
  try {
    const hit = await creds?.resolve?.(keyRef);
    if (hit?.value) return String(hit.value);
  } catch {
    /* fallback to env */
  }
  return process.env[keyRef] || '';
}

export function permitsKeylessLocal(p: ProviderConfig): boolean {
  return (
    (p.kind === 'openai-compatible' || p.kind === 'custom') &&
    p.allowNoKey !== false &&
    isLoopbackBase(p.base)
  );
}

export async function buildProviderIoHelper(opts: {
  p: ProviderConfig;
  needKey: boolean;
  keyOf: (p: ProviderConfig) => Promise<string>;
  hostConnection: () => { base: string; key: string };
  fetchImpl: typeof fetch;
  log: (...args: unknown[]) => void;
}): Promise<ProviderIO> {
  const { p, needKey, keyOf, hostConnection, fetchImpl, log } = opts;
  if (p.kind === 'host-service') {
    const { base, key } = hostConnection();
    if (needKey && !key) throw err(400, '宿主服务尚未配置密钥');
    return { p: { ...p, base }, key, http: makeHttp({ fetchImpl, label: p.label }), log };
  }
  const key = await keyOf(p);
  if (needKey && !key && !permitsKeylessLocal(p)) {
    throw err(400, `服务商「${p.label}」尚未配置密钥：请到右上角「设置 → 模型与服务商」填写`);
  }
  return { p, key, http: makeHttp({ fetchImpl, label: p.label }), log };
}
