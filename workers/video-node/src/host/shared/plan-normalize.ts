export const PLAN_STATUS = {
  pending: '待办',
  running: '进行中',
  done: '完成',
  failed: '失败',
  skipped: '跳过',
};
export const PLAN_STATUS_KEYS = Object.keys(PLAN_STATUS);
export const PLAN_SOURCE_KINDS = ['skill', 'user', 'agent', 'chat'];

const TITLE_MAX = 200;
const DETAIL_MAX = 2000;
const NOTE_MAX = 500;
const CHECKPOINT_MAX = 300;
const NAME_MAX = 160;
const ID_MAX = 48;
const TOP_MAX = 60;
const CHILD_MAX = 30;

const text = (v: unknown, max: number): string =>
  String(v ?? '')
    .replace(/\r\n/g, '\n')
    .trim()
    .slice(0, max);
const idOk = (v: unknown): boolean => /^[A-Za-z0-9_.-]{1,48}$/.test(String(v || ''));
const statusOf = (v: unknown): string =>
  typeof v === 'string' && Object.hasOwn(PLAN_STATUS, v) ? v : 'pending';
const roundOf = (v: unknown): number => Math.max(0, Math.floor(Number(v) || 0));
const CONFIRMS = new Set(['waiting', 'ok']);
const PLAN_CONFIRMS = new Set(['none', 'waiting', 'confirmed', 'rejected']);
const checkpointValue = (v: unknown) =>
  typeof v === 'boolean' ? (v ? '需要确认' : '') : text(v, CHECKPOINT_MAX);

export interface PlanSource {
  kind: string;
  name: string;
  path: string;
  note: string;
}

export interface PlanStep {
  id: string;
  title: string;
  status: string;
  children: PlanStep[];
  phaseId?: string;
  detourId?: string;
  detail?: string;
  note?: string;
  node?: string;
  group?: string;
  checkpoint?: string;
  checkpointStale?: boolean;
  confirm?: 'waiting' | 'ok';
  round?: number;
  source?: string;
  originSkill?: string;
  evolved?: boolean;
  capabilityId?: string;
}

export interface Plan {
  createdAt?: number;
  updatedAt?: number;
  phaseId?: string;
  title: string;
  source: PlanSource;
  steps: PlanStep[];
  confirm?: 'none' | 'waiting' | 'confirmed' | 'rejected';
  note?: string;
}

function sourceOf(raw: unknown): PlanSource {
  if (typeof raw === 'string')
    return { kind: 'skill', name: text(raw, NAME_MAX), path: '', note: '' };
  const src = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  const kind =
    typeof src.kind === 'string' && PLAN_SOURCE_KINDS.includes(src.kind) ? src.kind : 'agent';
  return {
    kind,
    name: text(src.name, NAME_MAX),
    path: text(src.path, 500),
    note: text(src.note, NOTE_MAX),
  };
}

function nextId(used: Set<string>, prefix: string) {
  const re = new RegExp(`^${prefix.replace(/\./g, '\\.')}(\\d+)$`);
  let max = 0;
  for (const id of used) {
    const m = re.exec(id);
    if (m) max = Math.max(max, Number(m[1]));
  }
  let n = max + 1;
  while (used.has(`${prefix}${n}`)) n += 1;
  return `${prefix}${n}`;
}

/** 一个步骤：标题必填；子步骤只允许一层（大步骤 + 小步骤）。 */
function stepOf(raw: unknown, fallbackId: string, used: Set<string>, depth = 0): PlanStep | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Record<string, unknown>;
  const title = text(r.title, TITLE_MAX);
  if (!title) return null;
  let id = typeof r.id === 'string' && idOk(r.id) && !used.has(r.id) ? String(r.id) : fallbackId;
  if (!id || used.has(id)) id = nextId(used, depth ? `${fallbackId.split('.')[0]}.` : 's');
  used.add(id);
  const out: PlanStep = {
    id,
    title,
    status: statusOf(r.status),
    children: [],
  };
  const detail = text(r.detail, DETAIL_MAX);
  const note = text(r.note, NOTE_MAX);
  const node = text(r.node, ID_MAX);
  const group = text(r.group, ID_MAX);
  const phaseId = text(r.phaseId, ID_MAX);
  const detourId = text(r.detourId, ID_MAX);
  const checkpoint = checkpointValue(r.checkpoint);
  const source = text(r.source, 64);
  const originSkill = text(r.originSkill, NAME_MAX);
  const capabilityId = text(r.capabilityId, 80);
  if (phaseId) out.phaseId = phaseId;
  if (detourId) out.detourId = detourId;
  if (detail) out.detail = detail;
  if (note) out.note = note;
  if (node) out.node = node;
  if (group) out.group = group;
  if (checkpoint) out.checkpoint = checkpoint;
  if (r.checkpointStale === true && checkpoint) out.checkpointStale = true;
  if (typeof r.confirm === 'string' && CONFIRMS.has(r.confirm))
    out.confirm = r.confirm === 'waiting' ? 'waiting' : 'ok';
  if (roundOf(r.round)) out.round = roundOf(r.round);
  if (source) out.source = source;
  if (originSkill) out.originSkill = originSkill;
  if (r.evolved === true) out.evolved = true;
  if (capabilityId) out.capabilityId = capabilityId;
  if (depth < 1 && Array.isArray(r.children)) {
    out.children = r.children
      .slice(0, CHILD_MAX)
      .map((c, i) => stepOf(c, `${id}.${i + 1}`, used, depth + 1))
      .filter((c): c is PlanStep => Boolean(c));
  }
  return out;
}

/** 把磁盘上的 / 工具传入的计划收拾成稳定形状。未知状态退回 pending，重复 id 重新编号。 */
export function normalizePlan(raw: unknown, { now = 0 }: { now?: number } = {}): Plan {
  const p = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  const used = new Set<string>();
  const steps = (Array.isArray(p.steps) ? p.steps : [])
    .slice(0, TOP_MAX)
    .map((s, i) => stepOf(s, `s${i + 1}`, used))
    .filter((s): s is PlanStep => Boolean(s));
  const createdAt = Number(p.createdAt) > 0 ? Number(p.createdAt) : now || 0;
  const updatedAt = Number(p.updatedAt) > 0 ? Number(p.updatedAt) : createdAt;
  const phaseId = text(p.phaseId, ID_MAX);
  const confirm =
    typeof p.confirm === 'string' && PLAN_CONFIRMS.has(p.confirm)
      ? (p.confirm as Plan['confirm'])
      : undefined;
  const note = text(p.note, NOTE_MAX);
  return {
    ...(createdAt ? { createdAt } : {}),
    ...(updatedAt ? { updatedAt } : {}),
    ...(phaseId ? { phaseId } : {}),
    title: text(p.title, TITLE_MAX),
    source: sourceOf(p.source),
    steps,
    ...(confirm ? { confirm } : {}),
    ...(note ? { note } : {}),
  };
}

/** 大步骤 + 小步骤摊平（面板统计、按 id 找步骤都用它）。 */
export function flattenSteps(
  steps: PlanStep[] | null | undefined,
  out: PlanStep[] = [],
): PlanStep[] {
  for (const s of Array.isArray(steps) ? steps : []) {
    out.push(s);
    flattenSteps(s.children, out);
  }
  return out;
}
