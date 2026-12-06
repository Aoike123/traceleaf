import { err } from '../project/storage/store.ts';
import { createAssetStore, type AssetStoreUpdatePatch } from './store.ts';
import {
  assetPath,
  browse,
  content,
  cursorRead,
  cursorWrite,
  digest,
  extra,
  input,
  metadata,
  object,
  query,
  text,
} from './validation.ts';
import type {
  AssetActor,
  AssetContext,
  AssetItem,
  AssetSource,
  AssetType,
  AssetUpdateInput,
} from './contracts.ts';

const SOURCES = ['bundled', 'local', 'remote', 'managed'];
const packName = (p: unknown) => {
  if (typeof p !== 'string' || !/^[a-z][a-z0-9-]{0,63}$/.test(p)) throw err(400, 'pack 无效');
  return p;
};
export function createAssets({
  root,
  allowed = (_pack: string, _actor: AssetActor) => false,
}: {
  root: string;
  allowed?: (pack: string, actor: AssetActor) => boolean;
}) {
  const store = createAssetStore(root);
  const registry = new Map<
    string,
    {
      pack: string;
      def: AssetType;
      active: () => boolean;
      keys: Map<string, { source: AssetSource; key: string }>;
    }
  >();
  const access = (pack: string, actor: AssetActor) => {
    if (!actor || !['human', 'workshop', 'creation'].includes(actor.mode))
      throw err(403, '缺少资产调用身份');
    if (actor.mode === 'human') return true;
    if (actor.role !== 'main') return false;
    return actor.mode === 'workshop' || (!!actor.dir && allowed(pack, actor));
  };
  function registerType(pack: string, def: AssetType, active = () => true) {
    packName(pack);
    object(def);
    if (
      typeof def.type !== 'string' ||
      !new RegExp('^' + pack + '\\.[a-z][a-z0-9.-]{0,63}$').test(def.type) ||
      registry.has(def.type)
    )
      throw err(400, '资产类型重复或命名空间不符');
    text(def.label, 'label', 160);
    text(def.description, 'description', 2000, true);
    if (
      !['reference', 'user'].includes(def.assetClass) ||
      !Array.isArray(def.sources) ||
      !def.sources.length ||
      def.sources.some((s) => !SOURCES.includes(s)) ||
      typeof def.list !== 'function' ||
      typeof def.read !== 'function' ||
      (def.register && (!def.sources.includes('managed') || typeof def.register !== 'function')) ||
      (def.sources.includes('managed') && !def.register)
    )
      throw err(400, '资产类型声明不完整');
    const row = {
      pack,
      def: Object.freeze({ ...def, sources: [...def.sources] }),
      active,
      keys: new Map<string, { source: AssetSource; key: string }>(),
    };
    registry.set(def.type, row);
    return () => {
      if (registry.get(def.type) === row) registry.delete(def.type);
    };
  }
  function get(v: unknown, actor: AssetActor, write = false) {
    const obj = object(v),
      pack = packName(obj.pack),
      type = typeof obj.type === 'string' ? obj.type : '',
      row = registry.get(type);
    if (!row || row.pack !== pack || !row.active() || !access(pack, actor))
      throw err(403, '资产类型未启用或当前身份不可访问');
    if (write && (actor.mode === 'creation' || !row.def.register))
      throw err(403, '当前身份或类型不允许登记和修改');
    return row;
  }
  function context(row: ReturnType<typeof get>, persist = true): AssetContext {
    return {
      id: (source, key) => {
        if (
          !row.active() ||
          registry.get(row.def.type) !== row ||
          !row.def.sources.includes(source)
        )
          throw err(403, '资产来源或类型已撤销');
        const id = 'a_' + digest([row.pack, row.def.type, source, text(key, '外部键', 2000)]);
        if (persist) store.identity(row.pack, row.def.type, id, { source, key });
        row.keys.set(id, { source, key });
        return id;
      },
      key: (id) => row.keys.get(id) || store.identity(row.pack, row.def.type, id),
      managed: () => store.list(row.pack, row.def.type),
      browse,
    };
  }
  function cleanItem(item: AssetItem, def: AssetType, full = false): AssetItem {
    object(item);
    if (!/^(?:a_[a-f0-9]{64}|m_[a-f0-9]{32})$/.test(item.id) || !def.sources.includes(item.source))
      throw err(502, '包返回非法资产身份或来源');
    const info = metadata(item),
      out: AssetItem = { id: item.id, ...info, source: item.source };
    if (item.audio) out.audio = structuredClone(item.audio);
    const cloneReady = item.cloneReady ?? def.isCloneReady?.(item);
    if (typeof cloneReady === 'boolean') out.cloneReady = cloneReady;
    if (full && item.extra) out.extra = extra(item.extra);
    for (const k of ['revision', 'updatedAt'] as const)
      if (item[k] !== undefined) out[k] = text(item[k], k, 160);
    if (item.preview) {
      const p = object(item.preview);
      if (p.kind !== 'text' && p.kind !== 'audio' && p.kind !== 'image' && p.kind !== 'video')
        throw err(502, '预览类型不合法');
      out.preview = { kind: p.kind };
      if (p.text !== undefined) out.preview.text = text(p.text, 'preview.text', 2000, true);
      if (p.url !== undefined) {
        const url = text(p.url, 'preview.url', 2000);
        // 预览只走宿主受控路由，远端地址和凭据留在适配器内。
        if (!url.startsWith('/vw-api/') || /[\\\r\n]/.test(url))
          throw err(502, '预览必须使用宿主媒体路由');
        out.preview.url = url;
      }
    }
    if (full && item.content && item.content.kind !== 'binary') out.content = content(item.content);
    return out;
  }
  function types(actor: AssetActor, pack?: string) {
    if (pack) packName(pack);
    return {
      types: [...registry.values()]
        .filter((r) => (!pack || r.pack === pack) && r.active() && access(r.pack, actor))
        .map(({ pack, def }) => ({
          pack,
          type: def.type,
          label: def.label,
          description: def.describe?.() ?? def.description,
          assetClass: def.assetClass,
          sources: [...def.sources],
          writable: !!def.register,
          count: store.count(pack, def.type),
          ...(def.input ? { input: structuredClone(def.input) } : {}),
        })),
    };
  }
  async function typesWithCounts(actor: AssetActor, pack?: string) {
    const base = types(actor, pack);
    const enriched = await Promise.all(
      base.types.map(async (entry) => {
        const row = registry.get(entry.type);
        if (
          !row ||
          (!row.def.sources.includes('bundled') && !row.def.sources.includes('local')) ||
          row.def.sources.includes('remote')
        ) {
          return entry;
        }
        try {
          let total = 0;
          let cursor: string | undefined;
          const seen = new Set<string>();
          for (;;) {
            const page = await row.def.list(
              { path: [], q: '', recursive: true, limit: 100, cursor },
              context(row, false),
            );
            total += page.items.length;
            if (!page.next) break;
            if (seen.has(page.next)) throw err(502, '资产目录返回重复游标');
            seen.add(page.next);
            cursor = page.next;
          }
          return { ...entry, count: total };
        } catch {
          return entry;
        }
      }),
    );
    return { types: enriched };
  }
  async function list(v: unknown, actor: AssetActor, max = 100, fallback = 50) {
    const obj = object(v),
      row = get(obj, actor),
      q = query(obj, max, fallback),
      scope = [row.pack, row.def.type, q.path, q.q, !!q.recursive, q.source];
    const inner = cursorRead(q.cursor, scope);
    if (inner !== undefined && typeof inner !== 'string') throw err(400, 'cursor 无效');
    const page = await row.def.list({ ...q, cursor: inner }, context(row));
    if (get(obj, actor) !== row) throw err(403, '资产类型已撤销');
    if (
      !Array.isArray(page.folders) ||
      !Array.isArray(page.items) ||
      page.folders.length + page.items.length > q.limit
    )
      throw err(502, '包未遵守资产分页上限');
    const folders = page.folders.map((f) => ({
      name: assetPath([f.name])[0],
      ...(f.label ? { label: text(f.label, 'folder.label', 160) } : {}),
      ...(Array.isArray(f.sampleTags) && f.sampleTags.length
        ? {
            sampleTags: f.sampleTags
              .slice(0, 5)
              .map((tag) =>
                text(typeof tag === 'string' ? tag.slice(0, 80) : tag, 'folder.sampleTags', 80),
              ),
          }
        : {}),
      ...(f.count !== undefined && Number.isSafeInteger(f.count) && f.count >= 0
        ? { count: f.count }
        : {}),
    }));
    return {
      pack: row.pack,
      type: row.def.type,
      path: q.path,
      folders,
      items: page.items.map((i) => cleanItem(i, row.def)),
      ...(page.next ? { next: cursorWrite(text(page.next, 'next', 2500), scope) } : {}),
    };
  }
  async function read(v: unknown, actor: AssetActor) {
    const obj = object(v),
      row = get(obj, actor),
      id = text(obj.id, 'id', 100);
    // 自带条目可以从只读搜索直接打开；重启后由小型目录重建身份，不要求先列目录落盘。
    if (id.startsWith('a_') && !row.keys.has(id) && row.def.search)
      await row.def.search({ path: [], q: '', limit: 1 }, context(row, false));
    const item = id.startsWith('m_')
      ? store.load(row.pack, row.def.type, id, true)
      : await row.def.read(id, context(row));
    if (get(obj, actor) !== row) throw err(403, '资产类型已撤销');
    if (item.id !== id) throw err(502, '包返回了其它资产');
    const out = cleanItem(item, row.def, true);
    if (out.audio)
      out.preview = {
        kind: 'audio',
        url:
          '/vw-api/p/' +
          encodeURIComponent(row.pack) +
          '/preview?' +
          new URLSearchParams({ pack: row.pack, type: row.def.type, id: out.id }),
      };
    return out;
  }
  async function register(v: unknown, actor: AssetActor, captureCheck?: () => void) {
    const obj = object(v);
    const capturing = actor.mode === 'creation' && !!captureCheck;
    const row = get(obj, actor, !capturing);
    if (capturing && (!row.def.capture || !row.def.register || actor.role !== 'main'))
      throw err(403, '该类型不允许保存创作成果');
    captureCheck?.();
    const registerFn = row.def.register;
    if (!registerFn) throw err(403, '当前身份或类型不允许登记和修改');
    const value = input(obj),
      result = await registerFn(structuredClone(value));
    const checked = content(result.content);
    captureCheck?.();
    if (get(obj, actor, !capturing) !== row) throw err(403, '资产类型已撤销');
    const preview = cleanItem(
      { id: 'm_' + '0'.repeat(32), ...value, source: 'managed', preview: result.preview },
      row.def,
    ).preview;
    const versionKey =
      result.versionKey === undefined ? undefined : text(result.versionKey, 'versionKey', 160);
    const created = store.register(
      row.pack,
      row.def.type,
      { ...value, content: checked },
      preview,
      versionKey,
    );
    return read({ ...obj, id: created.id }, actor);
  }
  async function update(v: unknown, actor: AssetActor) {
    const obj = object(v),
      row = get(obj, actor, true);
    const allowedKeys = [
      'pack',
      'type',
      'id',
      'label',
      'description',
      'tags',
      'path',
      'revision',
      'extra',
      'content',
      'transcriptChecked',
    ];
    if (Object.keys(obj).some((k) => !allowedKeys.includes(k)))
      throw err(400, 'update 含不支持的字段');
    if (obj.transcriptChecked !== undefined && typeof obj.transcriptChecked !== 'boolean')
      throw err(400, 'transcriptChecked 必须是布尔值');
    const id = text(obj.id, 'id', 100);
    const patch: AssetStoreUpdatePatch = {};
    for (const k of ['label', 'description', 'tags', 'path', 'revision'] as const)
      if (obj[k] !== undefined) patch[k] = obj[k];
    if (obj.extra !== undefined) patch.extra = extra(obj.extra);
    if (obj.content !== undefined) patch.content = content(obj.content);
    if (row.def.update) {
      const existing = store.load(row.pack, row.def.type, id, true);
      const hookInput: AssetUpdateInput = {
        ...(patch.label !== undefined ? { label: patch.label as string } : {}),
        ...(patch.description !== undefined ? { description: patch.description as string } : {}),
        ...(patch.tags !== undefined ? { tags: patch.tags as string[] } : {}),
        ...(patch.path !== undefined ? { path: patch.path as string[] } : {}),
        ...(patch.extra !== undefined ? { extra: patch.extra } : {}),
        ...(patch.content !== undefined ? { content: patch.content } : {}),
        ...(obj.transcriptChecked !== undefined
          ? { transcriptChecked: obj.transcriptChecked }
          : {}),
      };
      const result = await row.def.update(structuredClone(hookInput), structuredClone(existing));
      if (get(obj, actor, true) !== row) throw err(403, '资产类型已撤销');
      if (result?.content !== undefined) patch.content = content(result.content);
      if (result?.extra !== undefined) patch.extra = extra(result.extra);
      if (result?.preview !== undefined) {
        patch.preview = cleanItem(
          { id: existing.id, label: existing.label, source: 'managed', preview: result.preview },
          row.def,
        ).preview;
      }
    }
    store.update(row.pack, row.def.type, id, patch);
    return read({ pack: row.pack, type: row.def.type, id }, actor);
  }
  function remove(v: unknown, actor: AssetActor) {
    const obj = object(v),
      row = get(obj, actor, true);
    return store.remove(row.pack, row.def.type, text(obj.id, 'id', 100), obj.revision);
  }
  function trash(v: unknown, actor: AssetActor) {
    const row = get(v, actor, true);
    return { pack: row.pack, type: row.def.type, items: store.listTrash(row.pack, row.def.type) };
  }
  async function restore(v: unknown, actor: AssetActor) {
    const obj = object(v),
      row = get(obj, actor, true);
    const restored = store.restore(row.pack, row.def.type, text(obj.recoveryId, 'recoveryId', 120));
    return read({ pack: row.pack, type: row.def.type, id: restored.id }, actor);
  }
  function purgeTrash(v: unknown, actor: AssetActor) {
    const obj = object(v),
      row = get(obj, actor, true);
    const recoveryId =
      obj.recoveryId === undefined ? undefined : text(obj.recoveryId, 'recoveryId', 120);
    return {
      pack: row.pack,
      type: row.def.type,
      ...store.purgeTrash(row.pack, row.def.type, recoveryId),
    };
  }
  function binary(v: unknown, actor: AssetActor) {
    const obj = object(v),
      row = get(obj, actor);
    return store.binary(row.pack, row.def.type, text(obj.id, 'id', 100));
  }
  async function search(q: string, limit = 51) {
    text(q, 'q', 300, true);
    const results: Array<{ pack: string; type: string; typeLabel: string; item: AssetItem }> = [];
    let budget = 2000,
      truncated = false;
    for (const row of registry.values()) {
      if (!row.active()) continue;
      if (budget <= 0 || results.length >= limit) {
        truncated = true;
        break;
      }
      const ctx: AssetContext = {
        ...context(row, false),
        // 搜索只需要可重算的外部身份；不能为了目录定位而写 identities 或读取正文。
        managed: () => {
          const rows = store.list(row.pack, row.def.type, budget + 1);
          if (rows.length > budget) truncated = true;
          const allowed = rows.slice(0, budget);
          budget -= allowed.length;
          return allowed;
        },
      };
      const query = { path: [], q, limit: Math.min(100, limit - results.length) };
      const page = row.def.search
        ? await row.def.search(query, ctx)
        : ctx.browse(ctx.managed(), query);
      if (!row.def.search && row.def.sources.some((s) => s !== 'managed')) truncated = true;
      budget--;
      if (page.next) truncated = true;
      if (!row.active() || registry.get(row.def.type) !== row) continue;
      if (page.items.length > Math.min(100, limit - results.length))
        throw err(502, '包未遵守检索上限');
      for (const item of page.items)
        results.push({
          pack: row.pack,
          type: row.def.type,
          typeLabel: row.def.label,
          item: cleanItem(item, row.def),
        });
      if (page.folders.length) truncated = true;
    }
    return { results, truncated };
  }
  return {
    registerType,
    types,
    typesWithCounts,
    list,
    read,
    register,
    update,
    remove,
    trash,
    restore,
    purgeTrash,
    binary,
    search,
  };
}
export type Assets = ReturnType<typeof createAssets>;
