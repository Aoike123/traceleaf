/**
 * Stateful offline preview store shared across CEO Inbox, Roles, and Video Studio.
 * Uses O(n) Map/Set lookups for digest aggregation, asset import, and calendar slots.
 */
import type {
  AttentionItem,
  CeoDigest,
  DeptTicket,
  LegacyInventory,
  McnAccount,
  PlaybookLaunchRequest,
  PlaybookRun,
  ProfileTierId,
  QaGateReport,
  RenderJob,
  RolloutAction,
  StudioId,
  UnifiedMethod,
} from '../../contracts/os.ts';
import { BUILTIN_METHODS, diffMethodVersions, versionForLaunch } from '../playbook-resolver.ts';
import { createInitialPreviewState } from './initial-state.ts';

const HOUR = 3600 * 1000;
const DIGEST_DEPARTMENTS = ['调研', '视频', '代码', '数据'] as const;

function findAccountCalendarSlot(accounts: McnAccount[], projectId: unknown) {
  for (const account of accounts) {
    for (const slot of account.calendar) {
      if (slot.project_id === projectId) {
        return { account, slot };
      }
    }
  }
  return undefined;
}

export function createPlaybookPreview() {
  const nowBase = Date.now();
  let sequence = 0;
  const nextId = (prefix: string) => `${prefix}-${++sequence}`;
  const methods: UnifiedMethod[] = structuredClone([...BUILTIN_METHODS]);
  const attentions = createInitialPreviewState().attentions;
  const accounts: McnAccount[] = [
    {
      id: 'account-main',
      name: '科技主号',
      tier_id: 'flagship',
      daily_spend_usd: 8.42,
      daily_cap_usd: 20,
      monthly_spend_usd: 91.6,
      monthly_cap_usd: 360,
      frozen: false,
      calendar: [],
    },
    {
      id: 'account-daily',
      name: 'AI 日更号',
      tier_id: 'budget',
      daily_spend_usd: 6,
      daily_cap_usd: 6,
      monthly_spend_usd: 42.18,
      monthly_cap_usd: 120,
      frozen: true,
      calendar: [],
    },
  ];

  const video = methods.find((m) => m.scope === 'video')!;
  const code = methods.find((m) => m.scope === 'code')!;

  function addCalendarSlot(
    account: McnAccount,
    project: string,
    title: string,
    step: string,
    hours: number,
  ) {
    account.calendar.push({
      project_id: project,
      title,
      status: step === 'qa' ? '待审片' : '制作中',
      scheduled_at_ms: nowBase + hours * HOUR,
      run: {
        id: project,
        workspace_id: project,
        method_id: video.id,
        version: video.active_version,
        step_id: step,
        scope: { kind: 'account', id: account.id, tier_id: account.tier_id },
      },
    });
  }
  addCalendarSlot(accounts[0], 'spring-launch-60s', '春季发布会 60s', 'voice', 4);
  addCalendarSlot(accounts[1], 'ai-brief-main', 'AI 大事 · 主成片', 'qa', 24);

  const tickets: DeptTicket[] = [
    { id: 'T-104', from_dept: '调研', to_dept: '视频', title: '春季发布会 · 分镜与参考素材', state: 'active' },
    { id: 'T-105', from_dept: '视频', to_dept: '数据', title: 'AI 大事 · 发布后 72h 复盘', state: 'blocked' },
    { id: 'T-106', from_dept: '数据', to_dept: '代码', title: '补齐账号日报查询接口', state: 'queued' },
    { id: 'T-103', from_dept: '数据', to_dept: '调研', title: '回传上期完播与选题去重结果', state: 'done' },
  ];

  const inventory: LegacyInventory = {
    source: '~/.video-workbench',
    entries: [
      { id: 'legacy-board', kind: 'asset', relative_path: 'assets/storyboard.json', imported: false },
      { id: 'legacy-voice', kind: 'asset', relative_path: 'assets/intro-voice.wav', imported: false },
      { id: 'legacy-cut', kind: 'method', relative_path: 'methods/launch-cut.json', imported: false },
    ],
  };

  function enqueueAttention(
    id: string,
    studio: StudioId,
    summary: string,
    payload: Record<string, unknown>,
  ) {
    const item: AttentionItem = {
      id,
      studio_id: studio,
      workspace_id: studio === 'video' ? 'ws_vid_mv' : 'ws_code_meridian',
      thread_id: studio === 'video' ? 'thr_vid_main' : 'thr_code_wt1',
      kind: 'approval',
      priority: 8,
      summary,
      payload_json: payload,
      status: 'pending',
      created_at_ms: Date.now(),
    };
    attentions.push(item);
    return item;
  }

  enqueueAttention('att_publish', 'video', '「AI 大事 · 主成片」已就绪，等待确认发布时间', {
    gate: 'publish',
    project_id: 'ai-brief-main',
    reason: '成片已通过质量检查，批准后将按排期自动准备发布。',
  });
  enqueueAttention('att_budget', 'video', '「AI 日更号」今日花费已达上限（$6.00）', {
    gate: 'budget',
    account_id: 'account-daily',
    daily_cap_usd: 8,
    reason: '已自动暂停该账号的新任务，避免超支。是否将今日上限提高到 $8.00 并恢复运行？',
  });

  function requestChange(id: string, action: RolloutAction, version: number) {
    const method = methods.find((m) => m.id === id);
    if (!method?.versions.some((v) => v.version === version)) throw new Error('找不到流程版本');
    if (method.pending_change) throw new Error('已有待审批的流程变更');
    if (
      action === 'canary'
        ? method.canary || version <= method.active_version
        : version > method.active_version || (version === method.active_version && !method.canary)
    ) {
      throw new Error('当前版本不能执行此操作');
    }
    const description = action === 'canary' ? '试运行 3 次' : '回退版本';
    const from = method.versions.find(
      (v) => v.version === (method.canary?.version ?? method.active_version),
    );
    const to = method.versions.find((v) => v.version === version)!;
    method.pending_change = { action, version };
    return enqueueAttention(nextId('sop'), method.scope, `工作流程更新：${method.title}（${description} v${version}）`, {
      gate: 'sop',
      method_id: id,
      version,
      action,
      diff: diffMethodVersions(from, to)
        .map((d) => `${d.label} · ${d.before ?? '无'} → ${d.after ?? '移除'}`)
        .join('\n'),
      reason:
        action === 'canary'
          ? `当前使用第 ${method.active_version} 版流程。是否先用新版流程试运行 3 次？正在进行中的任务不受影响。`
          : `当前使用第 ${method.active_version} 版流程，确认回退到第 ${version} 版？正在进行中的任务不受影响。`,
    });
  }
  requestChange(code.id, 'canary', 2);

  function resolveAttention(id: string, resolution: Record<string, unknown>) {
    const item = attentions.find((a) => a.id === id);
    if (!item) throw new Error('审批项不存在');
    if (item.status === 'resolved') return structuredClone(item);
    const payload = item.payload_json;
    if (item.kind === 'ambiguous_alert' && resolution.verified !== true) {
      throw new Error('需要人工核对结果');
    }
    if (payload.gate === 'sop') {
      const method = methods.find((m) => m.id === payload.method_id)!;
      const change = method.pending_change;
      if (change && resolution.approved === true) {
        method.canary =
          change.action === 'canary' ? { version: change.version, remaining: 3 } : null;
        if (change.action === 'rollback') method.active_version = change.version;
      }
      method.pending_change = null;
    }
    if (resolution.approved === true && payload.gate === 'budget') {
      const account = accounts.find((a) => a.id === payload.account_id)!;
      account.daily_cap_usd = Number(payload.daily_cap_usd);
      account.frozen =
        account.daily_spend_usd >= account.daily_cap_usd ||
        account.monthly_spend_usd >= account.monthly_cap_usd;
    }
    if (payload.gate === 'publish') {
      const match = findAccountCalendarSlot(accounts, payload.project_id);
      if (match) match.slot.status = resolution.approved === true ? '已确认排期' : '待修订';
    }
    item.status = 'resolved';
    item.resolution = resolution;
    return structuredClone(item);
  }

  const runs = new Map<string, PlaybookRun>(
    accounts.flatMap((a) =>
      a.calendar
        .filter((s): s is typeof s & { run: PlaybookRun } => s.run != null)
        .map((s) => [s.run.id, s.run] as const),
    ),
  );
  const renderJobs: (RenderJob & { complete_at: number })[] = [];

  function advanceRenderQueue() {
    const now = Date.now();
    let runningCount = 0;
    for (const job of renderJobs) {
      if (job.state === 'running') {
        if (job.complete_at <= now) job.state = 'completed';
        else runningCount += 1;
      }
    }
    let available = 2 - runningCount;
    for (const job of renderJobs) {
      if (available <= 0) break;
      if (job.state !== 'queued') continue;
      job.state = 'running';
      job.complete_at = now + 8000;
      available -= 1;
    }
    return renderJobs.map(({ id, project_id, state }) => ({
      id,
      project_id,
      state,
      cancellable: state === 'queued',
    }));
  }

  return {
    methods: () => structuredClone(methods),
    accounts: () => structuredClone(accounts),
    tickets: () => structuredClone(tickets),
    // Single-pass O(n) aggregation per department; output/reasoning tokens stay strictly zero here.
    digest: (): CeoDigest[] => {
      const counts = new Map<string, { completed: number; blocked: number; pending: number }>();
      for (const ticket of tickets) {
        const agg = counts.get(ticket.to_dept) ?? { completed: 0, blocked: 0, pending: 0 };
        if (ticket.state === 'done') agg.completed += 1;
        else if (ticket.state === 'blocked') agg.blocked += 1;
        else if (ticket.state === 'active' || ticket.state === 'queued') agg.pending += 1;
        counts.set(ticket.to_dept, agg);
      }
      return DIGEST_DEPARTMENTS.map((department) => {
        const agg = counts.get(department);
        return {
          department,
          completed: agg?.completed ?? 0,
          blocked: agg?.blocked ?? 0,
          pending: agg?.pending ?? 0,
          output_tokens: 0,
          reasoning_tokens: 0,
        };
      });
    },
    attentions: (includeResolved: boolean) =>
      structuredClone(attentions.filter((a) => includeResolved || a.status === 'pending')),
    resolveAttention,
    requestChange,
    setBreaker(id: string, frozen: boolean) {
      const a = accounts.find((account) => account.id === id);
      if (!a) throw new Error('账号不存在');
      if (
        !frozen &&
        (a.daily_spend_usd >= a.daily_cap_usd || a.monthly_spend_usd >= a.monthly_cap_usd)
      ) {
        throw new Error('已达硬上限，请先在收件箱审批预算');
      }
      a.frozen = frozen;
      return structuredClone(a);
    },
    inventory: () => structuredClone(inventory),
    // O(n) Map lookup replaces nested some/includes scans.
    importAssets(ids: readonly string[]) {
      const byId = new Map(inventory.entries.map((e) => [e.id, e]));
      for (const id of ids) {
        if (!byId.has(id)) throw new Error('旧资产清单已变化，请重新扫描');
      }
      for (const id of ids) {
        byId.get(id)!.imported = true;
      }
      return structuredClone(inventory);
    },
    launch(request: PlaybookLaunchRequest): PlaybookRun {
      const method = methods.find((m) => m.id === request.method_id && m.scope === 'code');
      if (!method || versionForLaunch(method) !== request.version) {
        throw new Error('做法版本已变化，请刷新后启动');
      }
      const snapshot = method.versions.find((v) => v.version === request.version)!;
      if (method.canary?.version === snapshot.version) method.canary.remaining--;
      const run: PlaybookRun = {
        id: nextId('run'),
        workspace_id: request.workspace_id,
        worktree_id: request.worktree_id,
        method_id: method.id,
        version: snapshot.version,
        step_id: snapshot.steps[0].id,
        scope: request.scope,
        instruction: request.instruction,
      };
      runs.set(run.id, run);
      return structuredClone(run);
    },
    setRunTier(id: string, roleId: string, tier: ProfileTierId | null) {
      const run = runs.get(id);
      if (!run) throw new Error('找不到当前任务');
      run.run_override = tier ? { role_id: roleId, tier_id: tier } : undefined;
      return structuredClone(run);
    },
    evaluateQa(projectId: string, methodId: string, version: number): QaGateReport {
      const run = runs.get(projectId);
      if (!run || run.method_id !== methodId || run.version !== version) {
        throw new Error('没有对应版本的成片记录');
      }
      const needsCut = projectId === 'spring-launch-60s';
      const rubric = [
        {
          label: '黑帧',
          detail: needsCut ? '连续黑帧 0.8s' : '未检出',
          score: needsCut ? 14 : 30,
          maximum: 30,
          passed: !needsCut,
        },
        { label: '音画同步', detail: '偏差 0.12s / 上限 0.30s', score: 28, maximum: 30, passed: true },
        { label: '字幕安全区', detail: '全部字幕位于安全区', score: 20, maximum: 20, passed: true },
        { label: '单条成本', detail: '$1.12 / 上限 $1.50', score: 20, maximum: 20, passed: true },
      ];
      const score = rubric.reduce((total, row) => total + row.score, 0);
      return {
        rubric,
        score,
        threshold: 85,
        decision:
          score >= 85 && rubric.every((r) => r.passed) ? 'await_publish_approval' : 'needs_review',
      };
    },
    renderJobs: advanceRenderQueue,
    enqueueRender(projectId: string) {
      if (findAccountCalendarSlot(accounts, projectId)?.account.frozen) {
        throw new Error('账号已熔断');
      }
      renderJobs.push({ id: nextId('mp4'), project_id: projectId, state: 'queued', complete_at: 0 });
      return advanceRenderQueue();
    },
    cancelRender(id: string) {
      advanceRenderQueue();
      const job = renderJobs.find((j) => j.id === id);
      if (job?.state !== 'queued') throw new Error('只能撤销排队中的导出');
      job.state = 'cancelled';
      return advanceRenderQueue();
    },
  };
}
