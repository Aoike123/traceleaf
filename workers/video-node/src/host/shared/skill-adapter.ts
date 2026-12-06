/** 规范化一个 adapter 声明（核心和节点包共用；不合法就抛错）。 */
export function normalizeAdapter(def: unknown, prefix = '') {
  if (!def || typeof def !== 'object') throw new TypeError('adapter 要是对象');
  const d = def as Record<string, unknown>;
  const id = `${prefix}${String(d.id || '').trim()}`;
  if (!/^[a-z0-9][a-z0-9:_-]*$/.test(id))
    throw new TypeError(`adapter id 只能是小写字母 / 数字 / : _ -：${id}`);
  const list = (v: unknown) =>
    Array.isArray(v) ? v.map((x) => String(x || '').trim()).filter(Boolean) : [];
  const replaces = String(d.replaces || '').trim();
  if (!replaces) throw new TypeError(`${id}：replaces 必填（替代的外部引擎，如 Remotion）`);
  const detectRaw =
    d.detect && typeof d.detect === 'object' ? (d.detect as Record<string, unknown>) : undefined;
  const detectDef = { keywords: list(detectRaw?.keywords), commands: list(detectRaw?.commands) };
  if (!detectDef.keywords.length && !detectDef.commands.length)
    throw new TypeError(`${id}：detect 至少要有一个 keywords 或 commands`);
  const map = (Array.isArray(d.map) ? d.map : [])
    .map((m: unknown) => {
      const item = m && typeof m === 'object' ? (m as Record<string, unknown>) : undefined;
      return { from: String(item?.from || '').trim(), to: String(item?.to || '').trim() };
    })
    .filter((m) => m.from && m.to);
  if (!map.length) throw new TypeError(`${id}：map 至少要有一条 { from, to }`);
  const tools = list(d.tools);
  if (!tools.length) throw new TypeError(`${id}：tools 至少写一个对应的工作台工具（改写稿要用到）`);
  return {
    id,
    replaces,
    detect: detectDef,
    map,
    tools,
    rules: list(d.rules),
    gaps: list(d.gaps),
    forbid: list(d.forbid),
  };
}
