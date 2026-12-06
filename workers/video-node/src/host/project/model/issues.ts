import { readBody } from '../../adapter/http-body.ts';
// 失败面板（M8）：把散在各处的失败汇成一张单子，给画布检查器的「问题」一节用。
// 只读汇总，不新增落盘：失败本身仍记在各自的地方（派活 / 导出在宿主内存，节点包经 vw.issues 自报，生成在 gen.json，
// 断链看画布与磁盘，计划在 plan.json，节点包错误在加载结果里）。人点「忽略」只把 id 记进
// settings.json 的 dismissedIssues（最多 200 条），失败源头不动。
//
//   GET  /vw-api/issues?dir            → { issues: [...], dismissed }
//   POST /vw-api/issues?dir            { op: 'dismiss', ids: [...] } | { op: 'restore' }
//
// issue = { id, kind, title, reason, at, node?, group? }
//   kind：dispatch / generation / export / broken / pack / plan，以及节点包自己报的（kind = 包名）
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { flattenSteps } from '../../shared/plan-normalize.ts';
import { errorMessage, errorStatus } from '../../adapter/errors.ts';
import type { HostHttpRequest, HostHttpResponse } from '../../adapter/types.ts';
import type { ProjectStore } from '../storage/store.ts';
import type { GenerationJobRecord, PlanStep, ProjectPlan } from '../storage/types.ts';

const flatSteps = flattenSteps as (steps: PlanStep[] | undefined, out?: PlanStep[]) => PlanStep[];

const MAX_DISMISSED = 200;
const MAX_REASON = 300;
const MAX_ISSUES = 60;

interface ProjectIssue {
  id: string;
  kind: string;
  title: string;
  reason: string;
  at: number;
  node?: string;
  group?: string;
  [key: string]: unknown;
}

interface PackIssue {
  name: string;
  label?: string;
  errors?: string[];
}

interface IssuesCorePort {
  spaceOf(dirArg?: unknown): { dir: string; store: ProjectStore };
}

interface IssuesDispatcherPort {
  list(dir: string): Array<{
    id: string;
    status?: string;
    label?: string;
    node?: string;
    group?: string;
    error?: unknown;
    doneAt?: number;
    at: number;
  }>;
}

const line = (s: unknown) => {
  const lines = String(s || '')
    .replace(/\r\n/g, '\n')
    .split('\n')
    .map((x) => x.trim())
    .filter((x) => x && !/^at\s+/.test(x) && !/^诊断[:：]/.test(x));
  const first = lines[0] || '';
  const cleaned = first
    .replace(/^(?:\s*(?:[A-Za-z]*Error|错误)\s*[:：]\s*)+/i, '')
    .replace(/\s*[：:]\s*[^\s：:]*\.[jt]sx?#[A-Za-z_$][\w$]*/gi, '')
    .replace(/[^\s：:]*\.[jt]sx?#[A-Za-z_$][\w$]*/gi, '')
    .trim();
  return cleaned.length > MAX_REASON ? `${cleaned.slice(0, MAX_REASON - 1)}…` : cleaned;
};
const short = (s: unknown) =>
  crypto.createHash('sha1').update(String(s)).digest('hex').slice(0, 10);
const base = (p: unknown) =>
  String(p || '')
    .split('/')
    .pop();

export function createIssues({
  core,
  dispatcher = null,
  typesOf = null,
  extra = (_dir: string): ProjectIssue[] => [],
}: {
  core: IssuesCorePort;
  dispatcher?: IssuesDispatcherPort | null;
  typesOf?: (() => { packs?: PackIssue[] }) | null;
  extra?: (dir: string) => ProjectIssue[];
}) {
  function collect(dirArg: unknown) {
    const space = core.spaceOf(dirArg);
    const dir = space.dir;
    const out: ProjectIssue[] = [];
    const canvas = space.store.read('canvas').data;
    const nodeIds = new Set((canvas.nodes || []).map((n) => n.id));
    const nodeOf = (id: unknown) =>
      typeof id === 'string' && id && nodeIds.has(id) ? id : undefined;

    // 派活：失败（含工具面不合格被中止、锁超时）
    for (const d of dispatcher?.list(dir) || []) {
      if (d.status !== 'failed') continue;
      out.push({
        id: `dispatch:${d.id}`,
        kind: 'dispatch',
        title: `派活失败：${d.label || d.node || d.group}`,
        reason: line(d.error),
        at: d.doneAt || d.at,
        node: nodeOf(d.node),
        group: d.group || undefined,
      });
    }

    // 生成：gen.json 里状态是 failed 的任务
    let gen: { jobs: GenerationJobRecord[] } = { jobs: [] };
    try {
      gen = space.store.read('gen').data;
    } catch {
      /* 没有 gen.json */
    }
    for (const j of (gen.jobs || []).slice(-100)) {
      if (j.state !== 'failed') continue;
      const what = j.prompt
        ? `「${j.prompt.length > 18 ? `${j.prompt.slice(0, 18)}…` : j.prompt}」`
        : '';
      out.push({
        id: `gen:${j.id}`,
        kind: 'generation',
        title: `生成失败：${j.tool || j.category || '任务'}${what}`,
        reason: line(j.error || '服务商没给原因'),
        at: j.at ?? 0,
      });
    }

    // 节点包报的问题，以及包没启动（包含合成包的失败导出）
    let extras: ProjectIssue[] = [];
    try {
      extras = extra(dir) || [];
    } catch {
      extras = [];
    }
    for (const x of extras)
      out.push({
        ...x,
        title: String(x.title).slice(0, 120),
        reason: line(x.reason),
        at: +x.at || 0,
        node: nodeOf(x.node),
      });

    // 断链：绑定的文件不在了
    for (const n of canvas.nodes || []) {
      if (typeof n.asset !== 'string' || !n.asset) continue;
      let gone = !!n.broken;
      if (!gone) {
        try {
          gone = !fs.existsSync(path.resolve(dir, n.asset));
        } catch {
          gone = true;
        }
      }
      if (!gone) continue;
      out.push({
        id: `broken:${n.id}:${short(n.asset)}`,
        kind: 'broken',
        title: `文件不见了：${base(n.asset)}`,
        reason: `${n.asset}：移回原处会自动恢复，也可以从画布移除`,
        at: 0,
        node: n.id,
      });
    }

    // 计划：失败的步骤
    let plan: ProjectPlan | null = null;
    try {
      plan = space.store.read('plan').data.plan;
    } catch {
      /* 没有计划 */
    }
    for (const s of flatSteps(plan?.steps)) {
      if (s.status !== 'failed') continue;
      out.push({
        id: `plan:${s.id}`,
        kind: 'plan',
        title: `计划步骤失败：${s.title || s.id}`,
        reason: line(s.note || s.detail || '没有写原因'),
        at: plan?.updatedAt || 0,
        node: nodeOf(s.node),
        group: s.group || undefined,
      });
    }

    // 节点包：定义写错（不分工作区）
    let packs: PackIssue[] = [];
    try {
      packs = typesOf?.()?.packs || [];
    } catch {
      packs = [];
    }
    for (const p of packs) {
      if (!p.errors?.length) continue;
      out.push({
        id: `pack:${p.name}:${short(p.errors.join('\n'))}`,
        kind: 'pack',
        title: `节点类型「${p.label || p.name}」没加载上`,
        reason: line(p.errors.join('；')),
        at: 0,
      });
    }

    const dismissed = new Set(
      (space.store.read('settings').data.dismissedIssues || []).map((x) => x.id),
    );
    const visible = out.filter((x) => !dismissed.has(x.id));
    // 新的在前；断链 / 节点包这类没有时间的排在后面
    visible.sort((a, b) => (b.at || 0) - (a.at || 0));
    for (const x of visible) {
      if (!x.node) delete x.node;
      if (!x.group) delete x.group;
    }
    return {
      issues: visible.slice(0, MAX_ISSUES),
      total: visible.length,
      dismissed: out.length - visible.length,
    };
  }

  function dismiss(dirArg: unknown, ids: unknown, now = Date.now()) {
    const space = core.spaceOf(dirArg);
    const want = [
      ...new Set((Array.isArray(ids) ? ids : []).map(String).filter((x) => x && x.length <= 200)),
    ];
    if (!want.length) throw Object.assign(new Error('ids 必填'), { status: 400 });
    space.store.update(
      'settings',
      (s) => {
        const kept = (Array.isArray(s.dismissedIssues) ? s.dismissedIssues : []).filter(
          (x) => x && !want.includes(x.id),
        );
        s.dismissedIssues = [...kept, ...want.map((id) => ({ id, at: now }))].slice(-MAX_DISMISSED);
      },
      { actor: 'human', op: 'issues', journal: false },
    );
    return collect(dirArg);
  }

  function restore(dirArg: unknown) {
    const space = core.spaceOf(dirArg);
    space.store.update(
      'settings',
      (s) => {
        delete s.dismissedIssues;
      },
      { actor: 'human', op: 'issues', journal: false },
    );
    return collect(dirArg);
  }

  const routes: Record<string, (req: HostHttpRequest, res: HostHttpResponse) => Promise<void>> = {
    '/vw-api/issues': async (req: HostHttpRequest, res: HostHttpResponse) => {
      const send = (code: number, body: unknown) => {
        res.statusCode = code;
        res.setHeader('content-type', 'application/json; charset=utf-8');
        res.setHeader('cache-control', 'no-store');
        res.end(JSON.stringify(body));
      };
      try {
        const dir = new URL(req.url || '/', 'http://x').searchParams.get('dir');
        if (req.method === 'GET') return send(200, collect(dir));
        if (req.method !== 'POST') return send(405, { error: '只接受 GET / POST' });
        if (!req[Symbol.asyncIterator])
          throw Object.assign(new Error('请求体不可读'), { status: 400 });
        const b = await readBody(req, 100_000);
        if (b.op === 'dismiss') return send(200, dismiss(dir, b.ids));
        if (b.op === 'restore') return send(200, restore(dir));
        send(400, { error: 'op 只能是 dismiss / restore' });
      } catch (e: unknown) {
        if (!res.headersSent) send(errorStatus(e) || 500, { error: errorMessage(e) });
        else res.end();
      }
    },
  };

  return { collect, dismiss, restore, routes };
}
