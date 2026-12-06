import { err } from '../project/storage/store.ts';
import { errorMessage, errorStatus } from '../adapter/errors.ts';
import { browse, object, query, CONTENT_FILE_MAX } from './validation.ts';
import { AUDIO_MAX } from './audio.ts';
import type { Assets } from './assets.ts';
import type { AssetActor, AssetPage } from './contracts.ts';
import type { HostHttpRequest, HostHttpResponse, HostToolExec } from '../adapter/types.ts';

export function assetRoutes(assets: Assets) {
  const actor: AssetActor = { mode: 'human' };
  const route = (action: string) => async (req: HostHttpRequest, res: HostHttpResponse) => {
    const send = (status: number, value: unknown) => {
      res.statusCode = status;
      res.setHeader('content-type', 'application/json; charset=utf-8');
      res.setHeader('cache-control', 'no-store');
      res.end(JSON.stringify(value));
    };
    try {
      const q = Object.fromEntries(new URL(req.url || '/', 'http://x').searchParams);
      const method =
        action === 'assets'
          ? req.method
          : ['types', 'read', 'trash'].includes(action)
            ? 'GET'
            : 'POST';
      if (req.method !== method || !method || !['GET', 'POST'].includes(method))
        throw err(405, '请求方法不支持');
      let v: Record<string, unknown> = q;
      if (method === 'POST') {
        const iter = req[Symbol.asyncIterator]?.();
        if (!iter) throw err(400, '请求体不可读');
        const chunks: Buffer[] = [];
        let bytes = 0;
        const max =
          action === 'assets' || action === 'update'
            ? Math.max(Math.ceil(AUDIO_MAX / 3) * 4, CONTENT_FILE_MAX) + 512 * 1024
            : 512 * 1024;
        for await (const part of { [Symbol.asyncIterator]: () => iter }) {
          const c = Buffer.from(part);
          bytes += c.length;
          if (bytes > max) throw err(413, '请求过大');
          chunks.push(c);
        }
        try {
          v = object(JSON.parse(Buffer.concat(chunks).toString('utf8')));
        } catch {
          throw err(400, '请求体不是 JSON 对象');
        }
      }
      const result =
        action === 'types'
          ? await assets.typesWithCounts(actor, q.pack)
          : action === 'read'
            ? await assets.read(v, actor)
            : action === 'trash'
              ? assets.trash(v, actor)
              : action === 'restore'
                ? await assets.restore(v, actor)
                : action === 'purge'
                  ? assets.purgeTrash(v, actor)
                  : action === 'update'
                    ? await assets.update(v, actor)
                    : action === 'remove'
                      ? assets.remove(v, actor)
                      : method === 'GET'
                        ? await assets.list(v, actor)
                        : await assets.register(v, actor);
      send(200, result);
    } catch (e: unknown) {
      send(errorStatus(e) || 500, { error: errorMessage(e) });
    }
  };
  return {
    '/vw-api/assets/types': route('types'),
    '/vw-api/assets': route('assets'),
    '/vw-api/assets/item': route('read'),
    '/vw-api/assets/update': route('update'),
    '/vw-api/assets/remove': route('remove'),
    '/vw-api/assets/trash': route('trash'),
    '/vw-api/assets/restore': route('restore'),
    '/vw-api/assets/trash/purge': route('purge'),
  };
}

const line = (s: unknown, max = 180) =>
  String(s ?? '')
    .replace(/\s+/g, ' ')
    .slice(0, max);

const hasText = (v: unknown): v is string => typeof v === 'string' && v.trim().length > 0;

const folderLine = (f: AssetPage['folders'][number]) =>
  `文件夹 ${line(f.name)}${f.count !== undefined ? `（${f.count} 项）` : ''}${f.sampleTags?.length ? ` · 常见标签：${f.sampleTags.map((tag) => line(tag)).join('、')}` : ''}`;
const itemLine = (i: AssetPage['items'][number]) =>
  `${i.id} | ${i.path?.length ? `[${i.path.join('/')}] ` : ''}${line(i.label)}${
    i.tags?.length
      ? ` · 标签：${i.tags
          .slice(0, 5)
          .map((tag) => line(tag))
          .join('、')}`
      : ''
  } | ${line(i.description || i.preview?.text)}`;
const workshopHint =
  '可用 vw_assets({ action: "read", pack, type, id }) 查看详情，或用 register 登记资产。';
const referenceHint =
  '提示：传 path=["分类名"] 展开分类，或传 q="关键词" 模糊检索；选中参考 ID 后调用 vw_composition_ref_apply({ id }) 复制到当前项目（若未打开，先调用 vw_capabilities({ action: "open", pack: "composition", group: "reference" })）。';

export type AssetToolMode = 'creation' | 'workshop';
export type AssetToolExecute = (
  args: Record<string, unknown>,
  exec: HostToolExec,
) => Promise<{ ok: boolean; text: string }>;

export interface AssetToolDeps {
  assets: Assets;
  actorOf: (exec: HostToolExec) => AssetActor;
  execute?: AssetToolExecute;
}

export function buildAssetToolSchema(mode: AssetToolMode) {
  const isWorkshop = mode === 'workshop';
  const actionEnum = (
    isWorkshop ? ['types', 'list', 'read', 'register'] : ['types', 'list', 'read']
  ) as Array<'types' | 'list' | 'read' | 'register'>;
  const requiredHint = isWorkshop ? 'list、read、register 时必填' : 'list、read 时必填';
  const commonProperties = {
    action: {
      type: 'string' as const,
      enum: actionEnum,
      description: isWorkshop
        ? '操作类型：types（列出可用包与类型）、list（分页列出资产，必填 pack、type）、read（读取单条资产，必填 pack、type、id）、register（登记托管资产，必填 pack、type、label、content）。'
        : '操作类型：types（列出可用包与类型）、list（分页列出资产，必填 pack、type）、read（读取单条资产，必填 pack、type、id）。',
    },
    pack: {
      type: 'string' as const,
      description: `能力包名，如 composition 或 voice；${requiredHint}，可先用 action="types" 获取可用包。`,
    },
    type: {
      type: 'string' as const,
      description: `资产类型 ID，如 composition.reference 或 voice.timbre；${requiredHint}，可先用 action="types" 获取。`,
    },
    path: {
      anyOf: [
        { type: 'string' as const },
        { type: 'array' as const, items: { type: 'string' as const } },
      ],
      description: '可选分类层级路径，如 "自带" 或 ["分类", "子目录"]。',
    },
    q: {
      type: 'string' as const,
      description: '用于 types 或 list，支持中英文多词、领域同义词与模糊检索。',
    },
    recursive: {
      type: 'boolean' as const,
      description:
        '可选：是否跨子目录扁平分页列出（默认 false，推荐先看根目录分类再展开或用 q 模糊检索）',
    },
    cursor: {
      type: 'string' as const,
      description: '可选分页游标，传入上次结果返回的 next。',
    },
    limit: {
      type: 'integer' as const,
      minimum: 1,
      maximum: 50,
      description: '可选每页条数（默认 20，最大 50）。',
    },
    id: {
      type: 'string' as const,
      description: '资产 ID（如 a_... 或 m_...），read 时必填；可从 list 结果获取。',
    },
    pointer: {
      type: 'string' as const,
      maxLength: 512,
      description: '可选 JSON Pointer（仅 read JSON 资产过大时用于续读，以 / 开头）。',
    },
    offset: {
      type: 'integer' as const,
      minimum: 0,
      description: '可选 JSON 子字段续读偏移量（配合 pointer 使用）。',
    },
  };
  const writeProperties = {
    label: {
      type: 'string' as const,
      description: '资产展示名称，register 时必填。',
    },
    description: {
      type: 'string' as const,
      description: '可选资产说明。',
    },
    tags: {
      type: 'array' as const,
      items: { type: 'string' as const },
      description: '可选标签列表。',
    },
    content: {
      type: 'object' as const,
      description: '资产正文对象（kind 为 text / json / binary），register 时必填。',
      properties: {
        kind: { type: 'string' as const, enum: ['text', 'json', 'binary'] },
        text: { type: 'string' as const },
        mime: { type: 'string' as const },
        base64: { type: 'string' as const },
        attachments: {
          type: 'object' as const,
          description: 'JSON 附件：按 SHA-256 索引；制作成果优先使用包提供的保存工具自动打包。',
          additionalProperties: {
            type: 'object' as const,
            properties: { mime: { type: 'string' as const }, base64: { type: 'string' as const } },
            required: ['mime', 'base64'],
            additionalProperties: false,
          },
        },
      },
      required: ['kind'],
      additionalProperties: false,
    },
    extra: {
      type: 'object' as const,
      description: '可选扩展字符串字段（如样音原文 transcript）。',
      additionalProperties: { type: 'string' as const },
    },
  };
  return {
    type: 'object' as const,
    properties: isWorkshop ? { ...commonProperties, ...writeProperties } : commonProperties,
    required: ['action'],
    additionalProperties: false,
  };
}

type AssetParameter = Record<string, unknown>;

export function buildStrictAssetToolParameters(mode: AssetToolMode): AssetParameter {
  function project(schema: AssetParameter): AssetParameter {
    if (schema.type !== 'object') return { ...schema };
    if (schema.additionalProperties && typeof schema.additionalProperties === 'object') {
      return {
        type: 'array',
        description: schema.description,
        items: {
          type: 'object',
          properties: {
            key: { type: 'string' },
            value: project(object(schema.additionalProperties)),
          },
          required: ['key', 'value'],
          additionalProperties: false,
        },
      };
    }
    const required = new Set(Array.isArray(schema.required) ? schema.required : []);
    const properties = Object.fromEntries(
      Object.entries(object(schema.properties)).map(([key, value]) => {
        const field = project(object(value));
        return [key, required.has(key) ? field : { anyOf: [field, { type: 'null' }] }];
      }),
    );
    return {
      ...schema,
      properties,
      required: Object.keys(properties),
      additionalProperties: false,
    };
  }
  return project(buildAssetToolSchema(mode));
}

function decodeAssetMap(value: unknown) {
  const rows = Array.isArray(value)
    ? value
    : value && typeof value === 'object' && Array.isArray(object(value).entries)
      ? object(value).entries
      : undefined;
  if (!Array.isArray(rows)) return value;
  const keys = new Set<string>();
  return Object.fromEntries(
    rows.map((row) => {
      const entry = object(row);
      if (typeof entry.key !== 'string' || keys.has(entry.key) || !Object.hasOwn(entry, 'value'))
        throw err(400, '键值项无效或键重复');
      keys.add(entry.key);
      return [entry.key, entry.value];
    }),
  );
}

const omitNull = (args: AssetParameter) =>
  Object.fromEntries(Object.entries(args).filter(([, value]) => value !== null));

export function createAssetToolExecutor(
  assets: Assets,
  actorOf: (exec: HostToolExec) => AssetActor,
): AssetToolExecute {
  return async function execute(args: Record<string, unknown>, exec: HostToolExec) {
    try {
      args = omitNull(object(args));
      if (args.extra !== undefined) args.extra = decodeAssetMap(args.extra);
      if (args.content && typeof args.content === 'object' && !Array.isArray(args.content)) {
        const content = omitNull(object(args.content));
        if (content.attachments !== undefined)
          content.attachments = decodeAssetMap(content.attachments);
        args.content = content;
      }
      const actor = actorOf(exec);
      if (!actor || actor.role !== 'main' || !['creation', 'workshop'].includes(actor.mode))
        throw err(403, '需要已绑定的主 Agent 身份');
      if (args.action === 'types') {
        const { types: rows } = await assets.typesWithCounts(
          actor,
          typeof args.pack === 'string' ? args.pack : undefined,
        );
        const counts = new Map(rows.map((r) => [r.type, r.count]));
        const q = query({ ...args, path: [] }, 50, 20);
        const page = browse(
          rows.map((r) => ({
            id: r.type,
            label: r.label,
            description: `${r.pack} · ${r.description}`,
            source: 'remote' as const,
          })),
          q,
        );
        return {
          ok: true,
          text: [
            '资产类型：',
            ...page.items.map(
              (i) =>
                `${i.id} | ${line(i.label)}（${counts.get(i.id)} 项） | ${line(i.description)}`,
            ),
            ...(!page.items.length ? ['（没有匹配的资产类型，共 0 项）'] : []),
            ...(page.next ? [`还有更多，用 cursor 继续：${page.next}`] : []),
          ].join('\n'),
        };
      }
      if (args.action === 'register' && actor.mode !== 'workshop')
        throw err(403, '只有做法库可以登记资产');
      if (args.action !== 'list' && args.action !== 'read' && args.action !== 'register')
        throw err(
          400,
          `不支持的资产动作；请传入 action: "types" / "list" / "read"${actor.mode === 'workshop' ? ' / "register"' : ''}。`,
        );
      const missing: string[] = [];
      if (!hasText(args.pack)) missing.push('pack（能力包名，如 composition 或 voice）');
      if (!hasText(args.type))
        missing.push('type（资产类型 ID，如 composition.reference 或 voice.timbre）');
      if (missing.length) {
        throw err(
          400,
          `${args.action} 缺少必填参数：${missing.join('、')}。请先调用 vw_assets({ action: "types" }) 获取可用 pack 和 type。`,
        );
      }
      if (args.action === 'list') {
        const page = await assets.list(args, actor, 50, 20);
        const lines = [
          `${page.pack} / ${page.type} / ${page.path.join('/') || '根目录'}`,
          ...page.folders.map(folderLine),
          ...page.items.map(itemLine),
        ];
        if (!page.folders.length && !page.items.length) {
          if (hasText(args.q)) {
            const root = await assets.list(
              { pack: args.pack, type: args.type, path: [], limit: 12 },
              actor,
              12,
              12,
            );
            if (root.folders.length || root.items.length) {
              lines.push(
                `未找到匹配「${line(args.q.trim(), 300)}」的资产；该类型下可按以下分类浏览或换用更宽泛关键词：`,
                ...root.folders.map(folderLine),
                ...root.items.map(itemLine),
              );
            } else lines.push('（当前资产库为空，共 0 项）');
          } else lines.push('（当前目录为空，共 0 项）');
        }
        if (page.next) lines.push(`还有更多，用 cursor 继续：${page.next}`);
        if (
          actor.mode === 'workshop' &&
          (page.type === 'composition.reference' || (!page.items.length && !page.folders.length))
        )
          lines.push(workshopHint);
        else if (page.type === 'composition.reference') lines.push(referenceHint);
        return {
          ok: true,
          text: lines.join('\n'),
        };
      }
      if (args.action === 'read' && !hasText(args.id)) {
        throw err(
          400,
          `read 缺少必填参数：id（资产 ID）。请先调用 vw_assets({ action: "list", pack: "${args.pack}", type: "${args.type}" }) 获取可用 id。`,
        );
      }
      if (args.action === 'register') {
        const regMissing: string[] = [];
        if (!hasText(args.label)) regMissing.push('label（资产名称）');
        if (!args.content || typeof args.content !== 'object' || Array.isArray(args.content)) {
          regMissing.push('content（资产正文对象）');
        }
        if (regMissing.length) {
          throw err(400, `register 缺少必填参数：${regMissing.join('、')}。`);
        }
      }
      const item =
        args.action === 'read'
          ? await assets.read(args, actor)
          : await assets.register(args, actor);
      const cap = 12000;
      let body =
        (item.content && item.content.kind !== 'binary' ? item.content.text : '') ||
        JSON.stringify({ extra: item.extra, audio: item.audio, preview: item.preview });
      if (item.content?.kind === 'json') {
        const pointer = args.pointer ?? '',
          offset = args.offset ?? 0,
          limit = args.limit ?? 20;
        if (
          typeof pointer !== 'string' ||
          pointer.length > 512 ||
          (pointer && !pointer.startsWith('/')) ||
          typeof offset !== 'number' ||
          !Number.isSafeInteger(offset) ||
          offset < 0 ||
          typeof limit !== 'number' ||
          !Number.isInteger(limit) ||
          limit < 1 ||
          limit > 50
        )
          throw err(400, 'JSON 续读范围无效');
        let value: unknown = JSON.parse(item.content.text);
        for (const key of pointer
          ? pointer
              .slice(1)
              .split('/')
              .map((k) => k.replace(/~1/g, '/').replace(/~0/g, '~'))
          : []) {
          if (!value || typeof value !== 'object' || !Object.hasOwn(value, key))
            throw err(404, 'JSON 字段不存在');
          value = (value as Record<string, unknown>)[key];
        }
        body = JSON.stringify(value);
        if (Buffer.byteLength(body) > cap) {
          if (!value || typeof value !== 'object')
            throw err(413, 'JSON 单字段超过上限，请拆分内容');
          const keys = Object.keys(value);
          body = JSON.stringify({
            pointer,
            items: keys.slice(offset, offset + limit).map((k) => ({
              pointer: `${pointer}/${k.replace(/~/g, '~0').replace(/\//g, '~1')}`,
            })),
            next: offset + limit < keys.length ? offset + limit : null,
            total: keys.length,
            truncated: true,
            nextAction: 'read',
          });
          if (Buffer.byteLength(body) > cap) throw err(413, 'JSON 子字段路径超过上限');
        }
      } else if (args.pointer !== undefined || args.offset !== undefined)
        throw err(400, 'pointer/offset 只支持 JSON 资产');
      const attachmentCount =
        item.content?.kind === 'json' ? Object.keys(item.content.attachments || {}).length : 0;
      return {
        ok: true,
        text: `${item.id} | ${line(item.label)} | ${line(item.description)}${attachmentCount ? ` | ${attachmentCount} 个已打包附件（由使用工具还原）` : ''}\n${body.slice(0, cap)}${body.length > cap ? '\n正文已截断，完整内容可通过资产 item HTTP 接口读取。' : ''}`,
      };
    } catch (e: unknown) {
      return { ok: false, text: errorMessage(e) };
    }
  };
}

export function buildAssetToolDefinition(mode: AssetToolMode, deps: AssetToolDeps) {
  const isWorkshop = mode === 'workshop';
  const execute = deps.execute ?? createAssetToolExecutor(deps.assets, deps.actorOf);
  const browseGuide = isWorkshop
    ? 'types 看各类型总量，list 按 path 展开分类或用 q 模糊检索。' + workshopHint
    : 'types 看各类型总量，list（必填 pack、type）按 path 展开分类或用 q 模糊检索。选中 composition.reference 后用 vw_composition_ref_apply 导入项目，其它资产用 read（必填 pack、type、id）。';
  return {
    name: 'vw_assets' as const,
    mode: isWorkshop ? ('skill' as const) : ('production' as const),
    role: 'main' as const,
    group: 'read' as const,
    description:
      browseGuide +
      '默认 20、最多 50 条，next 用作下一次 cursor。' +
      (isWorkshop ? 'register 可登记托管资产。' : ''),
    guide:
      browseGuide +
      '大 JSON 按返回的 pointer 和 offset 续读。' +
      (isWorkshop ? 'register（必填 pack、type、label、content）仅在做法库登记托管资产。' : ''),
    parameters: buildAssetToolSchema(mode),
    execute,
  };
}

export function assetTool(
  assets: Assets,
  actorOf: (exec: HostToolExec) => AssetActor,
  writable = false,
) {
  return buildAssetToolDefinition(writable ? 'workshop' : 'creation', { assets, actorOf });
}
