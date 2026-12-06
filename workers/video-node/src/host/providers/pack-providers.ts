import type { AssetUploadCacheEntry } from '../../../drivers/shared/assets.ts';
import * as CFG from '../../../drivers/shared/config.ts';
import { resolveProviderOptions } from '../../../drivers/shared/parameters.ts';
import * as RH from '../../../drivers/shared/runtime-helpers.ts';
import type * as RT from '../../shared/provider-runtime.ts';
import { errorMessage } from '../adapter/errors.ts';
import { AGENT_MODEL, ASSET_FIELDS, CANONICAL } from '../media/media-schema.ts';
import type { CategoryMeta } from '../packages/config.ts';
import { bindProvider } from './invocation.ts';
import { err, makeHttp } from './provider-kinds.ts';
import type * as PK from './provider-kinds.ts';
import { createScopedProviders, type ProviderDependencies } from './providers.ts';

const CATALOG_TTL_MS = 30 * 1000;
const runtimeId = (pack: string, id: string) => `${pack}.${id}`;
const isObj = (v: unknown): v is Record<string, unknown> =>
  Boolean(v && typeof v === 'object' && !Array.isArray(v));
const canonicalEntry = (name: string) =>
  (
    CANONICAL as Record<
      string,
      { category: string; description: string; schema: Record<string, unknown> }
    >
  )[name];
const DEF_PARAM_ALIASES =
  'aspectRatio:aspect_ratio,durationSeconds:duration_seconds,generateAudio:generate_audio,size,n,seed,resolution,fps,speed,format'
    .split(',')
    .map((s) => s.split(':'));

async function pollWithSignal<T>(
  signal: AbortSignal | undefined,
  poll: () => Promise<T>,
): Promise<T> {
  if (!signal) return poll();
  signal.throwIfAborted();
  let onAbort!: () => void;
  const canceled = new Promise<never>((_, reject) => {
    onAbort = () => reject(signal.reason);
    signal.addEventListener('abort', onAbort, { once: true });
  });
  try {
    return await Promise.race([canceled, poll()]);
  } finally {
    signal.removeEventListener('abort', onAbort);
  }
}

function mergeProviderDefaults(
  rawP: PK.ProviderConfig,
  req: RT.ProviderRuntimeInvocation,
  driverId: string,
  isCanonical: boolean,
  supported?: string[],
) {
  const p = rawP as PK.ProviderConfig & {
    defaultParameters?: Record<string, unknown>;
    defaultParametersByOperation?: Record<string, Record<string, unknown>>;
    providerOptions?: Record<string, Record<string, unknown>>;
    strictParameters?: boolean;
  };
  const flat = isObj(p.defaultParameters) ? p.defaultParameters : {};
  const scoped = p.defaultParametersByOperation?.[req.operation];
  const snake = (k: string) => k.replace(/[A-Z]/g, (c) => '_' + c.toLowerCase());
  const def: Record<string, unknown> = Object.fromEntries(
    Object.entries(flat).filter(
      ([key]) => !supported || supported.includes(key) || supported.includes(snake(key)),
    ),
  );
  const operationDefaults = isObj(scoped) ? scoped : {};
  const defOpts = isObj(p.providerOptions) ? p.providerOptions : undefined;
  const reqOpts = req.parameters.providerOptions;
  const defNs = isObj(defOpts?.[driverId]) ? defOpts[driverId] : undefined;
  const reqNs = isObj(reqOpts?.[driverId]) ? reqOpts[driverId] : undefined;
  const mergedNs = defNs || reqNs ? { ...defNs, ...reqNs } : undefined;
  const providerOptions =
    defOpts || reqOpts
      ? { ...defOpts, ...reqOpts, ...(mergedNs ? { [driverId]: mergedNs } : {}) }
      : undefined;
  const scopedOpts = {
    ...defNs,
    ...resolveProviderOptions(driverId, {
      providerOptions: reqOpts,
      options: req.parameters.options,
    }),
  };
  const strictParameters = req.parameters.strictParameters ?? p.strictParameters;
  const pick = <T>(v: T | undefined, keys: string[]): T | undefined =>
    v !== undefined
      ? v
      : ([...keys.map((k) => operationDefaults[k]), ...keys.map((k) => def[k])].find(
          (x) => x !== undefined,
        ) as T | undefined);
  const parameters: RT.ProviderRuntimeInvocation['parameters'] = { ...req.parameters };
  for (const [key, alias] of DEF_PARAM_ALIASES) {
    const val = pick((parameters as Record<string, unknown>)[key], alias ? [key, alias] : [key]);
    if (val !== undefined) (parameters as Record<string, unknown>)[key] = val;
  }
  if (providerOptions) parameters.providerOptions = providerOptions;
  if (strictParameters !== undefined) parameters.strictParameters = strictParameters;
  const negativePrompt = pick(req.inputs.negativePrompt, ['negativePrompt', 'negative_prompt']);
  return {
    scopedOpts,
    mergedReq: {
      ...req,
      inputs: {
        ...req.inputs,
        ...(negativePrompt !== undefined ? { negativePrompt } : {}),
        ...(!isCanonical ? { extra: { ...def, ...operationDefaults, ...req.inputs.extra } } : {}),
      },
      parameters,
    },
  };
}

export function createProviders(deps: ProviderDependencies) {
  const scopes = new Map<
    string,
    { categories: string[]; api: ReturnType<typeof createScopedProviders> }
  >();
  function registerPack(pack: string, categories: string[], categoryMeta?: CategoryMeta) {
    if (!/^[a-z0-9][a-z0-9-]{0,39}$/.test(pack)) throw err(400, 'pack 无效');
    const old = scopes.get(pack);
    if (old && JSON.stringify(old.categories) !== JSON.stringify(categories))
      throw err(409, '包服务能力声明冲突');
    if (!old)
      scopes.set(pack, {
        categories: [...categories],
        api: createScopedProviders(deps, pack, categories, categoryMeta),
      });
  }
  const forPack = (pack: string) => {
    const s = scopes.get(pack);
    if (!s) throw err(400, 'pack 未声明服务商配置');
    return s.api;
  };

  function runtime(pack: string, runtimeOpts?: { isEnabled?: (dir?: string) => boolean }) {
    const instance = forPack(pack);
    const scope = () => {
      if (forPack(pack) !== instance) throw err(403, '服务商调用已撤销');
      return instance;
    };
    const packCategories = Object.freeze([
      ...(scopes.get(pack)?.categories || []),
    ]) as readonly RT.ProviderCategory[];
    const catalogCache = new Map<string, { at: number; value: PK.ProviderCatalog }>();
    const assetUploadCache = new Map<string, AssetUploadCacheEntry>();
    deps.kinds.onChange(() => catalogCache.clear());

    const resolveLocalId = (id: string) => {
      if (id.startsWith(`${pack}.`)) return id.slice(pack.length + 1);
      if (id.includes('.')) throw err(403, '不能调用其他包的服务商');
      return id;
    };
    const local = (p: PK.ProviderConfig) => {
      if (p.pack !== pack || typeof p.localId !== 'string')
        throw err(403, '不能调用其他包的服务商');
      return scope().providerOf(p.localId);
    };
    const readGlobal = () => ({
      providers: scope()
        .readGlobal()
        .providers.map((p) => ({ ...p, id: runtimeId(pack, p.id), localId: p.id, pack })),
    });
    const providerByRuntimeId = (id: string) => {
      const p = scope().providerOf(resolveLocalId(id));
      return { ...p, id: runtimeId(pack, p.id), localId: p.id, pack };
    };
    const filterCat = (cat: PK.ProviderCatalog) =>
      RH.filterCatalogByCategories(cat, packCategories, (op) => canonicalEntry(op)?.category);

    async function catalogFor(
      p: PK.ProviderConfig & { localId?: string },
      fresh = false,
      signal?: AbortSignal,
    ) {
      const rawCfg = scope().providerOf(p.localId || resolveLocalId(p.id));
      const baseIo = await scope().ioOf(rawCfg);
      const io = {
        ...RH.withSignal(baseIo, signal),
        signal,
        withUploadSignal: (sharedSignal: AbortSignal) => RH.withSignal(baseIo, sharedSignal),
      };
      return RH.resolveRuntimeCatalogHelper({
        rawCfg,
        kind: scope().kindOf(rawCfg),
        io,
        fresh,
        cache: catalogCache,
        ttlMs: CATALOG_TTL_MS,
        filterCat,
      });
    }

    const effectiveRoutes = (dir?: string): Partial<Record<RT.ProviderCategory, string[]>> =>
      Object.fromEntries(
        Object.entries(scope().effective(dir))
          .filter(([c]) => packCategories.includes(c as RT.ProviderCategory))
          .map(([c, ids]) => [c, ids.map((id) => runtimeId(pack, id))]),
      );
    const effectiveModelsMap = (dir?: string): Record<string, PK.ProviderModelSelection> =>
      Object.fromEntries(
        Object.entries(scope().effectiveModels(dir)).map(([id, m]) => [runtimeId(pack, id), m]),
      );
    const preferredModelsMap = (
      dir?: string,
    ): Partial<Record<RT.ProviderCategory, { providerId: string; model: string }>> =>
      Object.fromEntries(
        Object.entries(scope().effectivePreferredModels(dir))
          .filter(([c]) => packCategories.includes(c as RT.ProviderCategory))
          .map(([c, e]) => [c, { providerId: runtimeId(pack, e.providerId), model: e.model }]),
      );

    const toProviderAsset = (
      providerRuntimeId: string,
      asset: RT.ProviderRuntimeAssetInput,
      kind: PK.ProtocolDriver,
      io: Awaited<ReturnType<typeof instance.ioOf>>,
    ) =>
      RH.toProviderAssetHelper({
        providerRuntimeId,
        localId: resolveLocalId(providerRuntimeId),
        pack,
        asset,
        kind,
        io,
        cache: assetUploadCache,
      });

    async function prepareArgs(
      providerRuntimeId: string,
      req: RT.ProviderRuntimeInvocation,
      kind: PK.ProtocolDriver,
      io: Awaited<ReturnType<typeof instance.ioOf>>,
      cat: PK.ProviderCatalog,
      isCanonical: boolean,
      chosenModel?: string,
    ) {
      const extraSchema =
        cat.schemas?.[req.operation]?.properties ??
        cat.extras?.find((x) => x.name === req.operation)?.inputSchema?.properties;
      const supported = isCanonical
        ? cat.supports[req.operation]
        : extraSchema
          ? Object.keys(extraSchema)
          : undefined;
      const { mergedReq, scopedOpts } = mergeProviderDefaults(
        io.p,
        req,
        kind.id,
        isCanonical,
        supported,
      );
      if (!isCanonical) {
        return {
          args: await CFG.prepareExtraInvocationArgs({
            providerRuntimeId,
            req: mergedReq,
            kind,
            io,
            cat,
            scopedOpts,
          }),
          ignoredParameters: [] as string[],
          warnings: [] as RT.ProviderWarning[],
        };
      }
      return CFG.resolveCanonicalInvocationArgs({
        req: mergedReq,
        kind,
        io,
        cat,
        chosenModel,
        scopedOpts,
        assetFields: ASSET_FIELDS,
        toAsset: (a) => toProviderAsset(providerRuntimeId, a, kind, io),
      });
    }

    const runtimeObj = {
      pack,
      categories: packCategories,
      agentModelToken: AGENT_MODEL,

      providers(dir?: string) {
        const eff = effectiveRoutes(dir);
        const effModels = effectiveModelsMap(dir);
        return {
          providers: scope()
            .readGlobal()
            .providers.map((p) => ({
              id: runtimeId(pack, p.id),
              label: p.label,
              kind: p.kind,
              ...(p.unavailable ? { unavailable: true } : {}),
              ...(p.models ? { models: p.models } : {}),
            })),
          effective: eff,
          effectiveModels: effModels,
          preferredModels: preferredModelsMap(dir),
          fallbackRoutes: eff,
          routes: eff,
          models: effModels,
        };
      },

      async capabilities(_dir?: string, opts?: { fresh?: boolean }) {
        const providersOut: Awaited<ReturnType<RT.ProviderRuntime['capabilities']>>['providers'] =
          [];
        const errors: Array<{ providerId: string; message: string }> = [];
        for (const p of readGlobal().providers) {
          if (p.unavailable) continue;
          try {
            const { kind, catalog } = await catalogFor(p, Boolean(opts?.fresh));
            providersOut.push(
              RH.formatCapabilitiesEntry({
                p,
                kind,
                catalog,
                packCategories,
                canonicalLookup: canonicalEntry,
              }),
            );
          } catch (e: unknown) {
            errors.push({ providerId: p.id, message: errorMessage(e) });
          }
        }
        return { providers: providersOut, errors };
      },

      async resolveSchema(
        query: Parameters<NonNullable<RT.ProviderRuntime['resolveSchema']>>[0],
      ): Promise<RT.ResolvedOperationSchema | null> {
        const target = query.providerId
          ? providerByRuntimeId(query.providerId)
          : readGlobal().providers.find((p) => !p.unavailable);
        if (!target) return null;
        const rawCfg = scope().providerOf(target.localId);
        const kind = scope().kindOf(rawCfg);
        if (!kind.resolveSchema) return null;
        const baseQ = { operation: query.operation, model: query.model, mode: query.mode };
        try {
          const { io, catalog } = await catalogFor(target);
          return await kind.resolveSchema(io, { ...baseQ, catalog });
        } catch {
          return await kind.resolveSchema(await scope().ioOf(rawCfg, { needKey: false }), baseQ);
        }
      },

      async invoke(
        req: RT.ProviderRuntimeInvocation,
        opts?: Parameters<RT.ProviderRuntime['invoke']>[1],
      ) {
        if (req.dir && runtimeOpts?.isEnabled && !runtimeOpts.isEnabled(req.dir))
          throw err(403, '功能模块在本项目已关闭，禁止发起新提交', { code: 'PACK_DISABLED' });
        const canonical = canonicalEntry(req.operation);
        if (canonical && !packCategories.includes(canonical.category as RT.ProviderCategory))
          throw err(403, '服务商调用不属于此功能模块的能力范围');
        const all = readGlobal().providers.filter((p) => !p.unavailable);
        const effRoutes = effectiveRoutes(req.dir);
        const effModels = effectiveModelsMap(req.dir);
        const prefModels = preferredModelsMap(req.dir);
        const pinnedId = req.providerSelection?.providerId;
        const allowFallback = req.providerSelection?.allowFallback ?? !pinnedId;
        const catKey =
          canonical?.category ?? (req.operation === 'transcribe_audio' ? 'audio' : undefined);
        const preferred = catKey ? prefModels[catKey] : undefined;
        const pinned = pinnedId ? providerByRuntimeId(pinnedId) : undefined;
        if (pinned?.unavailable) throw err(409, `服务商「${pinned.label}」不可用`);
        const chain = CFG.resolveInvocationChain({
          all,
          pinnedId,
          pinned,
          allowFallback,
          catKey,
          preferred,
          preferredModels: prefModels,
          effRoutes,
          packCategories,
        });
        if (!chain.length) throw err(400, '没有配置可用的服务商：请先在设置中配置服务商与密钥');
        return RH.executeProviderInvocation({
          req,
          signal: opts?.signal,
          onBeforeDispatch: opts?.onBeforeDispatch,
          chain,
          canonical,
          packCategories,
          preferredModels: prefModels,
          effModels,
          agentModelToken: AGENT_MODEL,
          catalogFor: (provider) => catalogFor(provider, false, opts?.signal),
          prepareArgs,
        });
      },

      async poll(req: Parameters<RT.ProviderRuntime['poll']>[0], opts?: { signal?: AbortSignal }) {
        opts?.signal?.throwIfAborted();
        const p = providerByRuntimeId(req.providerId);
        const cfg = scope().providerOf(p.localId);
        const handle = CFG.stripPrefixForProvider(p.id, req.handle);
        const pollArg = {
          handle,
          operation: req.operation,
          ...(req.waitSeconds !== undefined ? { wait: req.waitSeconds } : {}),
        };
        const res = await pollWithSignal(opts?.signal, async () => {
          const io = RH.withSignal(await scope().ioOf(cfg), opts?.signal);
          return scope().kindOf(cfg).poll(io, pollArg);
        });
        return RH.formatPollJobResult({
          providerId: p.id,
          providerLabel: p.label,
          operation: req.operation,
          category: req.category,
          handle,
          res,
        });
      },

      async cancel(
        req: Parameters<RT.ProviderRuntime['cancel']>[0],
        opts?: { signal?: AbortSignal },
      ) {
        const p = providerByRuntimeId(req.providerId);
        const cfg = scope().providerOf(p.localId);
        const kind = scope().kindOf(cfg);
        if (!kind.cancel) throw err(400, `「${p.label}」不支持取消任务`);
        const io = {
          ...RH.withSignal(await scope().ioOf(cfg), opts?.signal),
          signal: opts?.signal,
        };
        return RH.formatCancelJobResult(
          p.id,
          await kind.cancel(io, {
            handle: CFG.stripPrefixForProvider(p.id, req.handle),
          }),
        );
      },

      async fetchArtifact(req: Parameters<RT.ProviderRuntime['fetchArtifact']>[0]) {
        const p = providerByRuntimeId(req.providerId);
        const cfg = scope().providerOf(p.localId);
        return RH.fetchRuntimeArtifact({
          providerBases: [
            cfg.base,
            cfg.speechBase,
            cfg.queueBase,
            cfg.apiBase,
            cfg.storageBase,
            cfg.openApiBase,
          ],
          signal: req.signal,
          providerLabel: p.label,
          allowPrivateHttp:
            cfg.allowPrivateHttp === true || process.env.VW_ALLOW_PRIVATE_HTTP === '1',
          kind: scope().kindOf(cfg),
          ioOf: () => scope().ioOf(cfg),
          artifact: req.artifact,
          timeout: req.timeoutMs ?? 600000,
          stripId: (id) => CFG.stripPrefixForProvider(p.id, id),
          fetchImpl: deps.fetchImpl,
        });
      },

      readGlobal,
      categoriesOf: (name: string) => (name === pack ? scopes.get(pack)?.categories || [] : []),
      effective: (dir?: string) => effectiveRoutes(dir) as Record<string, string[]>,
      effectiveModels: effectiveModelsMap,
      providerOf: (id: string) => {
        const p = readGlobal().providers.find((x) => x.id === id);
        if (!p) throw err(404, '服务商不存在');
        return p;
      },
      connect(p: PK.ProviderConfig) {
        const kind = scope().kindOf(local(p));
        return bindProvider(
          kind,
          async () => {
            const cur = local(p);
            if (scope().kindOf(cur) !== kind || cur.kind !== p.kind)
              throw err(409, '服务商配置已变化，请重新选择');
            const io = await scope().ioOf(cur);
            return { ...io, p: { ...io.p, pack, runtimeId: p.id } };
          },
          makeHttp({ fetchImpl: deps.fetchImpl, label: p.label }),
          [...packCategories],
        );
      },
    };
    const _rtCheck: RT.ProviderRuntime = runtimeObj;
    void _rtCheck;
    return runtimeObj;
  }

  return { registerPack, unregisterPack: (pack: string) => scopes.delete(pack), forPack, runtime };
}
