import {
  CATALOG_TTL,
  REFRESH_MS,
  badArgs,
  guard,
  stripGuideMeta,
  type DiscoveredCapability,
  type DiscoveredDefs,
  type GenerationDependencies,
  type ProviderCapabilitiesView,
  type ToolExecContext,
  type ToolResult,
} from './generation/types.ts';
import { createGenerationStore } from './generation/store.ts';
import { createGenerationRunner } from './generation/runner.ts';
import { buildDynamicToolSpecs, createGenerationTools } from './generation/tools.ts';

export type { GenerationDependencies };

export function createGeneration({
  ctx,
  core,
  providers,
  dispatcher,
  output,
  sessionCwd = async () => '',
  log = () => {},
}: GenerationDependencies) {
  let cachedCaps: { at: number; value: ProviderCapabilitiesView } | null = null;
  let pendingCaps: Promise<ProviderCapabilitiesView> | undefined;
  let rebuildGen = 0;
  const registered = new Map<string, { off?: () => void; sig: string }>();
  let defs: DiscoveredDefs = {
    canonical: new Map<string, DiscoveredCapability>(),
    extras: new Map<string, DiscoveredCapability>(),
  };
  let timer: ReturnType<typeof setInterval> | null = null;
  let disposed = false;

  async function capabilitiesOf(dir?: string, fresh = false): Promise<ProviderCapabilitiesView> {
    if (!fresh && pendingCaps) return pendingCaps;
    if (!fresh && cachedCaps && Date.now() - cachedCaps.at < CATALOG_TTL) return cachedCaps.value;
    const request = (pendingCaps = providers.capabilities(dir, { fresh }));
    try {
      const value = await request;
      for (const e of value.errors || []) log(`生成能力读取失败（${e.providerId}）：${e.message}`);
      if (pendingCaps === request) cachedCaps = { at: Date.now(), value };
      return value;
    } finally {
      if (pendingCaps === request) pendingCaps = undefined;
    }
  }

  const categoryOfTool = (name: string): string | undefined => {
    const c = defs.canonical.get(name)?.category || defs.extras.get(name)?.category;
    if (c) return c;
    if (name === 'generate_image') return 'image';
    if (name === 'generate_video') return 'video';
    return undefined;
  };

  const isJobTool = (name: string): boolean =>
    defs.canonical.has(name) ||
    Boolean(defs.extras.get(name)?.job) ||
    name === 'generate_image' ||
    name === 'generate_video';

  const store = createGenerationStore({ core, providers, sessionCwd, log });
  const runner = createGenerationRunner({
    providers,
    store,
    getDefs: () => defs,
    categoryOfTool,
    isJobTool,
  });

  function sync() {
    if (!ctx?.tools?.register) return;
    const want = buildDynamicToolSpecs(defs);
    for (const [name, r] of registered) {
      if (!want.has(name) || want.get(name)?.sig !== r.sig) {
        try {
          r.off?.();
        } catch {
          /* 忽略 */
        }
        registered.delete(name);
      }
    }
    for (const [name, w] of want) {
      if (registered.has(name)) continue;
      const definition = {
        ...w.def,
        discoveryGroup: w.cat,
        ...(w.modes?.length ? { modes: w.modes } : {}),
        supportsProviderOptions: true,
        modelSchemaKey: { operation: name, category: w.cat },
        output,
        timeoutMs: 180000,
        execute: (args: unknown, exec: ToolExecContext) =>
          guard(
            () => badArgs(args) || runner.run(name, (args as Record<string, unknown>) || {}, exec),
          ),
      };
      const off = ctx.tools.register(definition);
      registered.set(name, { off, sig: w.sig });
    }
  }

  async function rebuild(fresh = false) {
    const gen = ++rebuildGen;
    const view = await capabilitiesOf(undefined, fresh);
    if (disposed || gen !== rebuildGen) return;
    const next: DiscoveredDefs = {
      canonical: new Map<string, DiscoveredCapability>(),
      extras: new Map<string, DiscoveredCapability>(),
    };
    for (const p of view.providers) {
      for (const cap of p.capabilities) {
        if (!cap.category) continue;
        if (providers.categories?.length && !providers.categories.includes(cap.category)) continue;
        const target = cap.canonical ? next.canonical : next.extras;
        const existing = target.get(cap.operation);
        if (existing) {
          if (!existing.providerIds.includes(p.id)) existing.providerIds.push(p.id);
        } else {
          target.set(cap.operation, { ...cap, providerIds: [p.id] });
        }
      }
    }
    defs = next;
    sync();
  }

  const { staticTools } = createGenerationTools({
    providers,
    dispatcher,
    store,
    runner,
    capabilitiesOf,
    rebuild,
    getDefs: () => defs,
  });

  function start() {
    const offs: Array<(() => void) | undefined> = [];
    if (ctx?.tools?.register) {
      for (const t of staticTools) {
        const { execute, ...def } = stripGuideMeta(t);
        const definition = {
          ...def,
          output,
          timeoutMs: 180000,
          execute: (args: unknown, exec: ToolExecContext) =>
            guard(
              () =>
                badArgs(args) ||
                (
                  execute as (a: Record<string, unknown>, e: ToolExecContext) => Promise<ToolResult>
                )((args as Record<string, unknown>) || {}, exec),
            ),
        };
        offs.push(ctx.tools.register(definition));
      }
    }
    rebuild().catch((e) => log(`生成能力：${e instanceof Error ? e.message : String(e)}`));
    timer = setInterval(() => {
      rebuild().catch(() => {});
    }, REFRESH_MS);
    timer.unref?.();
    return () => {
      disposed = true;
      if (timer) clearInterval(timer);
      for (const off of offs)
        try {
          off?.();
        } catch {
          /* 忽略 */
        }
      for (const r of registered.values())
        try {
          r.off?.();
        } catch {
          /* 忽略 */
        }
      registered.clear();
    };
  }

  return { start, rebuild, run: runner.run, staticTools, defs: () => defs };
}
