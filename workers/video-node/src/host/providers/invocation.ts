import { filterCatalogByCategories } from '../../../drivers/shared/runtime-helpers.ts';
import { CANONICAL } from '../media/media-schema.ts';
import { err, makeHttp, normalizeProviderState } from './provider-kinds.ts';
import type { ProviderCatalog, ProviderIO, ProviderKind } from './provider-kinds.ts';

const canonicalMap = CANONICAL as Record<string, { category: string } | undefined>;

/** 只有驱动接收凭据。包拿到绑定当前服务商的操作。 */
export function bindProvider(
  kind: ProviderKind,
  context: () => Promise<ProviderIO>,
  download = makeHttp({}),
  categories?: string[],
) {
  const permits = (category?: string) => !categories || categories.includes(category || '');
  const filter = (catalog: ProviderCatalog): ProviderCatalog => {
    if (!categories) return catalog;
    const filtered = filterCatalogByCategories(
      catalog,
      categories,
      (n) => canonicalMap[n]?.category,
    );
    const names = new Set([
      ...Object.keys(filtered.supports),
      ...(filtered.extras || []).map((t) => t.name),
    ]);
    const ids = new Set(
      Object.values(filtered.models || {})
        .flatMap((list) => list || [])
        .map((m) => m.id),
    );
    return {
      ...filtered,
      schemas: Object.fromEntries(
        Object.entries(catalog.schemas || {}).filter(([n]) => names.has(n)),
      ),
      raw: {
        models: catalog.raw?.models?.filter((m) =>
          Boolean(
            m && typeof m === 'object' && 'id' in m && ids.has(String((m as { id?: unknown }).id)),
          ),
        ),
      },
    };
  };
  const baseCatalog: ProviderCatalog = {
    supports: kind.supports || {},
    extras: kind.extras,
    models: kind.models,
    ...(kind.supportsManagedVoice !== undefined
      ? { supportsManagedVoice: kind.supportsManagedVoice }
      : {}),
  };
  const catalogOf = async (io: ProviderIO) => (kind.catalog ? kind.catalog(io) : baseCatalog);
  const requireTool = (catalog: ProviderCatalog, name: string) => {
    if (!Object.hasOwn(catalog.supports, name) && !catalog.extras?.some((t) => t.name === name))
      throw err(403, '服务商调用不属于此功能模块的能力范围');
  };
  const {
    cancel: cancelFn,
    importAsset: importFn,
    extra: extraFn,
    artifact: artFn,
    artifactContent: artContentFn,
  } = kind;
  return {
    id: kind.id,
    label: kind.label,
    ...filter(baseCatalog),
    optionsDoc: Object.fromEntries(
      Object.entries(kind.optionsDoc || {}).filter(([c]) => permits(c)),
    ),
    inlineAssets: kind.inlineAssets,
    supportsManagedVoice: kind.supportsManagedVoice,
    download,
    catalog: kind.catalog && (async () => filter(await catalogOf(await context()))),
    probe: async () => kind.probe(await context()),
    submit: async (input: Parameters<NonNullable<ProviderKind['submit']>>[1]) => {
      const io = await context();
      const catalog = await catalogOf(io);
      requireTool(filter(catalog), input.tool);
      const r = await kind.submit(io, { ...input, catalog });
      return { ...r, state: normalizeProviderState(r.state) };
    },
    poll: async (input: Parameters<NonNullable<ProviderKind['poll']>>[1]) => {
      const r = await kind.poll(await context(), input);
      return { ...r, state: normalizeProviderState(r.state) };
    },
    cancel:
      cancelFn &&
      (async (input: Parameters<NonNullable<ProviderKind['cancel']>>[1]) =>
        cancelFn(await context(), input)),
    importAsset:
      importFn &&
      (async (input: Parameters<NonNullable<ProviderKind['importAsset']>>[1]) =>
        importFn(await context(), input)),
    extra:
      extraFn &&
      (async (input: Parameters<NonNullable<ProviderKind['extra']>>[1]) => {
        const io = await context();
        const { name, args, model } = input;
        requireTool(filter(await catalogOf(io)), name);
        return extraFn(io, { name, args, model });
      }),
    artifact:
      artFn &&
      (async (input: Parameters<NonNullable<ProviderKind['artifact']>>[1]) =>
        artFn(await context(), input)),
    artifactContent:
      artContentFn &&
      (async (input: Parameters<NonNullable<ProviderKind['artifactContent']>>[1]) =>
        artContentFn(await context(), input)),
  };
}
export type ProviderInvocation = ReturnType<typeof bindProvider>;
