// 打开状态绑定一次真实执行身份，不按可复用的 sessionId 保存。
// 包目录依旧是契约事实源；这里仅保存已读版本的会话选择。
import path from 'node:path';
import type { CapabilityActor, CapabilityResolution, ResolvedPackTool } from './capabilities.ts';

export const DISCLOSURE_LIMIT = 20;
export const DISCLOSURE_BYTES = 24000;
export const EXTERNAL_MCP_OPEN_LIMIT = 128;
export const EXTERNAL_MCP_OPEN_BYTES = 512000;
export const CAPABILITY_DESCRIPTION =
  '按需发现与申请能力包：catalog 查全部已安装包的摘要；tools 指定 pack 查可发现工具；describe 指定 tool 读契约；open 指定 tool 或 pack+group 后调用；close 撤回；request_enable 向用户申请启用未授权的包。';
export const capabilityParameters = {
  action: {
    type: 'string',
    enum: ['catalog', 'tools', 'describe', 'open', 'close', 'request_enable'],
  },
  pack: { type: 'string', maxLength: 40 },
  group: { type: 'string', maxLength: 40 },
  tool: { type: 'string', maxLength: 120 },
  q: { type: 'string', maxLength: 160 },
  reason: { type: 'string', maxLength: 500 },
  scopeHint: { type: 'string', enum: ['session', 'project'] },
  cursor: { type: 'integer', minimum: 0 },
  limit: { type: 'integer', minimum: 1, maximum: DISCLOSURE_LIMIT },
  revision: { type: 'integer', minimum: 1 },
  section: { type: 'string', enum: ['parameters', 'output', 'guide', 'contract'] },
  pointer: { type: 'string', maxLength: 512 },
};
type State = { context: string; revision: number; opened: Map<string, string> };
type DiscoverableTool = ResolvedPackTool & { pack: string };
function fail(message: string): never {
  throw new Error(message);
}
const brief = (value: unknown, max = 200) =>
  String(value || '')
    .replace(/\s+/g, ' ')
    .slice(0, max);
const pointerKey = (value: string) => value.replace(/~/g, '~0').replace(/\//g, '~1');
const dirKey = (dir: string) => {
  const r = path.resolve(String(dir || ''));
  return process.platform === 'win32' ? r.toLowerCase() : r;
};

export function packDisabledPayload(pack: { name: string; label?: string; riskTier?: string }) {
  const riskTier = pack.riskTier === 'core' ? 'core' : 'elevated';
  const message = `能力包「${pack.label || pack.name}」（${pack.name}）当前未启用，不可查看或调用其工具。请调用 vw_capabilities({ action: 'request_enable', pack: '${pack.name}', reason: '...' }) 向用户申请启用。`;
  return {
    ok: false as const,
    error: 'pack_disabled' as const,
    code: 'pack_disabled' as const,
    pack: pack.name,
    riskTier,
    message,
  };
}

export interface RequestEnableContext {
  actor: CapabilityActor;
  pack: CapabilityResolution['packages'][number];
  reason: string;
  scopeHint: 'session' | 'project';
}

export function createToolDisclosure({
  resolve,
  onRequestEnable,
}: {
  resolve: (dir: string, actor: CapabilityActor) => CapabilityResolution;
  onRequestEnable?: (ctx: RequestEnableContext) => {
    ok: boolean;
    pending?: boolean;
    requestId?: string;
    pack: string;
    scopeHint?: 'session' | 'project';
    error?: string;
    code?: string;
    message?: string;
  };
}) {
  let states = new WeakMap<object, State>();
  function state(actor: CapabilityActor, catalog: CapabilityResolution): State | null {
    if (!actor.scope || typeof actor.scope !== 'object') return null;
    const context = JSON.stringify([
      actor.dir ? dirKey(actor.dir) : '',
      actor.mode,
      actor.role,
      catalog.environmentRevision,
    ]);
    let value = states.get(actor.scope);
    // 目录、角色、项目或配置变化后要求重开，旧 schema 不能继续授予调用。
    if (!value || value.context !== context || value.revision !== catalog.catalogRevision) {
      value = { context, revision: catalog.catalogRevision, opened: new Map() };
      states.set(actor.scope, value);
    }
    return value;
  }
  function resolved(
    dir: string,
    actor: CapabilityActor = { mode: 'creation', role: 'main' },
  ): CapabilityResolution {
    const catalog = resolve(dir, actor),
      session = state({ ...actor, dir }, catalog);
    return {
      ...catalog,
      packages: catalog.packages.map((pack) => ({
        ...pack,
        tools: pack.tools.map((tool) => {
          const opened =
            tool.loading === 'on-demand'
              ? session?.opened.get(tool.name) === tool.schemaHash
              : tool.opened;
          return {
            ...tool,
            eligible: tool.callable,
            opened: !!opened,
            callable: tool.callable && !!opened,
            reasons: [
              ...tool.reasons,
              ...(tool.loading === 'on-demand' && !opened ? ['工具未在当前会话打开'] : []),
            ],
          };
        }),
      })),
    };
  }
  function query(actor: CapabilityActor, args: Record<string, unknown> = {}) {
    if (!args || typeof args !== 'object' || Array.isArray(args)) fail('查询参数必须是对象');
    for (const key of Object.keys(args))
      if (!Object.hasOwn(capabilityParameters, key)) fail(`未知查询字段：${key}`);
    const action = args.action ?? 'catalog';
    if (typeof action !== 'string' || !capabilityParameters.action.enum.includes(action))
      fail('不支持的能力操作');
    for (const key of ['pack', 'group', 'tool', 'q', 'pointer', 'reason'] as const) {
      const max = capabilityParameters[key].maxLength;
      if (args[key] !== undefined && (typeof args[key] !== 'string' || args[key].length > max))
        fail(`${key} 格式不正确`);
    }
    if (
      args.scopeHint !== undefined &&
      args.scopeHint !== 'session' &&
      args.scopeHint !== 'project'
    ) {
      fail('scopeHint 只能是 session 或 project');
    }
    const cursor = args.cursor ?? 0,
      limit = args.limit ?? DISCLOSURE_LIMIT;
    if (
      typeof cursor !== 'number' ||
      !Number.isSafeInteger(cursor) ||
      cursor < 0 ||
      typeof limit !== 'number' ||
      !Number.isInteger(limit) ||
      limit < 1 ||
      limit > DISCLOSURE_LIMIT
    )
      fail('分页范围不正确');
    const catalog = resolved(actor.dir || '', actor);
    if (args.revision !== undefined && args.revision !== catalog.catalogRevision)
      fail('能力目录已变化，请重新查询');
    const installedPackages = catalog.packages.filter((p) => p.installed !== false);
    const activePackages = catalog.packages.filter((p) => actor.mode === 'workshop' || p.enabled);
    const tools: DiscoverableTool[] = activePackages.flatMap((p) =>
      p.tools.filter((t) => t.discoverable).map((t) => ({ ...t, pack: p.name })),
    );
    const meta = {
      catalogRevision: catalog.catalogRevision,
      environmentRevision: catalog.environmentRevision,
    };
    const page = <T>(items: T[], extra: Record<string, unknown> = {}) => {
      let count = Math.min(limit, Math.max(0, items.length - cursor));
      while (true) {
        const result = {
          ...meta,
          ...extra,
          items: items.slice(cursor, cursor + count),
          next: cursor + count < items.length ? cursor + count : null,
          total: items.length,
        };
        if (Buffer.byteLength(JSON.stringify(result)) <= DISCLOSURE_BYTES) return result;
        if (count <= 1) fail('单项摘要超过返回上限，需要包作者缩短字段');
        count--;
      }
    };
    const searchQ = typeof args.q === 'string' ? args.q : '';
    const matches = (item: unknown) =>
      !searchQ || JSON.stringify(item).toLowerCase().includes(searchQ.toLowerCase());
    const enabledPackCount = catalog.packages.filter((p) => p.enabled).length;
    const summary = (t: DiscoverableTool) => ({
      id: t.contract.id,
      name: t.name,
      pack: t.pack,
      group: t.discoveryGroup || 'general',
      description: brief(t.description),
      opened: t.opened,
      callable: t.callable,
      effect: t.contract.effect,
      loading: t.loading || 'external',
      reasons: t.reasons.map((r) => brief(r)),
      schemaHash: t.schemaHash,
      ...(t.modes?.length ? { modes: t.modes } : {}),
      ...(t.supportsProviderOptions !== undefined
        ? { supportsProviderOptions: t.supportsProviderOptions }
        : {}),
      ...(t.modelSchemaKey ? { modelSchemaKey: t.modelSchemaKey } : {}),
    });
    if (action === 'catalog')
      return page(
        installedPackages
          .map((p) => {
            const totalTools = p.enabled
              ? p.tools.filter((t) => t.discoverable).length
              : p.tools.filter(
                  (t) =>
                    !actor.role ||
                    !t.contract?.roles ||
                    (t.contract.roles as readonly string[]).includes(actor.role),
                ).length;
            return {
              name: p.name,
              label: brief(p.label, 60) || p.name,
              description: brief(p.description),
              summary: brief(p.summary || p.description || p.label || p.name, 80),
              riskTier: p.riskTier || 'elevated',
              health: p.health,
              enabled: p.enabled,
              configReady: p.configReady ?? true,
              toolCount: totalTools,
              openedCount: p.enabled ? p.tools.filter((t) => t.opened && t.discoverable).length : 0,
              nextAction: p.nextAction || 'tools',
            };
          })
          .filter((p) => (!args.pack || p.name === args.pack) && matches(p)),
        { enabledPackCount, filtered: Boolean(args.pack || searchQ) },
      );
    if (action === 'request_enable') {
      const packName = typeof args.pack === 'string' ? args.pack.trim() : '';
      if (actor.mode !== 'creation') {
        return {
          ok: false,
          pack: packName,
          error: 'forbidden_mode',
          code: 'forbidden_mode',
          message: '仅创作模式（creation mode）可申请启用能力包，做法库（workshop）不可申请。',
        };
      }
      if (actor.role !== 'main') {
        return {
          ok: false,
          pack: packName,
          error: 'forbidden_actor',
          code: 'forbidden_actor',
          message: '只有主创作代理（main actor）可以申请启用能力包，子代理（subagent）不可申请。',
        };
      }
      const targetPack = installedPackages.find((p) => p.name === packName);
      if (!packName || !targetPack) {
        return {
          ok: false,
          pack: packName,
          error: 'unknown_pack',
          code: 'unknown_pack',
          message: `未安装能力包「${packName}」（unknown pack）`,
        };
      }
      if (targetPack.health !== 'ready') {
        return {
          ok: false,
          pack: packName,
          error: 'unhealthy_pack',
          code: 'unhealthy_pack',
          message: `能力包「${packName}」当前不健康（${targetPack.health}），无法申请启用。`,
        };
      }
      if (targetPack.enabled) {
        return {
          ok: false,
          pack: packName,
          error: 'already_enabled',
          code: 'already_enabled',
          message: `能力包「${packName}」在当前环境已启用（already enabled）。`,
        };
      }
      const reason = typeof args.reason === 'string' ? args.reason.trim() : '';
      if (!reason) {
        return {
          ok: false,
          pack: packName,
          error: 'missing_reason',
          code: 'missing_reason',
          message: '申请启用能力包必须提供 reason 说明原因。',
        };
      }
      const scopeHint = args.scopeHint === 'session' ? 'session' : 'project';
      if (!onRequestEnable) {
        return {
          ok: false,
          pack: packName,
          error: 'request_enable_unavailable',
          code: 'request_enable_unavailable',
          message: '当前宿主未启用动态能力申请通道。',
        };
      }
      return onRequestEnable({ actor, pack: targetPack, reason, scopeHint });
    }
    if (action === 'tools') {
      if (!args.pack) fail('查询工具先指定 pack');
      const targetPack = catalog.packages.find((p) => p.name === args.pack);
      if (targetPack && actor.mode !== 'workshop' && !targetPack.enabled) {
        return packDisabledPayload(targetPack);
      }
      const packEnabled = !!targetPack?.enabled;
      const packStatus = !targetPack
        ? 'missing'
        : actor.mode !== 'workshop' && !targetPack.enabled
          ? 'disabled'
          : targetPack.health;
      const filtered = Boolean(args.group || searchQ);
      const matched = tools
        .filter(
          (t) =>
            t.pack === args.pack && (!args.group || (t.discoveryGroup || 'general') === args.group),
        )
        .map(summary)
        .filter(matches);
      const note =
        matched.length === 0
          ? !targetPack
            ? '未找到该节点包'
            : actor.mode !== 'workshop' && !targetPack.enabled
              ? '该节点包在当前项目未启用'
              : filtered
                ? '当前过滤条件无匹配工具'
                : '该节点包无独立按需工具（仅提供节点类型）'
          : undefined;
      return page(matched, {
        enabledPackCount,
        packEnabled,
        packStatus,
        filtered,
        ...(note ? { note } : {}),
      });
    }
    if (action === 'describe') {
      const scopedPack =
        typeof args.pack === 'string' && args.pack
          ? catalog.packages.find((p) => p.name === args.pack)
          : undefined;
      if (scopedPack && actor.mode !== 'workshop' && !scopedPack.enabled) {
        return packDisabledPayload(scopedPack);
      }
      if (typeof args.tool === 'string' && args.tool) {
        const ownerPack = catalog.packages.find((p) =>
          p.tools.some((t) => t.name === args.tool || t.contract.id === args.tool),
        );
        if (ownerPack && actor.mode !== 'workshop' && !ownerPack.enabled) {
          return packDisabledPayload(ownerPack);
        }
      }
      if (!args.tool) fail('读取契约需要 tool');
      const tool = tools.find((t) => t.name === args.tool || t.contract.id === args.tool);
      if (!tool) fail('工具不存在或当前身份不可发现');
      const section = args.section ?? 'parameters';
      if (typeof section !== 'string' || !capabilityParameters.section.enum.includes(section))
        fail('未知契约部分');
      let value: unknown =
        section === 'parameters'
          ? tool.parameters
          : section === 'output'
            ? tool.outputSchema
            : section === 'contract'
              ? tool.contract
              : typeof tool.guide === 'object'
                ? (actor.role ? tool.guide[actor.role] : undefined) || ''
                : tool.guide || '';
      const pointer = typeof args.pointer === 'string' ? args.pointer : '';
      if (pointer && !pointer.startsWith('/')) fail('pointer 必须是 JSON Pointer');
      for (const key of pointer
        ? pointer
            .slice(1)
            .split('/')
            .map((k: string) => k.replace(/~1/g, '/').replace(/~0/g, '~'))
        : []) {
        if (!value || typeof value !== 'object' || !Object.hasOwn(value, key))
          fail('契约路径不存在');
        value = (value as Record<string, unknown>)[key];
      }
      const result = { ...meta, tool: summary(tool), section, pointer, value };
      if (Buffer.byteLength(JSON.stringify(result)) <= DISCLOSURE_BYTES) return result;
      if (!value || typeof value !== 'object') fail('此契约字段超过返回上限，需包作者拆分说明');
      // 返回子路径而非截断 JSON，调用者可继续读取所需字段。
      return page(
        Object.keys(value).map((key) => ({
          key: brief(key),
          pointer: `${pointer}/${pointerKey(key)}`,
        })),
        { tool: tool.name, section, pointer, truncated: true, nextAction: 'describe' },
      );
    }
    if (action === 'open' && actor.mode !== 'workshop') {
      if (typeof args.pack === 'string' && args.pack) {
        const targetPack = catalog.packages.find((p) => p.name === args.pack);
        if (targetPack && !targetPack.enabled) return packDisabledPayload(targetPack);
      }
      if (typeof args.tool === 'string' && args.tool) {
        const ownerPack = catalog.packages.find((p) =>
          p.tools.some((t) => t.name === args.tool || t.contract.id === args.tool),
        );
        if (ownerPack && !ownerPack.enabled) return packDisabledPayload(ownerPack);
      }
    }
    const session = state(actor, catalog);
    if (!session) fail('打开和关闭工具需要绑定的会话身份');
    if (actor.mode !== 'creation') fail('做法库只能查阅契约，不能打开生产工具');
    if (!args.tool && !(args.pack && args.group) && !(action === 'close' && args.pack))
      fail('请指定单个 tool 或 pack + group');
    // close 可按包清掉已失效选择；open 不会打开整包所有契约。
    const selected = tools.filter((t) =>
      args.tool
        ? t.name === args.tool || t.contract.id === args.tool
        : t.pack === args.pack && (!args.group || (t.discoveryGroup || 'general') === args.group),
    );
    if (!selected.length) fail('没有匹配的可发现工具');
    const isExternalMcp = actor.kind === 'external-mcp';
    const openLimit = isExternalMcp ? EXTERNAL_MCP_OPEN_LIMIT : DISCLOSURE_LIMIT;
    const openBytes = isExternalMcp ? EXTERNAL_MCP_OPEN_BYTES : 64000;
    if (selected.length > openLimit) fail('该组工具超过单次上限，请逐个打开或关闭');
    if (action === 'open') {
      if (selected.some((t) => t.loading !== 'on-demand'))
        fail('该工具由已有专用入口管理，请按其说明打开');
      if (selected.some((t) => !t.eligible)) fail('当前身份或包状态不允许调用这些工具');
      const names = new Set([...session.opened.keys(), ...selected.map((t) => t.name)]);
      if (names.size > openLimit) fail('已打开工具达到会话上限，请先关闭不再需要的工具');
      const bytes = tools
        .filter((t) => names.has(t.name))
        .reduce((n, t) => n + Buffer.byteLength(JSON.stringify(t.parameters)), 0);
      if (bytes > openBytes) fail('已打开契约超过会话预算，请先关闭不再需要的工具');
      for (const tool of selected) session.opened.set(tool.name, tool.schemaHash);
    } else for (const tool of selected) session.opened.delete(tool.name);
    return {
      ...meta,
      action,
      tools: selected.map((t) => t.name),
      nextAction: action === 'open' ? '调用已打开的工具' : 'tools',
    };
  }
  return {
    resolve: resolved,
    query,
    clear() {
      states = new WeakMap();
    },
  };
}
