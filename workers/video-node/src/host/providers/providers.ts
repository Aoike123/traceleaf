// 包所属服务商配置；普通记录在 <configDir>/packs/<pack>/providers.json (v2)；密钥仅在 dsh credentials。
// 项目仅保存 packProviders[pack] 的首选模型与容灾路由覆盖，不保存凭据。
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import * as CFG from '../../../drivers/shared/config.ts';
import * as RH from '../../../drivers/shared/runtime-helpers.ts';
import { errorCode, errorMessage, errorRecord, errorStatus } from '../adapter/errors.ts';
import type { HostHttpRequest, HostHttpResponse } from '../adapter/types.ts';
import { readPlain, safePath } from '../assets/validation.ts';
import { AGENT_MODEL, CANONICAL, CATEGORIES } from '../media/media-schema.ts';
import { packKeyRef, type CategoryMeta } from '../packages/config.ts';
import { resolveDataDir } from '../project/storage/data-dir.ts';
import { atomicWrite } from '../project/storage/store.ts';
import { checkHttpBase, err } from './provider-kinds.ts';
import type * as PK from './provider-kinds.ts';
import { createTransformPluginDirSync } from './transform-sandbox.ts';

export { AGENT_MODEL, CATEGORIES };
export type PreferredModelEntry = CFG.PreferredModelEntry;

export interface ProviderGlobalConfig {
  version: 1 | 2;
  providers: PK.ProviderConfig[];
  routes: Record<string, string[]>;
  fallbackRoutes?: Record<string, string[]>;
}
interface ProviderSettings {
  packProviders?: Record<
    string,
    {
      fallbackRoutes?: Record<string, unknown>;
      preferredModels?: Record<string, { providerId?: unknown; model?: unknown }>;
      routes?: Record<string, unknown>;
      models?: unknown;
    }
  >;
  [key: string]: unknown;
}
interface ProviderCore {
  spaceOf(dir?: string): {
    store: {
      read(n: 'settings'): { data: ProviderSettings };
      update(n: 'settings', u: (s: ProviderSettings) => void, o?: Record<string, unknown>): unknown;
    };
  };
  openedDirs?: () => string[];
}
export interface ProviderDependencies {
  ctx?: { get?(name: 'credentials'): unknown; credentials?: unknown };
  core: ProviderCore;
  kinds: PK.KindRegistry;
  configDir?: string;
  fetchImpl?: typeof fetch;
  log?: (message: string) => void;
  localConfigPath?: string;
}

export function defaultConfigDir() {
  return resolveDataDir();
}

const migratingFiles = new Set<string>();
const supportsCategory = (k: PK.ProtocolDriver, c: string) =>
  Object.entries(CANONICAL).some(([n, d]) => d.category === c && k.supports?.[n]) ||
  Boolean(k.extras?.some((x) => x.category === c));

export function createScopedProviders(
  {
    ctx,
    core,
    kinds,
    configDir = defaultConfigDir(),
    fetchImpl = fetch,
    log = () => {},
    localConfigPath = path.join(os.homedir(), '.config/llm-backend/media-mcp.json'),
  }: ProviderDependencies,
  pack: string,
  categories: string[],
  categoryMeta?: CategoryMeta,
) {
  const ioLog = (...args: unknown[]) => log(args.map((a) => String(a ?? '')).join(' '));
  const syncPlugins = createTransformPluginDirSync(configDir, kinds);
  syncPlugins();
  const keyRefOf = (id: string) => packKeyRef(pack, `provider:${id}`);
  const file = path.join(configDir, 'packs', pack, 'providers.json');
  const creds = (): RH.ScopedCredentialPort | null => {
    try {
      const value = ctx?.get?.('credentials') || ctx?.credentials;
      return value && typeof value === 'object' ? (value as RH.ScopedCredentialPort) : null;
    } catch {
      return null;
    }
  };
  const providerOpts = (strict: boolean) => ({
    strict,
    categories,
    keyRefOf,
    getKind: (id: string) => kinds.get(id),
    supportsCategory,
  });
  const isPlainObj = (v: unknown): v is Record<string, unknown> =>
    Boolean(v && typeof v === 'object' && !Array.isArray(v));
  const normBool = (v: unknown): unknown => (v === 'true' ? true : v === 'false' ? false : v);
  const showOnMet = (conds: unknown, vals: Record<string, unknown>) =>
    !Array.isArray(conds) ||
    conds.every((c: { field?: string; value?: unknown; in?: unknown[] }) => {
      if (!c || typeof c !== 'object') return true;
      const v = normBool(c.field ? vals[c.field] : undefined);
      return Array.isArray(c.in)
        ? c.in.some((item) => normBool(item) === v)
        : c.value !== undefined
          ? v === normBool(c.value)
          : Boolean(v);
    });
  const cleanProvider = (raw: unknown, opts: { strict: boolean }) => {
    const baseOpts = providerOpts(opts.strict);
    const getKind = isPlainObj(raw)
      ? (id: string) => {
          const k = kinds.get(id);
          if (!k?.fields?.length) return k;
          const fields = k.fields.map((f) => {
            const cond = (f as { show_on?: unknown }).show_on;
            return cond && !showOnMet(cond, raw) ? { ...f, optional: true } : f;
          });
          return { ...k, fields };
        }
      : baseOpts.getKind;
    const cleaned = CFG.cleanProviderConfig({ raw, ...baseOpts, getKind });
    if (isPlainObj(raw)) {
      const t = cleaned as Record<string, unknown>;
      if (isPlainObj(raw.defaultParameters))
        t.defaultParameters = structuredClone(raw.defaultParameters);
      if (isPlainObj(raw.defaultParametersByOperation))
        t.defaultParametersByOperation = Object.fromEntries(
          Object.entries(raw.defaultParametersByOperation)
            .filter(([, value]) => isPlainObj(value))
            .map(([name, value]) => [name, structuredClone(value)]),
        );
      if (isPlainObj(raw.providerOptions)) t.providerOptions = structuredClone(raw.providerOptions);
      if (typeof raw.strictParameters === 'boolean') t.strictParameters = raw.strictParameters;
    }
    return cleaned;
  };
  const cleanProviders = (raw: unknown, { strict = true }: { strict?: boolean } = {}) => {
    if (!Array.isArray(raw)) {
      if (strict) throw err(400, 'providers 要是数组');
      return [];
    }
    const seen = new Set<string>();
    const out: PK.ProviderConfig[] = [];
    for (const item of raw) {
      try {
        const c = cleanProvider(item, { strict });
        if (seen.has(c.id)) {
          if (strict) throw err(400, `服务商 id 重复：${c.id}`);
          continue;
        }
        seen.add(c.id);
        out.push(c);
      } catch (e: unknown) {
        if (strict) throw e;
      }
    }
    return out;
  };
  function writeGlobal(cfg: ProviderGlobalConfig): void {
    safePath(path.dirname(file), true);
    safePath(file);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const providers = cfg.providers.map(({ unavailable: _u, ...p }) => p);
    const fallbackRoutes = cfg.fallbackRoutes ?? cfg.routes;
    atomicWrite(file, JSON.stringify({ version: 2, pack, providers, fallbackRoutes }, null, 1));
    try {
      fs.chmodSync(file, 0o600);
    } catch {}
  }

  const readGlobal = (migrate = true) => {
    syncPlugins();
    return RH.readAndMigrateGlobalConfig({
      file,
      pack,
      categories,
      keyRefOf,
      migratingFiles,
      migrate,
      cleanProviders: (raw) => cleanProviders(raw, { strict: false }),
      writeGlobal,
      readPlain,
      safePath,
      atomicWrite,
    });
  };
  const readGen = (dir?: string) => {
    const g = dir ? core.spaceOf(dir).store.read('settings').data.packProviders?.[pack] : undefined;
    const rawRoutes = g?.fallbackRoutes ?? g?.routes;
    return {
      routes:
        rawRoutes && typeof rawRoutes === 'object'
          ? Object.fromEntries(Object.entries(rawRoutes).filter(([c]) => categories.includes(c)))
          : null,
      models: g && typeof g.models === 'object' && g.models ? g.models : null,
      preferredModels:
        g && typeof g.preferredModels === 'object' && g.preferredModels ? g.preferredModels : null,
    };
  };
  function effective(dir?: string): Record<string, string[]> {
    const g = readGlobal();
    return RH.resolveEffectiveRoutes(
      categories,
      g.fallbackRoutes,
      readGen(dir).routes,
      new Set(g.providers.map((p) => p.id)),
    );
  }
  function effectiveModels(dir?: string): Record<string, PK.ProviderModelSelection> {
    const g = readGlobal();
    let o: Record<string, PK.ProviderModelSelection> = {};
    try {
      o =
        CFG.cleanScopedModels(
          readGen(dir).models,
          new Set(g.providers.map((p) => p.id)),
          categories,
          {
            strict: false,
          },
        ) || {};
    } catch {}
    return CFG.computeEffectiveModels(g.providers, o, categories);
  }
  function effectivePreferredModels(dir?: string): Record<string, PreferredModelEntry> {
    try {
      return (
        CFG.cleanPreferredModels(
          readGen(dir).preferredModels,
          new Set(readGlobal().providers.map((p) => p.id)),
          categories,
          { strict: false },
        ) || {}
      );
    } catch {
      return {};
    }
  }

  const statuses = new Map<string, boolean>();
  const hostConnection = () => {
    const data = JSON.parse(readPlain(localConfigPath, 1024 * 1024));
    if (typeof data.api_key !== 'string' || !data.api_key) throw err(503, '宿主服务尚未配置');
    return { base: checkHttpBase(data.base || 'http://127.0.0.1:18982'), key: data.api_key };
  };

  const refOf = (p: PK.ProviderConfig) => p.keyRef || keyRefOf(p.id);
  const keyStatus = (p: PK.ProviderConfig) =>
    RH.resolveKeyStatusHelper({ p, keyRef: refOf(p), creds: creds(), hostConnection, statuses });
  const keyOf = (p: PK.ProviderConfig) => RH.resolveProviderKeyHelper(p, refOf(p), creds());
  const setKey = (p: PK.ProviderConfig, value: string | null) =>
    RH.updateKeySecretHelper({ p, keyRef: refOf(p), value, creds: creds(), statuses, modelCache });
  const providerOf = (id: string, migrate = true) => {
    const p = readGlobal(migrate).providers.find((x) => x.id === id);
    if (!p) throw err(404, `服务商不存在：${id}`);
    return p;
  };
  const kindOf = (p: PK.ProviderConfig) => {
    if (p.unavailable)
      throw err(409, `服务商「${p.label}」配置不可用（类型 ${p.kind} 未注册或配置无效）`);
    const k = kinds.get(p.kind === 'host-service' ? 'custom' : p.kind);
    if (!k) throw err(409, `服务商「${p.label}」的类型 ${p.kind} 没有注册（提供它的插件没装？）`);
    return k;
  };
  const ioOf = (p: PK.ProviderConfig, { needKey = true }: { needKey?: boolean } = {}) =>
    RH.buildProviderIoHelper({ p, needKey, keyOf, hostConnection, fetchImpl, log: ioLog });
  const modelCache = new Map<string, RH.ModelCacheEntry>();
  kinds.onChange(() => modelCache.clear());
  const listModelsOf = async (id: string, { refresh = false }: { refresh?: boolean } = {}) => {
    const p = providerOf(id);
    const key = await keyStatus(p);
    return RH.fetchProviderModelsCached({
      p,
      kind: kindOf(p),
      configured: key.configured || RH.permitsKeylessLocal(p),
      categories,
      refresh,
      cache: modelCache,
      ttlMs: 5 * 60 * 1000,
      ioOf: () => ioOf(p),
    });
  };
  const categoryCatalog = CFG.buildCategoryCatalog(categories, CATEGORIES, categoryMeta);
  const kindMetaOf = (drv: PK.ProtocolDriver) => ({
    id: drv.id,
    label: drv.label,
    fields: drv.fields || [],
    ...Object.fromEntries(
      (
        [
          'modes',
          'supports',
          'optionsDoc',
          'providerOptionsSchema',
          'assetTransport',
          'supportsManagedVoice',
        ] as const
      )
        .filter((k) => drv[k] !== undefined)
        .map((k) => [k, drv[k]]),
    ),
  });
  const view = async (dir?: string) => {
    syncPlugins();
    const baseView = await RH.buildProviderViewPayload({
      pack,
      categories,
      categoryCatalog,
      kinds: kinds.list(),
      hasCustomHostService: Boolean(kinds.get('custom') && fs.existsSync(localConfigPath)),
      readGlobal,
      gen: readGen(dir),
      dir,
      supportsCategory,
      keyStatus,
      effective,
      effectiveModels,
      effectivePreferredModels,
      cleanScopedModelsFn: (raw, ids) =>
        CFG.cleanScopedModels(raw, ids, categories, { strict: false }),
    });
    return {
      ...baseView,
      kinds: baseView.kinds.map((k) => {
        const drv = kinds.get(k.id);
        return drv ? { ...k, ...kindMetaOf(drv) } : k;
      }),
      credentials: !!creds()?.set,
    };
  };

  async function probe(p: PK.ProviderConfig, getIo: () => Promise<PK.ProviderIO>) {
    const k = kindOf(p);
    let io: PK.ProviderIO;
    try {
      io = await getIo();
    } catch (e: unknown) {
      if (errorStatus(e)) throw e;
      throw err(502, `测试失败：${errorMessage(e)}`);
    }
    try {
      return { ok: true, ...(await k.probe(io)) };
    } catch (e: unknown) {
      const detail = errorRecord(e);
      const upstreamStatus =
        typeof detail?.upstreamStatus === 'number' ? detail.upstreamStatus : undefined;
      const status = errorStatus(e) ?? upstreamStatus ?? 502;
      const code = errorCode(e);
      return {
        ok: false,
        error: errorMessage(e),
        status,
        ...(upstreamStatus !== undefined ? { upstreamStatus } : {}),
        ...(code ? { code } : {}),
      };
    }
  }

  async function test(id: string) {
    const p = providerOf(id);
    return probe(p, () => ioOf(p));
  }

  async function resolveDraft(body: Record<string, unknown>, id: string, needKey: boolean) {
    if (body.draft === undefined && body.apiKey === undefined) return null;
    if (body.draft !== undefined && !isPlainObj(body.draft)) throw err(400, 'draft 要是对象');
    if (body.apiKey !== undefined && typeof body.apiKey !== 'string')
      throw err(400, 'apiKey 要是字符串');
    syncPlugins();
    const saved = id ? providerOf(id, false) : undefined;
    const p = cleanProvider(
      { ...saved, ...body.draft, id: saved?.id ?? 'draft' },
      { strict: true },
    );
    const kind = kindOf(p);
    const explicitKey = body.apiKey?.trim();
    const host = p.kind === 'host-service' ? hostConnection() : undefined;
    const key =
      explicitKey ||
      (saved?.kind === 'host-service' ? host?.key : saved ? await keyOf(saved) : '') ||
      '';
    // OpenRouter indexes its internal discovery cache by instance ID and base.
    const preview = kind.id === 'openrouter' ? { ...p, id: `draft:${pack}:${p.id}` } : p;
    const io = await RH.buildProviderIoHelper({
      p: preview,
      needKey,
      keyOf: async () => key,
      hostConnection: () => ({ base: host!.base, key }),
      fetchImpl,
      log: ioLog,
    });
    return { p, kind, io };
  }

  const { route: routeBase, post } = RH.makeJsonRouter();
  const route = (fn: (req: HostHttpRequest, q: URLSearchParams) => Promise<unknown>) =>
    routeBase<HostHttpRequest, HostHttpResponse>(fn);

  const postPid = async (req: HostHttpRequest) => {
    const b = await post(req);
    if (b.provider !== undefined && typeof b.provider !== 'string')
      throw err(400, 'provider 要是字符串');
    return { b, id: String(b.provider || '') };
  };
  const routes = {
    'provider-settings': route(async (req, q) => {
      if (req.method === 'GET') return view(q.get('dir') || '');
      const body = await post(req);
      const g = readGlobal();
      const next = CFG.computeProviderSettingsNext({
        body,
        currentProviders: g.providers,
        currentFallbackRoutes: g.fallbackRoutes,
        categories,
        hasKind: (k) => Boolean(kinds.get(k)),
        supportsRoute: (p, category) => {
          const kind = kindOf(p);
          return Boolean(kind.catalog) || supportsCategory(kind, category);
        },
        cleanProvider: (raw) => cleanProvider(raw, { strict: true }),
      });
      writeGlobal({
        version: 2,
        providers: next.providers,
        routes: next.routes,
        fallbackRoutes: next.routes,
      });
      return view(q.get('dir') || '');
    }),
    'provider-override': route(async (req, q) => {
      const b = await post(req);
      const dir = q.get('dir');
      if (!dir) throw err(400, '要给 dir');
      const ids = new Set(readGlobal().providers.map((p) => p.id));
      core.spaceOf(dir).store.update(
        'settings',
        (s) => {
          s.packProviders ||= {};
          s.packProviders[pack] = CFG.applyProviderOverridePatch({
            body: b,
            ids,
            categories,
            existing: s.packProviders[pack] || {},
          });
        },
        { actor: 'human', op: 'settings.packProviders' },
      );
      return view(dir);
    }),
    'provider-models': route(async (req, q) => {
      if (req.method === 'GET')
        return listModelsOf(String(q.get('provider') || ''), { refresh: q.get('refresh') === '1' });
      const { b, id } = await postPid(req);
      if (b.refresh !== undefined && typeof b.refresh !== 'boolean')
        throw err(400, 'refresh 要是布尔值');
      const draft = await resolveDraft(b, id, false);
      if (!draft) return listModelsOf(id, { refresh: b.refresh === true });
      return RH.fetchProviderModelsCached({
        p: draft.p,
        kind: draft.kind,
        configured: Boolean(draft.io.key) || RH.permitsKeylessLocal(draft.p),
        categories,
        refresh: true,
        cache: new Map(),
        ttlMs: 0,
        ioOf: async () => draft.io,
      });
    }),
    'provider-key': route(async (req, q) => {
      const { b, id } = await postPid(req);
      const p = providerOf(id);
      if (!Object.prototype.hasOwnProperty.call(b, 'value') || b.value === undefined)
        throw err(400, '要给 value');
      if (b.value !== null && typeof b.value !== 'string')
        throw err(400, 'value 要是字符串或 null');
      await setKey(p, b.value);
      return view(q.get('dir') || '');
    }),
    'provider-transform-plugins': route(async (req, q) => {
      syncPlugins();
      if (req.method === 'GET') return syncPlugins.list();
      if (req.method === 'DELETE')
        return syncPlugins.remove(q.get('id') ?? (await RH.parseJsonObjectBody(req)).id);
      const body = await post(req);
      if (body.action === 'delete') return syncPlugins.remove(body.id);
      return syncPlugins.save(body.spec);
    }),
    'provider-workspaces': route(async () => ({ dirs: (core.openedDirs?.() || []).sort() })),
    'provider-test': route(async (req) => {
      const { b, id } = await postPid(req);
      const draft = await resolveDraft(b, id, true);
      return draft ? probe(draft.p, async () => draft.io) : test(id);
    }),
    'provider-schema': route(async (req, q) => {
      if (req.method !== 'GET') throw err(405, '只接受 GET');
      syncPlugins();
      const pid = String(q.get('provider') || '').trim();
      const kindParam = String(q.get('kind') || '').trim();
      const operation = String(q.get('operation') || '').trim() || 'generate_image';
      const model = String(q.get('model') || '').trim() || undefined;
      const mode = String(q.get('mode') || '').trim() || undefined;
      const dir = String(q.get('dir') || '').trim();
      const opCat =
        (CANONICAL as Record<string, { category: string } | undefined>)[operation]?.category ||
        (operation === 'transcribe_audio' ? 'audio' : undefined);
      const preferred = dir && opCat ? effectivePreferredModels(dir)[opCat] : undefined;
      const globals = readGlobal().providers.filter(
        (p) => !p.unavailable && (!kindParam || p.kind === kindParam),
      );
      const pickActive = () => {
        if (dir) {
          const prefId = preferred?.providerId;
          const chain = opCat
            ? [...(prefId ? [prefId] : []), ...(effective(dir)[opCat] || [])]
            : Object.values(effective(dir)).flat();
          for (const id of chain) {
            const hit = globals.find((x) => x.id === id && !x.unavailable);
            if (hit) return hit;
          }
        }
        const matchOp = (x: PK.ProviderConfig) => {
          if (x.unavailable || !opCat) return false;
          try {
            const k = kindOf(x);
            return Boolean(k.supports?.[operation]) || supportsCategory(k, opCat);
          } catch {
            return false;
          }
        };
        return globals.find(matchOp) || globals.find((x) => !x.unavailable) || null;
      };
      const p = pid ? providerOf(pid) : pickActive();
      const drv = !pid && kindParam ? kinds.get(kindParam) : p ? kindOf(p) : null;
      if (!drv) return { schema: null, kind: null };
      let schema = null;
      if (drv.resolveSchema) {
        try {
          const noHttp = async () => {
            throw err(503, p ? '未配置密钥' : '未配置服务商');
          };
          const io = p
            ? await ioOf(p, { needKey: false }).catch(() => ({ p, key: '', http: noHttp }))
            : { p: { id: drv.id, kind: drv.id, label: drv.label }, key: '', http: noHttp };
          const selected = preferred?.providerId === p?.id ? preferred?.model : undefined;
          const catalog = await drv.catalog?.(io);
          schema = await drv.resolveSchema(io, {
            operation,
            model: model ?? (selected === AGENT_MODEL ? undefined : selected),
            mode,
            catalog,
          });
        } catch (e) {
          return { schema: null, kind: kindMetaOf(drv), error: errorMessage(e) };
        }
      }
      return { schema, kind: kindMetaOf(drv) };
    }),
  };

  const summary = () => {
    const g = readGlobal();
    return {
      kind: 'providers' as const,
      configured: Object.values(g.fallbackRoutes)
        .flat()
        .some((id) =>
          g.providers.some(
            (p) =>
              p.id === id &&
              !p.unavailable &&
              (statuses.get(id) !== false || RH.permitsKeylessLocal(p)),
          ),
        ),
    };
  };
  return {
    summary,
    routes,
    readGlobal,
    writeGlobal,
    cleanProviders,
    setKey,
    view,
    effective,
    effectiveModels,
    effectivePreferredModels,
    providerOf,
    kindOf,
    keyOf,
    ioOf,
    test,
    listModelsOf,
  };
}

export { createProviders } from './pack-providers.ts';
