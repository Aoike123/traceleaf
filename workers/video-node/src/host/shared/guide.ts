import { hasWorkspace } from '../project/storage/workspace-storage.ts';
// 工作台指引（M9.1）：核心只放通用规则；每个工具怎么用由工具的 guide 汇总（tool-guide.ts，按主 / 子 agent 分开）；
// 节点包的能力由 packhost.catalog() 汇总。子 agent 只拿固定规则 + 它能用的工具用法，不带画布内容。
//
// 送达方式（2026-11-08）：
// - 两个预设（creation / vw-subagent）都是 complete:true——系统提示词只有 persona，不混进 dsh 的全局段
//   （MCP 资源说明、DSH 源码 / GUI 说明、文件卡片规则等，对工作台都是噪音，有的还和 vw_* 冲突）。
// - 指引经提示词变量 {{vw_guide}} 进 persona（plugin.ts 注册，按 agent 渲染）。它只随工具 / 节点包变，
//   系统提示词前缀稳定、可缓存；变了宿主会替换系统提示词，不会越积越多。
// - 会变的东西（计划摘要、未解决批注）注册成 required 运行时上下文 video-workbench:state：
//   durable user-role 快照，文本不变时不新增消息，变一次只 append 一条。里面不能放时间 / 计数 / mtime。
import type { HostAgent } from '../adapter/types.ts';
import { renderToolGuide } from './tool-guide.ts';

/** persona 里引用的提示词变量名：{{vw_guide}}。 */
export const GUIDE_VARIABLE = 'vw_guide';
export const GUIDE_MAX = 6000;
/** 运行时上下文：计划摘要 + 未解决批注。 */
export const STATE_CONTEXT = 'video-workbench:state';
export const STATE_ORDER = 300;

export interface GuidePackType {
  id?: string;
  label?: string;
  match?: string | string[];
  [key: string]: unknown;
}

export interface GuidePackSummary {
  name: string;
  label?: string;
  description?: string;
  types?: GuidePackType[];
  tools?: Array<{ name?: string; [key: string]: unknown }>;
  agentLines?: string[];
  error?: string | null;
  [key: string]: unknown;
}

export interface GuideToolDef {
  name: string;
  role?: string;
  group?: string;
  guideName?: string;
  guide?: string | { main?: string; sub?: string; [key: string]: string | undefined };
  [key: string]: unknown;
}

// 两个工作台预设：创作模式只生产，整理做法模式只做 skill。
export const PRESET_CREATION = 'creation';
export const PRESET_SKILL = 'skill';
export const PRESET_SUBAGENT = 'vw-subagent';

/** 会话跑在哪个预设上（宿主写在会话头；没有就空串）。 */
export function presetOf(agent: HostAgent | null | undefined): string {
  try {
    return String(agent?.session?.header?.agentPreset || '');
  } catch {
    return '';
  }
}

/** 整理做法模式（只做 skill 转换 / 新建）。 */
export const isSkillMode = (agent: HostAgent | null | undefined): boolean =>
  presetOf(agent) === PRESET_SKILL;

const oneLine = (v: unknown, max = 120): string => {
  const t = String(v ?? '')
    .replace(/\s+/g, ' ')
    .trim();
  return t.length > max ? `${t.slice(0, max - 1)}…` : t;
};
const byName = (a: { name?: string }, b: { name?: string }): number =>
  String(a?.name || '') < String(b?.name || '')
    ? -1
    : String(a?.name || '') > String(b?.name || '')
      ? 1
      : 0;
const byId = (a: { id?: string }, b: { id?: string }): number =>
  String(a?.id || '') < String(b?.id || '')
    ? -1
    : String(a?.id || '') > String(b?.id || '')
      ? 1
      : 0;

/** 工作台项目 = 已登记在机器级索引中。 */
export function isWorkbenchDir(dir: unknown, dataDir?: string): boolean {
  if (!dir) return false;
  try {
    return hasWorkspace(String(dir), dataDir);
  } catch {
    return false;
  }
}

/** 子 agent 不注入工作台指引；既认派活记录，也认宿主自己写在会话头上的分类字段。 */
export function isSubagentAgent(agent: HostAgent | null | undefined): boolean {
  try {
    const h = agent?.session?.header || {};
    return (
      h.origin === 'subagent' || Number(h.delegationDepth) > 0 || h.agentPreset === 'vw-subagent'
    );
  } catch {
    return false;
  }
}

/** 工作台的几个概念：合成载体、参考着做、只在导出时渲染、编辑器预览。 */
const CONCEPT_GUIDE = [
  '工作台的几个概念：',
  '- 运行优先级：当前计划（vw_plan）> 已转换做法 > 原版摘要；未转换旧做法、预置模板或空白请求均可在创作模式直接用 vw_plan 拆解并映射能力（originSkill / capabilityId）推进，执行中调整做法标 evolved；禁止读取原版 SKILL.md 或在创作会话直接改写 Skill 文件。',
  '- 成品编排载体是合成（*.composition.json）与视频/音频/画面素材节点。主合成统一组织图层、组与子合成，把最终产出的合成设为成品（role=product）。',
  '- 合成编排先 vw_composition_read 取 document_hash 与 observation_id（新建根合成用 vw_composition_patch 传 ensure_root: true）；改编排或图层参数值用 vw_composition_patch（update patch.props），写 TSX/GLSL 用 vw_composition_source（TSX 运行于无网络沙盒，仅支持 react、remotion、@remotion/motion-blur（CameraMotionBlur）及相对导入，禁止 staticFile/fetch；写前先 vw_composition_read view="runtime" 取契约模板，单文件建议 <= 3KB 拆小模块，改既有文件用 edits；公开参数导出 export const exposedParams 或 // @vw-param）。',
  '- 参考 → 成品是「参考着做」：按用户意图借鉴构图、节奏或局部做法，可融合多个参考、重新创作不同结构；直接复制和换参只是可选捷径，不是必经步骤。确实采用的参考从参考往成品连「引用」（reference）；合成正式导出成片由系统自动登记成品并建立「派生」（derive）与「替代」（supersede）血缘。',
  '- 渲染只在导出时发生：主合成或指定合成用 vw_export 导出成片。检查构图、文字排版、遮挡或动画时序时，优先用 vw_composition_preview 看单帧或 2–6 帧预览，禁止用 vw_export + ffmpeg 抽帧看效果。编辑器实时预览直接渲染合成文档本身，不额外产出成品节点。',
  '- 编辑器里可直接查看和编辑主合成及子合成图层；改合成或素材文件，画面跟着变。',
].join('\n');

/** 固定规则：只写工作方式，不出现任何具体包名；每个工具怎么用由工具自己的 guide 汇总（tool-guide.ts）。 */
const CORE_GUIDE = [
  '视频工作台 · 主 agent 指引',
  '',
  '这个工作目录是工作台项目。和工作台有关的事优先用 vw_* 与节点包工具；不要用 shell / 文件工具手改工作台状态或节点包接管的文件。工具确实做不到时，在回复里说明原因。',
  '先看再动：未解决的批注是用户的要求，先处理。结果要放回画布并让用户看到，不要只在回复里描述。',
  '状态：运行时上下文 video-workbench:state 带当前计划和未解决的批注树（组 → 组批注 / 节点批注 / 节点内批注），每次变化都会更新。组分支就是一个工作包，优先按组派子 agent，别一条批注派一个；同一条批注跨几处时只算一件事（后几处写「同上」）。',
  '计划与飞轮：多步任务先用 vw_plan 立步并标出 checkpoint（可填 source / originSkill / capabilityId / evolved），推进时更新状态；改待办步骤立即生效并覆盖旧做法。到达检查点简短总结停下确认，避免连续 20+ 步无汇报空跑。',
  '接续说明：若 vw_plan 提供接续说明，首次调用 vw_plan 制定或读取计划时先核对其中已发现产物、进度与能力边界，保留已有作品与中间工程现状，只推进剩余目标。',
  '节点包：每种文件由认领它的节点包维护；包提供了工具就用包工具读写，不要手写等价文件。已绑定合成的源码修改必须用 vw_composition_source；仅对尚未被任何合成引用的全新独立源码/数据文件，主 agent 可按需用 vw_files 分段创建后再通过 vw_composition_source 导入挂接并完成编译校验。',
  '节点工具按需加载：vw_capabilities catalog 查包摘要，tools 指定 pack 查工具，describe 读所选契约，open 指定 tool 或 pack+group 后调用；不再需要时 close。恢复会话或目录变化后重新打开。',
  'Skill：只在当前任务明确匹配时用 vw_skill 的 catalog 查看简短目录，再按精确名称 load 当前选中的可调用正文；catalog 不含正文，不能据此补写流程。同名时以本地已确认来源优先，目录会列出来源边界和遮蔽项；来源未确认、禁止模型调用或已变化时不要绕过加载。工作区指令由宿主的 agent-instructions 入口加载，静态文件清单不等于已经进入当前请求。',
  '给人看的文字（回复、计划步骤、批注回复、汇报）用人话描述要做的事，不写工具名、参数名和 id，例如写「把这张图设成成品」而不是「vw_canvas update role=product」。',
].join('\n');

/** 整理做法模式的固定规则：只做环境与 skill，不碰生产。 */
const SKILL_GUIDE = [
  '视频工作台 · 整理做法模式',
  '',
  '你在全局独立做法会话中与用户共同设计或清洗「环境做法」（名称、用途、能力包范围与 Skill 正文）。不做视频，不碰创作画布、合成、生成或导出。',
  '1. 计划与检查点优先：接到多步做法设计、Skill 编写或来源清洗任务时，先调用 vw_plan（action: "set"）列出清晰步骤，并把「方案对齐」「草案审阅」「静态检查确认」等需要人拍板的节点标成 checkpoint；推进时随时更新步骤状态（running / done），到达检查点或缺少关键取舍时总结 2–3 句并停下等待用户确认，不要连续无汇报空跑。只有单句问答或单字段小改时才省略计划。',
  '2. 能力边界先查再写：用 vw_capabilities（catalog / tools / describe）核对当前已安装能力包及真实 vw_* 工具名与契约；绝不编造不存在的工具名，工作台确实做不到的写进 Skill 正文的「## 工作台做不到的」。',
  '3. 环境草稿持久化：用 vw_environment（read / update / undo / validate / source）维护本会话环境草稿（name、purpose、packages、skills 含 id / title / description / text 与可选 files）；每次改完提交前调用 validate 做静态检查，发现问题如实修正并重试；undo 可撤销最近一次草稿修改。',
  '4. 来源清洗规范：读取导入副本 sources/<name>/<hash>/SKILL.md 与 attachments.json 时只读原文，保留原做法的目标、风格与人工检查点，把外部工具改写为工作台真实包工具，并用 vw_environment source 标记 cleaned（填 skillId）或 skipped，缺口记入 gaps。',
  '5. 做法库目录与可写权限：工作目录根（.）及 inputs/、sources/ 为只读；用 vw_files 写临时文件/草稿时必须放在 scratch/、drafts/、resource-drafts/、home/ 或 tasks/ 子目录（临时文件优先放 scratch/）。私有目录文件不会自动进入环境，只有通过 vw_environment 保存的内容才进入草稿，由用户在界面确认后套用到项目。',
  '6. 给人看的文字（回复、计划步骤、摘要）说人话，不泄露内部工具名、参数名或内部 id。',
].join('\n');

/** 整理做法模式里写 skill 时要对得上的工作台概念（比生产指引短）。 */
const SKILL_CONCEPT = [
  '写 skill 时要对得上的工作台概念：',
  '- 创作模式的核心编排载体是合成（*.composition.json，配合 vw_composition_* 工具）与媒体/声音/生成等能力包，不要引用已废弃的时间线或旧镜头命令。',
  '- 多步任务先立 vw_plan 计划；需要人拍板的环节（方案定稿、样片确认、缺素材先问、导出前确认）明确写成检查点，不要替用户擅自决定。',
  '- 能力包列表与工具契约以 vw_capabilities 实际查询结果为准，不凭印象编写工具名。',
].join('\n');

/** 子 agent 的固定规则：只讲它这一份活怎么做；不带画布内容（范围外的标题会漏）。 */
const SUB_GUIDE = [
  '视频工作台 · 子 agent 指引',
  '',
  '你是视频工作台的子 agent（主 agent 派发的任务或批注直连讨论）：先看可读范围和指向它的批注（运行时上下文里有范围内未解决的批注与租约提示），只改可写节点（组成员 / 任务节点 / 批注目标，你新建的节点自动算进来）。',
  '没有宿主文件工具和 shell：读文件用 vw_read（返回 sha1 hash 和 mtime，范围外会被拒）；改可编辑文本节点（md / subtitle / text / html / csv）用 vw_node_write（必须带 vw_read 给的 expected_hash 校验，受节点写租约保护）；改画布 / 合成 / 节点包文件用对应的 vw_* 工具（合成先 read 取 hash/observation_id 再 patch 或 source；源码参数须导出 export const exposedParams）。不派活、不建组、不改计划。',
  '节点写租约（NodeLease）：只读查询与纯批注讨论不占锁；执行写操作时自动为目标节点申请写租约，若节点已被其他任务锁定会返回冲突（LEASE_CONFLICT）。',
  '当任务需要修改范围外文件、跨节点全局协调或超出当前权限时，立即调用 vw_escalate 升级交给主助手处理并停下等待协调。',
  '节点包工具先用 vw_capabilities 查询并 open；这里只能打开本身份允许的工具，节点读写仍受范围约束。',
  '全程使用简体中文回复、思考摘要与工具调用前的过渡说明，禁止输出英文占位句；做完用 1–3 句简洁总结结果与改动，不要输出推理过程或工具日志。',
].join('\n');

/** 包目录 → 简报里的几行。catalog 的形状见 packhost.catalog()。withTools=false 只列类型（整理做法模式用）。 */
export function packCatalogText(
  catalog: GuidePackSummary[],
  {
    maxPacks = 8,
    maxTypes = 6,
    maxLine = 600,
    withTools = true,
  }: { maxPacks?: number; maxTypes?: number; maxLine?: number; withTools?: boolean } = {},
) {
  const packs = (Array.isArray(catalog) ? catalog : [])
    .filter((p) => p && p.name)
    .slice()
    .sort(byName);
  const lines = ['可用节点包：'];
  if (!packs.length) {
    lines.push('- 无（只有核心的画布 / 计划）');
    return lines.join('\n');
  }
  for (const p of packs.slice(0, maxPacks)) {
    const label = oneLine(p.label || p.name, 40);
    const desc = oneLine(p.description || '', 120);
    lines.push(`- ${label}（${p.name}）${desc ? `：${desc}` : ''}`);
    const types = (Array.isArray(p.types) ? p.types : []).slice().sort(byId);
    const typeText = types.length
      ? `${types
          .slice(0, maxTypes)
          .map((t) => {
            const match = Array.isArray(t.match) ? t.match[0] : t.match;
            const what = oneLine(t.label || t.id, 30);
            return match ? `${what}（${oneLine(match, 40)}）` : what;
          })
          .join('、')}${types.length > maxTypes ? ` 等 ${types.length} 类` : ''}`
      : '';
    const tools = (Array.isArray(p.tools) ? p.tools : [])
      .map((t) => String(t?.name || ''))
      .filter(Boolean)
      .sort();
    const meta = [
      typeText ? `类型：${typeText}` : '',
      withTools && tools.length ? `工具：${tools.join('、')}` : '',
    ]
      .filter(Boolean)
      .join('；');
    if (meta) lines.push(`  ${meta}`);
    const prompts = (Array.isArray(p.agentLines) ? p.agentLines : []).filter(Boolean);
    for (const text of prompts.slice(0, 3)) lines.push(`  提示：${oneLine(text, maxLine)}`);
  }
  if (packs.length > maxPacks)
    lines.push(`……还有 ${packs.length - maxPacks} 个节点包，用 vw_status 看完整能力。`);
  const failed = packs.filter((p) => p.error);
  for (const p of failed.slice(0, 3))
    lines.push(`⚠ 节点包「${p.name}」没启动：${oneLine(p.error, 160)}`);
  return lines.join('\n');
}

const clip = (text: string): string => {
  if (text.length <= GUIDE_MAX) return text;
  const cut = text.slice(0, GUIDE_MAX - 26);
  const at = cut.lastIndexOf('\n');
  return `${(at > 0 ? cut.slice(0, at) : cut).trimEnd()}\n……指引已截断，用 vw_status 看完整能力。`;
};

/** 主 agent：固定规则 + 概念 + 工具用法 + 当前包目录；总长有上限，超了在最后一个换行处截断。 */
export function buildGuide({
  catalog = [],
  tools = [],
}: {
  catalog?: GuidePackSummary[];
  tools?: GuideToolDef[];
} = {}) {
  const toolText = renderToolGuide(tools, 'main');
  return clip(
    [CORE_GUIDE, CONCEPT_GUIDE, toolText, packCatalogText(catalog)].filter(Boolean).join('\n\n'),
  );
}

/** 整理做法模式：只做环境与 skill；包目录只列类型，不列工具（那些是创作模式用的）。 */
export function buildSkillGuide({
  catalog = [],
  tools = [],
}: {
  catalog?: GuidePackSummary[];
  tools?: GuideToolDef[];
} = {}) {
  const toolText = renderToolGuide(tools, 'main');
  return clip(
    [
      SKILL_GUIDE,
      SKILL_CONCEPT,
      toolText,
      packCatalogText(catalog, { maxLine: 180, withTools: false }),
    ]
      .filter(Boolean)
      .join('\n\n'),
  );
}

/** 子 agent：固定规则 + 概念 + 子 agent 能用的工具用法。 */
export function buildSubGuide({ tools = [] }: { tools?: GuideToolDef[] } = {}) {
  const toolText = renderToolGuide(tools, 'sub');
  return clip([SUB_GUIDE, CONCEPT_GUIDE, toolText].filter(Boolean).join('\n\n'));
}
