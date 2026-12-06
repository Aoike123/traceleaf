// 工具指引：每个工具除了 description（做什么、参数），还可以带一行 guide（跨调用的用法：先后顺序、前置条件、禁忌）。
//
// - description 随 schema 每步发给模型，只写 1–2 句；用法放 guide。
// - guide 不进模型 schema（dsh 的 schemas() 只白名单 name / description / parameters），
//   由工作台按角色汇总成一段「工具怎么用」，放进指引上下文。
// - role：main = 只给主 agent，sub = 只给派出去的子 agent，缺省 = 两边都有（同时决定工具的 when 门控）。
// - guide 可以是字符串，或 { main, sub } 按角色给不同说法。
// - group：在指引里归哪一类（看 / 改 / 协调 / 读 / 生成）；缺省按「改」。guideName：指引里显示的名字（几件套共用一行时用）。
//
// 指引只按角色过滤，不按「这一步可见的工具」过滤：生成工具是懒加载的，跟着可见性变会让快照反复追加。

export const TOOL_ROLES = ['main', 'sub'];
export const GUIDE_GROUPS = [
  { id: 'look', label: '看' },
  { id: 'edit', label: '改' },
  { id: 'coord', label: '协调' },
  { id: 'read', label: '读' },
  { id: 'gen', label: '生成' },
];

/** 工具定义里给宿主用、不该原样交给 dsh 的字段。 */
export const GUIDE_FIELDS = [
  'guide',
  'guideName',
  'role',
  'group',
  'mode',
  'contract',
  'legacy',
  'capabilityOwner',
  'schemaHash',
  'outputSchema',
  'discoveryGroup',
  'loading',
];

export type ToolRole = 'main' | 'sub';

export interface ToolGuideDefinition {
  name: string;
  role?: ToolRole | string;
  group?: string;
  guideName?: string;
  guide?: string | { main?: string; sub?: string; [key: string]: string | undefined };
  [key: string]: unknown;
}

const oneLine = (v: unknown): string =>
  String(v ?? '')
    .replace(/\s+/g, ' ')
    .trim();

/** 工具的 guide 在某个角色下的文字；没有就是空串。 */
export function guideFor(
  def: Partial<ToolGuideDefinition> | null | undefined,
  role: ToolRole | string,
): string {
  const g = def?.guide;
  if (!g) return '';
  if (typeof g === 'string') return oneLine(g);
  return oneLine(g[role] || '');
}

/** 这个工具在这个角色下是否可见。 */
export const visibleTo = (
  def: Partial<ToolGuideDefinition> | null | undefined,
  role: ToolRole | string,
): boolean => !def?.role || def.role === role;

export interface ToolGuideEntry {
  name: string;
  group: string;
  text: string;
}

/** 把工具定义整理成指引条目（去重、按角色过滤、只留有 guide 的）。 */
export function guideEntries(
  defs: readonly ToolGuideDefinition[] | null | undefined,
  role: ToolRole | string,
): ToolGuideEntry[] {
  const seen = new Set<string>();
  const out: ToolGuideEntry[] = [];
  for (const d of Array.isArray(defs) ? defs : []) {
    if (!d?.name || seen.has(d.name) || !visibleTo(d, role)) continue;
    seen.add(d.name);
    const text = guideFor(d, role);
    if (text) out.push({ name: d.guideName || d.name, group: d.group || 'edit', text });
  }
  return out;
}

/** 渲染「工具怎么用」：按类分段，每个工具一行。 */
export function renderToolGuide(
  defs: readonly ToolGuideDefinition[] | null | undefined,
  role: ToolRole | string,
): string {
  const entries = guideEntries(defs, role);
  if (!entries.length) return '';
  const lines = ['工具怎么用：'];
  for (const g of GUIDE_GROUPS) {
    const mine = entries.filter((e) => e.group === g.id);
    if (!mine.length) continue;
    lines.push(`【${g.label}】`);
    for (const e of mine) lines.push(`- ${e.name}：${e.text}`);
  }
  const rest = entries.filter((e) => !GUIDE_GROUPS.some((g) => g.id === e.group));
  for (const e of rest) lines.push(`- ${e.name}：${e.text}`);
  return lines.join('\n');
}

/** 交给 ctx.tools.register 的定义：去掉宿主字段。 */
export function stripGuideFields<T extends Record<string, unknown>>(def: T): T {
  const out: Record<string, unknown> = { ...def };
  for (const k of GUIDE_FIELDS) delete out[k];
  return out as T;
}
