import { createCapabilityResolver } from './capabilities.ts';
import type {
  CapabilityActor,
  CapabilityCatalogPack,
  CapabilityPacksPort,
  ResolvedPackTool,
} from './capabilities.ts';
import {
  createToolDisclosure,
  capabilityParameters,
  CAPABILITY_DESCRIPTION,
} from './tool-disclosure.ts';
import { buildGuide, buildSubGuide } from '../shared/guide.ts';
import { guideFor } from '../shared/tool-guide.ts';
import { errorMessage } from '../adapter/errors.ts';

interface ToolPreviewStage {
  id: string;
  title: string;
  call: { name: string; arguments: Record<string, unknown> } | null;
  response: unknown;
  schemas: Array<{ name: string; description: string; parameters: Record<string, unknown> }>;
  prompt: string;
  rules: { contract: ResolvedPackTool['contract']; guide: string; disclosureGroup: string } | null;
}

/** 每次使用独立内存身份和虚拟包选择，复用真实披露引擎；绝不进入真实会话或执行业务工具。 */
export function previewToolDisclosure(pack: CapabilityCatalogPack, args: Record<string, string>) {
  const role = args.role || 'main';
  if (!['main', 'sub'].includes(role)) throw new Error('预览角色无效');
  const opening = args.opening || 'tool',
    section = args.section || 'parameters';
  if (
    !['tool', 'group'].includes(opening) ||
    !['parameters', 'output', 'guide', 'contract'].includes(section)
  )
    throw new Error('预览调用选项无效');
  const packTools = pack.tools || [];
  if (args.tool && !packTools.some((t) => t.name === args.tool)) throw new Error('工具不属于此包');
  const catalog = () => [pack];
  const packs: CapabilityPacksPort = {
    state: () => ({
      value: { revision: 0, projectId: 'preview', packages: [{ name: pack.name, apiVersion: 1 }] },
      readOnly: false,
    }),
  };
  const disclosure = createToolDisclosure({
    resolve: createCapabilityResolver({ catalog, packs }),
  });
  const actor: CapabilityActor = { dir: '@preview', mode: 'creation', role, scope: {} };
  const entry = {
    name: 'vw_capabilities',
    description: CAPABILITY_DESCRIPTION,
    parameters: {
      type: 'object',
      properties: capabilityParameters,
      required: [],
      additionalProperties: false,
    },
  };
  const available = disclosure
    .resolve(actor.dir || '', actor)
    .packages[0].tools.filter((t) => t.discoverable && t.loading === 'on-demand');
  const tool = args.tool ? available.find((t) => t.name === args.tool) : available[0];
  const schema = (t: ResolvedPackTool) => ({
    name: t.name,
    description: t.description || '',
    parameters: t.parameters,
  });
  const stages: ToolPreviewStage[] = [];
  const capture = (id: string, title: string, call?: Record<string, unknown>) => {
    let response: unknown;
    try {
      response = call ? disclosure.query(actor, call) : null;
    } catch (e: unknown) {
      response = { error: errorMessage(e) };
    }
    const state = disclosure.resolve(actor.dir || '', actor),
      current = state.packages[0];
    const visible = current.tools.filter((t) => t.loading === 'on-demand' && t.callable);
    const promptTools = visible;
    // 与正式 guideTextFor 一样按 callable 过滤；仅拼本包，明确不冒充完整会话提示词。
    const prompt =
      role === 'sub'
        ? buildSubGuide({ tools: promptTools })
        : buildGuide({
            catalog:
              current.health === 'ready'
                ? [{ ...current, error: current.error ?? undefined, tools: promptTools }]
                : [],
            tools: promptTools,
          });
    stages.push({
      id,
      title:
        response && typeof response === 'object' && 'error' in response
          ? `${title} · 调用失败`
          : title,
      call: call ? { name: entry.name, arguments: call } : null,
      response,
      schemas: [entry, ...visible.map(schema)],
      prompt,
      rules: tool
        ? {
            contract: tool.contract,
            guide: guideFor(tool, role) || '未声明单项指引',
            disclosureGroup: tool.discoveryGroup,
          }
        : null,
    });
  };
  capture('initial', '初始可见');
  capture('catalog', '发现能力包', { action: 'catalog', pack: pack.name });
  capture('tools', '查看工具摘要', { action: 'tools', pack: pack.name });
  if (tool) {
    const target =
      opening === 'group' ? { pack: pack.name, group: tool.discoveryGroup } : { tool: tool.name };
    capture('describe', '按需读契约', { action: 'describe', tool: tool.name, section });
    capture('open', '打开后下一步可见', { action: 'open', ...target });
    capture('close', '关闭后撤回', { action: 'close', ...target });
  }
  return {
    preview: true,
    role,
    selected: tool?.name || '',
    scope:
      '假设该包已在创作项目启用；使用本次独立预览身份。仅展示此包与能力入口，不包含其它核心工具、宿主 persona、Skill 或运行时上下文，也不是实际模型请求抓包。',
    tools: available.map((t) => ({
      name: t.name,
      group: t.discoveryGroup,
      description: t.description,
    })),
    omitted: packTools
      .filter((t) => t.loading !== 'on-demand')
      .map((t) => ({ name: t.name, loading: t.loading || 'unknown', disclosure: t.disclosure })),
    stages,
    edges: [
      { from: 'initial', to: 'catalog', label: 'catalog：只返回摘要' },
      { from: 'catalog', to: 'tools', label: 'tools：发现候选' },
      ...(tool
        ? [
            { from: 'tools', to: 'describe', label: 'describe：不增加可调用工具' },
            { from: 'tools', to: 'open', label: 'open：无需先 describe' },
            { from: 'open', to: 'close', label: 'close：撤回 schema' },
          ]
        : []),
    ],
  };
}
