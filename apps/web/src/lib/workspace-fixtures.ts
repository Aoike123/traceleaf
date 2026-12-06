/* Rich calibrated mock state for the frozen agy-monochrome shell.
 * Purely additive: contracts/os.ts, lib/preview-data.ts, lib/telemetry-math.ts,
 * lib/thread-tree.ts and lib/bridge.ts keep every backward-compatible export.
 */

import type { CodeDiffFile, VideoSceneNode } from '../contracts/os.ts';

export type SpaceId = 'ceo' | 'code' | 'video' | 'browser' | 'roles' | 'engines' | 'settings' | 'cleanup';

export type RightTabId = 'assistant' | 'inspector' | 'live' | 'overview' | 'quota' | 'history';

/* ------------------------------ Left rail ------------------------------ */

export interface NavBadge {
  kind: 'count' | 'dot' | 'none';
  count?: number;
  dot?: 'ok' | 'warn' | 'crit' | 'idle';
}

export interface TopNavEntry {
  space: SpaceId;
  label: string;
  badge: NavBadge;
}

export interface VideoProjectEntry {
  id: string;
  label: string;
  meta: string;
  pulsing: boolean;
  subtitle: string;
  durationSec: number;
  shots: { node_id: string; start_sec: number; duration_sec: number }[];
}

export interface WorktreeEntry {
  id: string;
  label: string;
  space: SpaceId;
  status: 'running' | 'review' | 'merged' | 'idle';
  stat: string;
  additions?: number;
  deletions?: number;
}

export interface CodeProjectGroup {
  id: string;
  label: string;
  count: number;
  defaultExpanded: boolean;
  worktrees: WorktreeEntry[];
}

export interface LeftRailFixture {
  topNav: TopNavEntry[];
  videoProjects: VideoProjectEntry[];
  codeProjects: CodeProjectGroup[];
  cacheLabel: string;
  cacheBytes: number;
}

/* ------------------------------ CEO inbox ------------------------------ */

export interface ApprovalCardFixture {
  id: string;
  title: string;
  waitedLabel: string;
  department: string;
  reason: string;
  command: string;
  primaryLabel: string;
  primarySpace: SpaceId;
  secondaryLabel: string;
}

export interface BrowserHandoffFixture {
  sessionLabel: string;
  url: string;
  bannerText: string;
  pageTitle: string;
  pageDetail: string;
  cursorLabel: string;
  metrics: Array<{ label: string; value: string; tone?: 'ok' }>;
  confirmTitle: string;
  confirmDetail: string;
}

export interface RunningTaskFixture {
  id: string;
  title: string;
  subtitle: string;
  space: SpaceId;
  elapsed: string;
  costUsd: number;
  state: 'running' | 'review';
  source: 'codex' | 'dsh' | 'team';
}

export interface DockLineFixture {
  id: string;
  label: string;
  meta: string;
  detail: string[];
}

export interface CeoFixture {
  subtitle: string;
  approvals: ApprovalCardFixture[];
  browser: BrowserHandoffFixture;
  running: RunningTaskFixture[];
  dock: DockLineFixture[];
  queueSeed: string;
}

/* ------------------------------ Overview ------------------------------ */

export interface TokenRowFixture {
  id: string;
  label: string;
  tokens: number;
  share: number;
  color: string;
  shape: 'dot' | 'square' | 'ring';
  group: 0 | 1 | 2;
}

export interface ModelSpeedFixture {
  id: string;
  model: string;
  tokPerSec: number;
  ttftSec: number;
  calls: number;
  outputTokens: number;
  reasoningTokens: number | null;
}

export interface OverviewFixture {
  modelLabel: string;
  contextWindow: number;
  usedTokens: number;
  requestBudget: number;
  budgetUsedPct: number;
  callCount: number;
  streamTokPerSec: number;
  avgTokPerSec: number;
  medianTokPerSec: number;
  endToEndTokPerSec: number;
  ttftSec: number;
  cacheHitPct: number;
  trend: number[];
  sessionTokens: number;
  sessionCostUsd: number;
  weeklyQuotaPct: number;
  inputTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  cacheReadTokens: number;
  tokenRows: TokenRowFixture[];
  modelSpeeds: ModelSpeedFixture[];
}

/* ------------------------------ Quota ------------------------------ */

export interface QuotaLimitFixture {
  id: string;
  label: string;
  usedPct: number;
  resetsIn: string;
  remainingFraction: number;
  spentUsd?: number;
  fullValueUsd?: number;
  deltaPct?: number;
  deltaTone?: 'ok' | 'crit';
}

export interface QuotaPoolFixture {
  id: string;
  label: string;
  limits: QuotaLimitFixture[];
}

export interface QuotaAccountFixture {
  id: string;
  label: string;
  dot: 'ok' | 'warn' | 'crit' | 'idle';
  plan: string;
  pools: QuotaPoolFixture[];
}

export interface CycleColumnFixture {
  id: string;
  label: string | null;
  clickable: boolean;
  /** three stacked square cells, bottom-first; null = empty */
  cells: [string | null, string | null, string | null];
}

export interface CycleSegmentFixture {
  id: string;
  heightPx: number;
  surge: boolean;
}

export interface CycleDrillFixture {
  columnId: string;
  dateLabel: string;
  window: string;
  meanUsd: number;
  baselineUsd: number;
  surgeFactor: string;
  spentUsd: number;
  usagePct: number;
  segments: CycleSegmentFixture[];
}

export type CycleRangeId = 'month' | 'quarter' | 'all';

export interface QuotaFixture {
  accounts: QuotaAccountFixture[];
  yAxis: [string, string, string];
  ranges: Record<
    CycleRangeId,
    {
      columns: CycleColumnFixture[];
      drills: Record<string, CycleDrillFixture>;
      peakUsd: number;
      currentUsd: number;
      deltaPct: number;
      deltaTone: 'ok' | 'crit';
    }
  >;
  summary: {
    usedPct: number;
    totalPct: number;
    remainingPct: number;
    pastUnusedPct: number;
    barSegments: Array<{ widthPct: number; color: string }>;
  };
  staticBudget: {
    tokens: number;
    tools: string;
    segments: Array<{ widthPct: number; color: string }>;
    breakdown: Array<{ label: string; tokens: number; color: string }>;
  };
}

/* ------------------------------ History ------------------------------ */

export type HistoryViewId = 'totals' | 'sessions' | 'list';
export type HistoryPeriodId = 'today' | '7d' | '30d' | 'all';

export interface HistoryModelRow {
  id: string;
  model: string;
  tokens: number;
  weeklyQuotaPct: number;
  costUsd: number;
  inputPct: number;
  cachePct: number;
  outputPct: number;
  reasoningPct: number;
}

export interface HistoryFixture {
  periods: Record<
    HistoryPeriodId,
    {
      tokens: number;
      conversations: number;
      inputTokens: number;
      outputTokens: number;
      reasoningTokens: number;
      cacheReadTokens: number;
      calls: number;
      costUsd: number;
      weeklyQuotaPct: number;
      poolQuota: Array<{ label: string; pct: number }>;
      activeDays: number;
    }
  >;
  heat: {
    weekdays: string[];
    weeks: string[];
    levels: number[][];
  };
  models: HistoryModelRow[];
  sessionList: Array<{ id: string; title: string; meta: string; tokens: number; costUsd: number }>;
}

/* ------------------------------ Live ------------------------------ */

export type LiveScopeId = 'session' | 'project' | 'all';
export type LiveSourceId = 'all' | 'codex' | 'dsh' | 'team';

export interface LiveSessionFixture {
  id: string;
  title: string;
  subtitle: string;
  space: SpaceId;
  source: Exclude<LiveSourceId, 'all'>;
  elapsed: string;
  status: 'running' | 'review';
}

/* ------------------------------ Video ------------------------------ */

export interface VideoCanvasNode {
  id: string;
  label: string;
  kind: 'ref' | 'script' | 'voice' | 'composition';
  x: number;
  y: number;
  w: number;
  h: number;
  labelColor?: string;
  badge?: string;
  sceneNodeId?: string;
  summary: string;
}

export interface VideoCurve {
  id: string;
  d: string;
  dashed?: boolean;
  muted?: boolean;
}

export interface VideoAssetGroup {
  id: string;
  label: string;
  assets: Array<{ id: string; name: string; used: boolean }>;
}

export interface VideoFixture {
  projectId: string;
  title: string;
  autosaveLabel: string;
  playheadSec: number;
  totalSec: number;
  nodes: VideoCanvasNode[];
  curves: VideoCurve[];
  assetGroups: VideoAssetGroup[];
  drawCurves: Array<{ id: string; from: string; to: string }>;
}

/* ------------------------------ Code ------------------------------ */

export interface CodeFixture {
  title: string;
  fileFocus: string;
  prompt: string;
  workedSummary: string;
  workedMeta: string;
  workedSteps: Array<{ id: string; text: string; tone?: 'ok' }>;
  pty: {
    label: string;
    status: string;
    lines: string[];
  };
}

/* ------------------------------ System ------------------------------ */

export interface RoleFixture {
  id: string;
  roleId: string;
  dot: 'ok' | 'warn' | 'crit' | 'idle';
  title: string;
  subtitle: string;
}

export interface CleanupItemFixture {
  id: string;
  title: string;
  detail: string;
  bytesMb: number;
}

export interface WorkspaceFixtures {
  leftRail: LeftRailFixture;
  ceo: CeoFixture;
  overview: OverviewFixture;
  quota: QuotaFixture;
  history: HistoryFixture;
  live: LiveSessionFixture[];
  video: VideoFixture;
  code: CodeFixture;
  roles: RoleFixture[];
  cleanup: CleanupItemFixture[];
  videoSceneNodes: VideoSceneNode[];
  codeDiffs: CodeDiffFile[];
  modelOptions: string[];
  effortOptions: string[];
  routeOptions: string[];
  assistantSuggestions: string[];
}

/* --------------------------------------------------------------------- */

export function createWorkspaceFixtures(): WorkspaceFixtures {
  return {
    leftRail: {
      topNav: [
        { space: 'ceo', label: '总览', badge: { kind: 'count' } },
        { space: 'roles', label: '组织与做法', badge: { kind: 'none' } },
        { space: 'engines', label: '模型池', badge: { kind: 'none' } },
        { space: 'settings', label: '设置', badge: { kind: 'none' } },
      ],
      videoProjects: [
        {
          id: 'spring-launch-60s',
          label: '春季发布会 60s',
          meta: '2m',
          pulsing: true,
          subtitle: '自动保存',
          durationSec: 60,
          shots: [
            { node_id: 'cover_ref', start_sec: 0, duration_sec: 12.5 },
            { node_id: 'city_broll', start_sec: 12.5, duration_sec: 27.5 },
            { node_id: 'silhouette', start_sec: 40, duration_sec: 20 },
          ],
        },
        {
          id: 'ai-brief-main',
          label: 'AI 大事 · 主成片',
          meta: '00:08',
          pulsing: false,
          subtitle: '已归档草稿',
          durationSec: 8,
          shots: [
            { node_id: 'city_broll', start_sec: 0, duration_sec: 3 },
            { node_id: 'cover_ref', start_sec: 3, duration_sec: 5 },
          ],
        },
      ],
      codeProjects: [
        {
          id: 'pg-meridian',
          label: 'Meridian',
          count: 2,
          defaultExpanded: true,
          worktrees: [
            {
              id: 'wt-os-pool',
              label: 'wt-os-pool',
              space: 'code',
              status: 'running',
              stat: '+70 -6',
              additions: 70,
              deletions: 6,
            },
            {
              id: 'wt-loocv',
              label: 'wt-loocv',
              space: 'code',
              status: 'review',
              stat: '待审',
            },
          ],
        },
        {
          id: 'pg-video-workbench',
          label: 'video-workbench',
          count: 1,
          defaultExpanded: false,
          worktrees: [
            {
              id: 'wt-tts-queue',
              label: 'wt-tts-queue',
              space: 'code',
              status: 'merged',
              stat: '已合',
            },
          ],
        },
      ],
      cacheLabel: '754 MB',
      cacheBytes: 754,
    },

    ceo: {
      subtitle: '跨部门阻塞核对、并发队列与全局派发',
      approvals: [
        {
          id: 'att_broll_03',
          title: 'B-Roll 镜头 03 生成状态未明',
          waitedLabel: '已等待 2m · 视频生产',
          department: '视频生产',
          reason:
            '已触发 fail-closed 停止自动重试，防止供应商双倍扣费，需人工核对后放行。',
          command: 'driver: veo-3  ·  project: 春季发布会 60s  ·  job: j_039a  ·  state: ambiguous',
          primaryLabel: '核对供应商状态',
          primarySpace: 'video',
          secondaryLabel: '已人工核对，确认作废',
        },
      ],
      browser: {
        sessionLabel: 'sess_openai_usage_01',
        url: 'https://platform.openai.com/usage',
        bannerText: 'platform.openai.com/usage 等待人工登录确认',
        pageTitle: 'OpenAI Platform · Organization Billing & Usage',
        pageDetail: '本月账单：$42.18 / $120.00 · 会话需要手动完成二次验证并确认额度同步',
        cursorLabel: '等待人工接管',
        metrics: [
          { label: '本月累计消费', value: '$42.18' },
          { label: '硬预算上限', value: '$120.00' },
          { label: '5h 速率池状态', value: '健康 · 65% 剩余', tone: 'ok' },
        ],
        confirmTitle: '二次验证已完成？请点击同步最新官网额度表',
        confirmDetail: 'Meridian 仅读取本地展示页用量，不截留或缓存明文 Cookie。',
      },
      running: [
        {
          id: 'run_voice',
          title: '配音 · 开场解说 3 句',
          subtitle: '视频生产 · 春季发布会 60s · tts-edge · 第 2 句合成中',
          space: 'video',
          elapsed: '00:18',
          costUsd: 0.05,
          state: 'running',
          source: 'team',
        },
        {
          id: 'run_ospool',
          title: 'os-pool 粘性信号量与租约续期',
          subtitle: '代码开发 · wt-os-pool · Codex · gpt-6.2-astra · 3 轮 · +70 -6',
          space: 'code',
          elapsed: '01:42',
          costUsd: 0.14,
          state: 'running',
          source: 'codex',
        },
        {
          id: 'run_loocv',
          title: '周期权重校准与 LOOCV 校验',
          subtitle: '代码开发 · wt-loocv · Codex · gpt-6.2-sol · 待审 Diff',
          space: 'code',
          elapsed: '00:54',
          costUsd: 0.08,
          state: 'review',
          source: 'codex',
        },
      ],
      dock: [
        {
          id: 'dock_subagents',
          label: '子员工 3 · 视频配音 / Codex astra / Codex sol',
          meta: '2 运行中 · 1 待审',
          detail: [
            'voice_actor · 视频配音 · 持租约 video:node:voice_intro',
            'rust_architect · Codex astra · worktree wt-os-pool',
            'code_reviewer · Codex sol · worktree wt-loocv · 待审',
          ],
        },
        {
          id: 'dock_files',
          label: '变更文件 4 · crates/os-pool / os-telemetry',
          meta: '+101 -10',
          detail: [
            'crates/os-pool/src/router.rs  +42 -6',
            'crates/os-pool/tests/sticky.rs  +28 -0',
            'crates/os-telemetry/src/calibration.rs  +31 -4',
            'crates/os-telemetry/src/lib.rs  +0 -0（仅读取）',
          ],
        },
      ],
      queueSeed: '以上 3 项完成后汇总今日各池花费并刷新周期估值',
    },

    overview: {
      modelLabel: 'Claude Opus 4.6 (Thinking)',
      contextWindow: 1_000_000,
      usedTokens: 144_100,
      requestBudget: 256_000,
      budgetUsedPct: 56.3,
      callCount: 12,
      streamTokPerSec: 116.7,
      avgTokPerSec: 122.4,
      medianTokPerSec: 116,
      endToEndTokPerSec: 68.9,
      ttftSec: 2.7,
      cacheHitPct: 95,
      trend: [14, 26, 12, 24, 30, 18, 20, 24],
      sessionTokens: 131_700,
      sessionCostUsd: 1.28,
      weeklyQuotaPct: 14,
      inputTokens: 123_500,
      outputTokens: 3_400,
      reasoningTokens: 4_800,
      cacheReadTokens: 1_600_000,
      tokenRows: [
        {
          id: 'user',
          label: '用户消息',
          tokens: 14_300,
          share: 1.4,
          color: 'var(--c-user)',
          shape: 'dot',
          group: 0,
        },
        {
          id: 'agent',
          label: '智能体回复',
          tokens: 40_200,
          share: 4.0,
          color: 'var(--c-agent)',
          shape: 'dot',
          group: 0,
        },
        {
          id: 'tool',
          label: '工具调用',
          tokens: 75_200,
          share: 7.5,
          color: 'var(--c-tool)',
          shape: 'dot',
          group: 0,
        },
        {
          id: 'system',
          label: '系统提示词',
          tokens: 2_400,
          share: 0.2,
          color: 'var(--c-system)',
          shape: 'square',
          group: 1,
        },
        {
          id: 'systool',
          label: '系统工具',
          tokens: 2_800,
          share: 0.3,
          color: 'var(--c-system)',
          shape: 'square',
          group: 1,
        },
        {
          id: 'custom',
          label: '规则与技能',
          tokens: 9_200,
          share: 0.9,
          color: 'var(--c-custom)',
          shape: 'square',
          group: 1,
        },
        {
          id: 'free',
          label: '剩余空间',
          tokens: 855_900,
          share: 85.6,
          color: 'transparent',
          shape: 'ring',
          group: 2,
        },
      ],
      modelSpeeds: [
        {
          id: 'ms_opus',
          model: 'Claude Opus 4.6 (Thinking)',
          tokPerSec: 114.9,
          ttftSec: 2.41,
          calls: 9,
          outputTokens: 2_410,
          reasoningTokens: 4_820,
        },
        {
          id: 'ms_flash',
          model: 'Gemini 3 Flash',
          tokPerSec: 200.0,
          ttftSec: 1.0,
          calls: 3,
          outputTokens: 945,
          reasoningTokens: null,
        },
      ],
    },

    quota: {
      accounts: [
        {
          id: 'acct_codex_alpha',
          label: 'Codex alpha',
          dot: 'ok',
          plan: 'Pro · 自动刷新',
          pools: [
            {
              id: 'pool_gemini',
              label: 'Gemini 模型',
              limits: [
                {
                  id: 'lim_gem_wk',
                  label: '每周限额 · 已用 20%',
                  usedPct: 20,
                  resetsIn: '5天3小时后重置',
                  remainingFraction: 0.8,
                  spentUsd: 0.89,
                  fullValueUsd: 4.44,
                  deltaPct: -32.2,
                  deltaTone: 'crit',
                },
                {
                  id: 'lim_gem_5h',
                  label: '5 小时限额 · 已用 85%',
                  usedPct: 85,
                  resetsIn: '1小时17分后重置',
                  remainingFraction: 0.15,
                },
              ],
            },
            {
              id: 'pool_claude_codex',
              label: 'Claude / Codex 池',
              limits: [
                {
                  id: 'lim_cc_wk',
                  label: '每周限额 · 已用 59%',
                  usedPct: 59,
                  resetsIn: '4天11小时后重置',
                  remainingFraction: 0.41,
                  spentUsd: 5.21,
                  fullValueUsd: 8.84,
                  deltaPct: 1,
                  deltaTone: 'ok',
                },
                {
                  id: 'lim_cc_5h',
                  label: '5 小时限额 · 已用 28%',
                  usedPct: 28,
                  resetsIn: '3小时41分后重置',
                  remainingFraction: 0.72,
                },
              ],
            },
          ],
        },
        {
          id: 'acct_codex_beta',
          label: 'Codex beta',
          dot: 'ok',
          plan: 'Pro · 自动刷新',
          pools: [
            {
              id: 'pool_beta_codex',
              label: 'Codex 备账号池',
              limits: [
                {
                  id: 'lim_beta_wk',
                  label: '每周限额 · 已用 12%',
                  usedPct: 12,
                  resetsIn: '6天2小时后重置',
                  remainingFraction: 0.88,
                  spentUsd: 1.04,
                  fullValueUsd: 8.4,
                  deltaPct: 4.2,
                  deltaTone: 'ok',
                },
                {
                  id: 'lim_beta_5h',
                  label: '5 小时限额 · 已用 8%',
                  usedPct: 8,
                  resetsIn: '4小时5分后重置',
                  remainingFraction: 0.92,
                },
              ],
            },
          ],
        },
        {
          id: 'acct_gemini_pool',
          label: 'Gemini Pool',
          dot: 'ok',
          plan: 'Tier-1 · 自动刷新',
          pools: [
            {
              id: 'pool_gemini_direct',
              label: 'Gemini 直连池',
              limits: [
                {
                  id: 'lim_gd_wk',
                  label: '每周限额 · 已用 34%',
                  usedPct: 34,
                  resetsIn: '3天9小时后重置',
                  remainingFraction: 0.66,
                  spentUsd: 2.31,
                  fullValueUsd: 6.8,
                  deltaPct: -8.6,
                  deltaTone: 'crit',
                },
                {
                  id: 'lim_gd_5h',
                  label: '5 小时限额 · 已用 46%',
                  usedPct: 46,
                  resetsIn: '2小时22分后重置',
                  remainingFraction: 0.54,
                },
              ],
            },
          ],
        },
      ],
      yAxis: ['$14', '$7', '0'],
      ranges: {
        month: {
          peakUsd: 13.94,
          currentUsd: 8.84,
          deltaPct: -32.2,
          deltaTone: 'crit',
          columns: [
            { id: 'c0', label: null, clickable: false, cells: [null, null, null] },
            { id: 'c1', label: null, clickable: false, cells: [null, null, null] },
            { id: 'c2', label: null, clickable: false, cells: [null, null, null] },
            { id: 'c3', label: null, clickable: false, cells: [null, null, null] },
            { id: 'c4', label: null, clickable: false, cells: [null, null, null] },
            { id: 'c5', label: null, clickable: false, cells: [null, null, null] },
            {
              id: 'c6',
              label: '11/7',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 55%, transparent)',
                'color-mix(in srgb, var(--accent) 45%, transparent)',
              ],
            },
            {
              id: 'c7',
              label: '11/14',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--ok) 30%, transparent)',
                'color-mix(in srgb, var(--accent) 32%, transparent)',
              ],
            },
            { id: 'c8', label: '11/18', clickable: true, cells: ['#e06c6a', '#4c8df6', '#5b97f8'] },
            {
              id: 'c9',
              label: '11/25',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 78%, transparent)',
                'color-mix(in srgb, var(--accent) 78%, transparent)',
              ],
            },
          ],
          drills: {
            c6: {
              columnId: 'c6',
              dateLabel: '11/7',
              window: '11/7 09:20–11:05',
              meanUsd: 5.12,
              baselineUsd: 4.44,
              surgeFactor: '×1.1',
              spentUsd: 1.14,
              usagePct: 16,
              segments: [
                { id: 's1', heightPx: 22, surge: false },
                { id: 's2', heightPx: 30, surge: false },
                { id: 's3', heightPx: 26, surge: false },
                { id: 's4', heightPx: 34, surge: false },
                { id: 's5', heightPx: 20, surge: false },
                { id: 's6', heightPx: 18, surge: false },
              ],
            },
            c7: {
              columnId: 'c7',
              dateLabel: '11/14',
              window: '11/14 13:40–15:10',
              meanUsd: 4.78,
              baselineUsd: 4.44,
              surgeFactor: '×1.2',
              spentUsd: 1.32,
              usagePct: 19,
              segments: [
                { id: 's1', heightPx: 20, surge: false },
                { id: 's2', heightPx: 28, surge: false },
                { id: 's3', heightPx: 36, surge: false },
                { id: 's4', heightPx: 24, surge: false },
                { id: 's5', heightPx: 30, surge: false },
                { id: 's6', heightPx: 22, surge: false },
              ],
            },
            c8: {
              columnId: 'c8',
              dateLabel: '11/18',
              window: '11/18 14:10–16:40',
              meanUsd: 6.55,
              baselineUsd: 4.44,
              surgeFactor: '×1.6',
              spentUsd: 1.82,
              usagePct: 24,
              segments: [
                { id: 's1', heightPx: 28, surge: false },
                { id: 's2', heightPx: 40, surge: false },
                { id: 's3', heightPx: 64, surge: true },
                { id: 's4', heightPx: 36, surge: false },
                { id: 's5', heightPx: 44, surge: false },
                { id: 's6', heightPx: 22, surge: false },
              ],
            },
            c9: {
              columnId: 'c9',
              dateLabel: '11/25',
              window: '11/25 10:05–12:30',
              meanUsd: 7.9,
              baselineUsd: 4.44,
              surgeFactor: '×1.4',
              spentUsd: 2.06,
              usagePct: 28,
              segments: [
                { id: 's1', heightPx: 34, surge: false },
                { id: 's2', heightPx: 46, surge: false },
                { id: 's3', heightPx: 38, surge: false },
                { id: 's4', heightPx: 52, surge: true },
                { id: 's5', heightPx: 30, surge: false },
                { id: 's6', heightPx: 26, surge: false },
              ],
            },
          },
        },
        quarter: {
          peakUsd: 15.2,
          currentUsd: 11.36,
          deltaPct: -25.3,
          deltaTone: 'crit',
          columns: [
            { id: 'q0', label: null, clickable: false, cells: [null, null, null] },
            {
              id: 'q1',
              label: '9/30',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 40%, transparent)',
                'color-mix(in srgb, var(--accent) 40%, transparent)',
              ],
            },
            {
              id: 'q2',
              label: '10/7',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--ok) 30%, transparent)',
                'color-mix(in srgb, var(--accent) 55%, transparent)',
              ],
            },
            {
              id: 'q3',
              label: '10/14',
              clickable: true,
              cells: [null, '#4c8df6', 'color-mix(in srgb, var(--accent) 78%, transparent)'],
            },
            {
              id: 'q4',
              label: '10/21',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 32%, transparent)',
                'color-mix(in srgb, var(--accent) 55%, transparent)',
              ],
            },
            {
              id: 'q5',
              label: '10/28',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 55%, transparent)',
                'color-mix(in srgb, var(--accent) 78%, transparent)',
              ],
            },
            {
              id: 'q6',
              label: '11/7',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 55%, transparent)',
                'color-mix(in srgb, var(--accent) 45%, transparent)',
              ],
            },
            {
              id: 'q7',
              label: '11/14',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--ok) 30%, transparent)',
                'color-mix(in srgb, var(--accent) 32%, transparent)',
              ],
            },
            { id: 'q8', label: '11/18', clickable: true, cells: ['#e06c6a', '#4c8df6', '#5b97f8'] },
            {
              id: 'q9',
              label: '11/25',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 78%, transparent)',
                'color-mix(in srgb, var(--accent) 78%, transparent)',
              ],
            },
          ],
          drills: {
            q1: {
              columnId: 'q1',
              dateLabel: '9/30',
              window: '9/30 08:15–10:40',
              meanUsd: 4.02,
              baselineUsd: 4.44,
              surgeFactor: '×1.0',
              spentUsd: 0.92,
              usagePct: 12,
              segments: [
                { id: 's1', heightPx: 18, surge: false },
                { id: 's2', heightPx: 24, surge: false },
                { id: 's3', heightPx: 22, surge: false },
                { id: 's4', heightPx: 26, surge: false },
                { id: 's5', heightPx: 20, surge: false },
                { id: 's6', heightPx: 16, surge: false },
              ],
            },
            q2: {
              columnId: 'q2',
              dateLabel: '10/7',
              window: '10/7 11:00–13:20',
              meanUsd: 4.65,
              baselineUsd: 4.44,
              surgeFactor: '×1.1',
              spentUsd: 1.08,
              usagePct: 15,
              segments: [
                { id: 's1', heightPx: 22, surge: false },
                { id: 's2', heightPx: 30, surge: false },
                { id: 's3', heightPx: 28, surge: false },
                { id: 's4', heightPx: 32, surge: false },
                { id: 's5', heightPx: 24, surge: false },
                { id: 's6', heightPx: 18, surge: false },
              ],
            },
            q3: {
              columnId: 'q3',
              dateLabel: '10/14',
              window: '10/14 15:05–17:45',
              meanUsd: 7.4,
              baselineUsd: 4.44,
              surgeFactor: '×1.5',
              spentUsd: 1.96,
              usagePct: 27,
              segments: [
                { id: 's1', heightPx: 30, surge: false },
                { id: 's2', heightPx: 38, surge: false },
                { id: 's3', heightPx: 58, surge: true },
                { id: 's4', heightPx: 42, surge: false },
                { id: 's5', heightPx: 34, surge: false },
                { id: 's6', heightPx: 24, surge: false },
              ],
            },
            q4: {
              columnId: 'q4',
              dateLabel: '10/21',
              window: '10/21 09:30–11:15',
              meanUsd: 5.3,
              baselineUsd: 4.44,
              surgeFactor: '×1.2',
              spentUsd: 1.24,
              usagePct: 17,
              segments: [
                { id: 's1', heightPx: 24, surge: false },
                { id: 's2', heightPx: 32, surge: false },
                { id: 's3', heightPx: 30, surge: false },
                { id: 's4', heightPx: 36, surge: false },
                { id: 's5', heightPx: 26, surge: false },
                { id: 's6', heightPx: 20, surge: false },
              ],
            },
            q5: {
              columnId: 'q5',
              dateLabel: '10/28',
              window: '10/28 13:10–16:00',
              meanUsd: 6.9,
              baselineUsd: 4.44,
              surgeFactor: '×1.4',
              spentUsd: 1.71,
              usagePct: 23,
              segments: [
                { id: 's1', heightPx: 28, surge: false },
                { id: 's2', heightPx: 44, surge: false },
                { id: 's3', heightPx: 40, surge: false },
                { id: 's4', heightPx: 56, surge: true },
                { id: 's5', heightPx: 32, surge: false },
                { id: 's6', heightPx: 24, surge: false },
              ],
            },
            q6: {
              columnId: 'q6',
              dateLabel: '11/7',
              window: '11/7 09:20–11:05',
              meanUsd: 5.12,
              baselineUsd: 4.44,
              surgeFactor: '×1.1',
              spentUsd: 1.14,
              usagePct: 16,
              segments: [
                { id: 's1', heightPx: 22, surge: false },
                { id: 's2', heightPx: 30, surge: false },
                { id: 's3', heightPx: 26, surge: false },
                { id: 's4', heightPx: 34, surge: false },
                { id: 's5', heightPx: 20, surge: false },
                { id: 's6', heightPx: 18, surge: false },
              ],
            },
            q7: {
              columnId: 'q7',
              dateLabel: '11/14',
              window: '11/14 13:40–15:10',
              meanUsd: 4.78,
              baselineUsd: 4.44,
              surgeFactor: '×1.2',
              spentUsd: 1.32,
              usagePct: 19,
              segments: [
                { id: 's1', heightPx: 20, surge: false },
                { id: 's2', heightPx: 28, surge: false },
                { id: 's3', heightPx: 36, surge: false },
                { id: 's4', heightPx: 24, surge: false },
                { id: 's5', heightPx: 30, surge: false },
                { id: 's6', heightPx: 22, surge: false },
              ],
            },
            q8: {
              columnId: 'q8',
              dateLabel: '11/18',
              window: '11/18 14:10–16:40',
              meanUsd: 6.55,
              baselineUsd: 4.44,
              surgeFactor: '×1.6',
              spentUsd: 1.82,
              usagePct: 24,
              segments: [
                { id: 's1', heightPx: 28, surge: false },
                { id: 's2', heightPx: 40, surge: false },
                { id: 's3', heightPx: 64, surge: true },
                { id: 's4', heightPx: 36, surge: false },
                { id: 's5', heightPx: 44, surge: false },
                { id: 's6', heightPx: 22, surge: false },
              ],
            },
            q9: {
              columnId: 'q9',
              dateLabel: '11/25',
              window: '11/25 10:05–12:30',
              meanUsd: 7.9,
              baselineUsd: 4.44,
              surgeFactor: '×1.4',
              spentUsd: 2.06,
              usagePct: 28,
              segments: [
                { id: 's1', heightPx: 34, surge: false },
                { id: 's2', heightPx: 46, surge: false },
                { id: 's3', heightPx: 38, surge: false },
                { id: 's4', heightPx: 52, surge: true },
                { id: 's5', heightPx: 30, surge: false },
                { id: 's6', heightPx: 26, surge: false },
              ],
            },
          },
        },
        all: {
          peakUsd: 18.6,
          currentUsd: 14.02,
          deltaPct: -24.6,
          deltaTone: 'crit',
          columns: [
            { id: 'a0', label: '6/2', clickable: true, cells: [null, null, null] },
            {
              id: 'a1',
              label: '7/7',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 32%, transparent)',
                'color-mix(in srgb, var(--accent) 32%, transparent)',
              ],
            },
            {
              id: 'a2',
              label: '8/4',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--ok) 30%, transparent)',
                'color-mix(in srgb, var(--accent) 45%, transparent)',
              ],
            },
            {
              id: 'a3',
              label: '9/1',
              clickable: true,
              cells: [null, '#4c8df6', 'color-mix(in srgb, var(--accent) 78%, transparent)'],
            },
            {
              id: 'a4',
              label: '9/29',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 40%, transparent)',
                'color-mix(in srgb, var(--accent) 40%, transparent)',
              ],
            },
            {
              id: 'a5',
              label: '10/13',
              clickable: true,
              cells: [null, '#4c8df6', 'color-mix(in srgb, var(--accent) 78%, transparent)'],
            },
            {
              id: 'a6',
              label: '11/7',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 55%, transparent)',
                'color-mix(in srgb, var(--accent) 45%, transparent)',
              ],
            },
            {
              id: 'a7',
              label: '11/14',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--ok) 30%, transparent)',
                'color-mix(in srgb, var(--accent) 32%, transparent)',
              ],
            },
            { id: 'a8', label: '11/18', clickable: true, cells: ['#e06c6a', '#4c8df6', '#5b97f8'] },
            {
              id: 'a9',
              label: '11/25',
              clickable: true,
              cells: [
                null,
                'color-mix(in srgb, var(--accent) 78%, transparent)',
                'color-mix(in srgb, var(--accent) 78%, transparent)',
              ],
            },
          ],
          drills: {
            a0: {
              columnId: 'a0',
              dateLabel: '6/2',
              window: '6/2 10:00–10:25',
              meanUsd: 2.1,
              baselineUsd: 4.44,
              surgeFactor: '×0.6',
              spentUsd: 0.38,
              usagePct: 5,
              segments: [
                { id: 's1', heightPx: 12, surge: false },
                { id: 's2', heightPx: 14, surge: false },
                { id: 's3', heightPx: 10, surge: false },
                { id: 's4', heightPx: 16, surge: false },
                { id: 's5', heightPx: 12, surge: false },
                { id: 's6', heightPx: 10, surge: false },
              ],
            },
            a1: {
              columnId: 'a1',
              dateLabel: '7/7',
              window: '7/7 09:00–11:30',
              meanUsd: 3.4,
              baselineUsd: 4.44,
              surgeFactor: '×0.9',
              spentUsd: 0.74,
              usagePct: 10,
              segments: [
                { id: 's1', heightPx: 16, surge: false },
                { id: 's2', heightPx: 20, surge: false },
                { id: 's3', heightPx: 24, surge: false },
                { id: 's4', heightPx: 18, surge: false },
                { id: 's5', heightPx: 22, surge: false },
                { id: 's6', heightPx: 14, surge: false },
              ],
            },
            a2: {
              columnId: 'a2',
              dateLabel: '8/4',
              window: '8/4 14:20–16:05',
              meanUsd: 4.1,
              baselineUsd: 4.44,
              surgeFactor: '×1.0',
              spentUsd: 0.95,
              usagePct: 13,
              segments: [
                { id: 's1', heightPx: 20, surge: false },
                { id: 's2', heightPx: 26, surge: false },
                { id: 's3', heightPx: 24, surge: false },
                { id: 's4', heightPx: 30, surge: false },
                { id: 's5', heightPx: 22, surge: false },
                { id: 's6', heightPx: 18, surge: false },
              ],
            },
            a3: {
              columnId: 'a3',
              dateLabel: '9/1',
              window: '9/1 16:00–18:30',
              meanUsd: 8.4,
              baselineUsd: 4.44,
              surgeFactor: '×1.7',
              spentUsd: 2.34,
              usagePct: 31,
              segments: [
                { id: 's1', heightPx: 32, surge: false },
                { id: 's2', heightPx: 48, surge: false },
                { id: 's3', heightPx: 66, surge: true },
                { id: 's4', heightPx: 44, surge: false },
                { id: 's5', heightPx: 36, surge: false },
                { id: 's6', heightPx: 28, surge: false },
              ],
            },
            a4: {
              columnId: 'a4',
              dateLabel: '9/29',
              window: '9/29 08:15–10:40',
              meanUsd: 4.02,
              baselineUsd: 4.44,
              surgeFactor: '×1.0',
              spentUsd: 0.92,
              usagePct: 12,
              segments: [
                { id: 's1', heightPx: 18, surge: false },
                { id: 's2', heightPx: 24, surge: false },
                { id: 's3', heightPx: 22, surge: false },
                { id: 's4', heightPx: 26, surge: false },
                { id: 's5', heightPx: 20, surge: false },
                { id: 's6', heightPx: 16, surge: false },
              ],
            },
            a5: {
              columnId: 'a5',
              dateLabel: '10/13',
              window: '10/13 15:05–17:45',
              meanUsd: 7.4,
              baselineUsd: 4.44,
              surgeFactor: '×1.5',
              spentUsd: 1.96,
              usagePct: 27,
              segments: [
                { id: 's1', heightPx: 30, surge: false },
                { id: 's2', heightPx: 38, surge: false },
                { id: 's3', heightPx: 58, surge: true },
                { id: 's4', heightPx: 42, surge: false },
                { id: 's5', heightPx: 34, surge: false },
                { id: 's6', heightPx: 24, surge: false },
              ],
            },
            a6: {
              columnId: 'a6',
              dateLabel: '11/7',
              window: '11/7 09:20–11:05',
              meanUsd: 5.12,
              baselineUsd: 4.44,
              surgeFactor: '×1.1',
              spentUsd: 1.14,
              usagePct: 16,
              segments: [
                { id: 's1', heightPx: 22, surge: false },
                { id: 's2', heightPx: 30, surge: false },
                { id: 's3', heightPx: 26, surge: false },
                { id: 's4', heightPx: 34, surge: false },
                { id: 's5', heightPx: 20, surge: false },
                { id: 's6', heightPx: 18, surge: false },
              ],
            },
            a7: {
              columnId: 'a7',
              dateLabel: '11/14',
              window: '11/14 13:40–15:10',
              meanUsd: 4.78,
              baselineUsd: 4.44,
              surgeFactor: '×1.2',
              spentUsd: 1.32,
              usagePct: 19,
              segments: [
                { id: 's1', heightPx: 20, surge: false },
                { id: 's2', heightPx: 28, surge: false },
                { id: 's3', heightPx: 36, surge: false },
                { id: 's4', heightPx: 24, surge: false },
                { id: 's5', heightPx: 30, surge: false },
                { id: 's6', heightPx: 22, surge: false },
              ],
            },
            a8: {
              columnId: 'a8',
              dateLabel: '11/18',
              window: '11/18 14:10–16:40',
              meanUsd: 6.55,
              baselineUsd: 4.44,
              surgeFactor: '×1.6',
              spentUsd: 1.82,
              usagePct: 24,
              segments: [
                { id: 's1', heightPx: 28, surge: false },
                { id: 's2', heightPx: 40, surge: false },
                { id: 's3', heightPx: 64, surge: true },
                { id: 's4', heightPx: 36, surge: false },
                { id: 's5', heightPx: 44, surge: false },
                { id: 's6', heightPx: 22, surge: false },
              ],
            },
            a9: {
              columnId: 'a9',
              dateLabel: '11/25',
              window: '11/25 10:05–12:30',
              meanUsd: 7.9,
              baselineUsd: 4.44,
              surgeFactor: '×1.4',
              spentUsd: 2.06,
              usagePct: 28,
              segments: [
                { id: 's1', heightPx: 34, surge: false },
                { id: 's2', heightPx: 46, surge: false },
                { id: 's3', heightPx: 38, surge: false },
                { id: 's4', heightPx: 52, surge: true },
                { id: 's5', heightPx: 30, surge: false },
                { id: 's6', heightPx: 26, surge: false },
              ],
            },
          },
        },
      },
      summary: {
        usedPct: 226,
        totalPct: 400,
        remainingPct: 80,
        pastUnusedPct: 94,
        barSegments: [
          { widthPct: 56, color: 'var(--accent)' },
          { widthPct: 20, color: 'color-mix(in srgb, var(--accent) 30%, transparent)' },
        ],
      },
      staticBudget: {
        tokens: 14_800,
        tools: '工具 18/34 · 浏览器 按需',
        segments: [
          { widthPct: 28, color: '#4c8bf5' },
          { widthPct: 34, color: '#38c27c' },
          { widthPct: 22, color: '#6ea8fe' },
          { widthPct: 16, color: '#b48ef8' },
        ],
        breakdown: [
          { label: '系统提示词', tokens: 4_100, color: '#4c8bf5' },
          { label: '工作室指南', tokens: 5_000, color: '#38c27c' },
          { label: '工具 Schema', tokens: 3_300, color: '#6ea8fe' },
          { label: '规则与技能', tokens: 2_400, color: '#b48ef8' },
        ],
      },
    },

    history: {
      periods: {
        today: {
          tokens: 412_000,
          conversations: 6,
          inputTokens: 238_000,
          outputTokens: 110_000,
          reasoningTokens: 64_000,
          cacheReadTokens: 2_900_000,
          calls: 96,
          costUsd: 4.12,
          weeklyQuotaPct: 31,
          poolQuota: [
            { label: 'Gemini', pct: 31 },
            { label: 'Claude/GPT', pct: 28 },
          ],
          activeDays: 1,
        },
        '7d': {
          tokens: 1_640_000,
          conversations: 19,
          inputTokens: 950_000,
          outputTokens: 412_000,
          reasoningTokens: 278_000,
          cacheReadTokens: 11_200_000,
          calls: 318,
          costUsd: 15.84,
          weeklyQuotaPct: 118,
          poolQuota: [
            { label: 'Gemini', pct: 118 },
            { label: 'Claude/GPT', pct: 109 },
          ],
          activeDays: 7,
        },
        '30d': {
          tokens: 5_200_000,
          conversations: 68,
          inputTokens: 3_000_000,
          outputTokens: 1_400_000,
          reasoningTokens: 800_000,
          cacheReadTokens: 34_500_000,
          calls: 1_182,
          costUsd: 50.67,
          weeklyQuotaPct: 377,
          poolQuota: [
            { label: 'Gemini', pct: 377 },
            { label: 'Claude/GPT', pct: 347 },
          ],
          activeDays: 26,
        },
        all: {
          tokens: 18_900_000,
          conversations: 214,
          inputTokens: 10_900_000,
          outputTokens: 5_100_000,
          reasoningTokens: 2_900_000,
          cacheReadTokens: 126_400_000,
          calls: 4_311,
          costUsd: 187.4,
          weeklyQuotaPct: 377,
          poolQuota: [
            { label: 'Gemini', pct: 377 },
            { label: 'Claude/GPT', pct: 347 },
          ],
          activeDays: 142,
        },
      },
      heat: {
        weekdays: ['日', '一', '二', '三', '四', '五', '六'],
        weeks: ['10/29', '11/1', '11/8', '11/15', '11/22'],
        levels: [
          [-1, -1, -1, -1, 3, 2, 2],
          [4, 1, 2, 4, 3, 4, 2],
          [2, 2, 3, 4, 3, 2, 4],
          [1, 2, 2, 4, 3, 3, 2],
          [1, 2, 2, 1, 3, 4, -1],
        ],
      },
      models: [
        {
          id: 'hm_opus',
          model: 'Claude Opus 4.6 (Thinking)',
          tokens: 1_800_000,
          weeklyQuotaPct: 296,
          costUsd: 30.65,
          inputPct: 40,
          cachePct: 45,
          outputPct: 9,
          reasoningPct: 6,
        },
        {
          id: 'hm_gpro',
          model: 'Gemini 3 Pro (High)',
          tokens: 1_500_000,
          weeklyQuotaPct: 320,
          costUsd: 11.89,
          inputPct: 32,
          cachePct: 58,
          outputPct: 7,
          reasoningPct: 3,
        },
        {
          id: 'hm_gflash',
          model: 'Gemini 3 Flash',
          tokens: 1_100_000,
          weeklyQuotaPct: 56.2,
          costUsd: 2.01,
          inputPct: 28,
          cachePct: 60,
          outputPct: 12,
          reasoningPct: 0,
        },
      ],
      sessionList: [
        {
          id: 'hs_1',
          title: 'os-pool 粘性信号量与租约续期',
          meta: '代码开发 · wt-os-pool · Codex',
          tokens: 482_000,
          costUsd: 6.12,
        },
        {
          id: 'hs_2',
          title: '春季发布会 60s · 主成片混剪',
          meta: '视频生产 · 画布 + 配音',
          tokens: 356_000,
          costUsd: 4.38,
        },
        {
          id: 'hs_3',
          title: '周期权重校准与 LOOCV 校验',
          meta: '代码开发 · wt-loocv · 待审',
          tokens: 271_000,
          costUsd: 3.05,
        },
        {
          id: 'hs_4',
          title: '浏览器接管 · 额度同步',
          meta: 'CEO 部门 · paused_handoff',
          tokens: 94_000,
          costUsd: 0.82,
        },
      ],
    },

    live: [
      {
        id: 'lv_ospool',
        title: 'os-pool 粘性信号量',
        subtitle: 'Codex · gpt-6.2-astra · 3 轮',
        space: 'code',
        source: 'codex',
        elapsed: '01:42',
        status: 'running',
      },
      {
        id: 'lv_voice',
        title: '配音 · 开场解说 3 句',
        subtitle: 'tts-edge · 春季发布会 60s',
        space: 'video',
        source: 'team',
        elapsed: '00:18',
        status: 'running',
      },
      {
        id: 'lv_loocv',
        title: '周期权重校准与 LOOCV',
        subtitle: 'Codex · gpt-6.2-sol · 待审',
        space: 'code',
        source: 'codex',
        elapsed: '00:54',
        status: 'review',
      },
      {
        id: 'lv_scan',
        title: '大仓只读扫库与链路追踪',
        subtitle: 'DSH · deepseek-v4.1-flash · read-only',
        space: 'code',
        source: 'dsh',
        elapsed: '00:31',
        status: 'running',
      },
    ],

    video: {
      projectId: 'spring-launch-60s',
      title: '春季发布会 60s',
      autosaveLabel: '自动保存',
      playheadSec: 7.5,
      totalSec: 8,
      nodes: [
        {
          id: 'cover_ref',
          label: '封面参考',
          kind: 'ref',
          x: 60,
          y: 150,
          w: 165,
          h: 112,
          badge: '建议参考',
          summary: '封面参考图 · 渐变钨丝琥珀主视觉',
        },
        {
          id: 'city_broll',
          label: '城市空镜',
          kind: 'ref',
          x: 295,
          y: 150,
          w: 170,
          h: 112,
          badge: '建议参考',
          summary: '城市空镜 · 胶片青色调',
        },
        {
          id: 'silhouette',
          label: '人物剪影',
          kind: 'ref',
          x: 535,
          y: 150,
          w: 155,
          h: 128,
          badge: '建议参考',
          summary: '人物剪影 · 正在生成中',
        },
        {
          id: 'script_final',
          label: '定稿脚本',
          kind: 'script',
          x: 60,
          y: 360,
          w: 205,
          h: 132,
          labelColor: '#E59A38',
          summary: '定稿脚本 · 开场 349 字 · 文稿',
        },
        {
          id: 'voice_over',
          label: '旁白配音',
          kind: 'voice',
          x: 300,
          y: 400,
          w: 165,
          h: 88,
          labelColor: '#38A39D',
          summary: '旁白配音 · 0:08 · 胶片青波形',
        },
        {
          id: 'main_cut',
          label: '主成片',
          kind: 'composition',
          x: 515,
          y: 400,
          w: 196,
          h: 124,
          labelColor: '#E59A38',
          sceneNodeId: 'comp_main_60s',
          summary: '主成片 · 4 层 · 30 fps · 00:08',
        },
      ],
      curves: [
        { id: 'cv1', d: 'M 225 220 C 260 220, 260 150, 300 150', dashed: true },
        { id: 'cv2', d: 'M 225 230 C 260 230, 260 210, 490 210 C 600 210, 620 340, 620 400', dashed: true },
        { id: 'cv3', d: 'M 465 210 C 495 210, 480 390, 515 410', dashed: true },
        { id: 'cv4', d: 'M 465 445 C 485 445, 495 445, 515 445', dashed: true, muted: true },
      ],
      assetGroups: [
        {
          id: 'ag_final',
          label: '成片 1',
          assets: [{ id: 'as_main', name: '主成片', used: true }],
        },
        {
          id: 'ag_voice',
          label: '配音 1',
          assets: [{ id: 'as_vo', name: '旁白配音', used: true }],
        },
        {
          id: 'ag_script',
          label: '文稿 3',
          assets: [
            { id: 'as_script', name: '定稿脚本', used: true },
            { id: 'as_open', name: '开场解说词', used: false },
            { id: 'as_story', name: '分镜时间表', used: false },
          ],
        },
        {
          id: 'ag_visual',
          label: '画面素材 3',
          assets: [
            { id: 'as_cover', name: '封面参考', used: true },
            { id: 'as_city', name: '城市空镜', used: true },
            { id: 'as_sil', name: '人物剪影', used: true },
          ],
        },
      ],
      drawCurves: [
        { id: 'dc1', from: 'cover_ref', to: 'city_broll' },
        { id: 'dc2', from: 'city_broll', to: 'main_cut' },
        { id: 'dc3', from: 'script_final', to: 'voice_over' },
        { id: 'dc4', from: 'voice_over', to: 'main_cut' },
      ],
    },

    code: {
      title: 'Meridian / wt-os-pool',
      fileFocus: 'crates/os-pool/src/semaphore.rs',
      prompt:
        '为 os-pool 信号量增加账号粘性租约，连续 3 轮优先复用同一 Codex 账号以维持 KV Cache 命中率。',
      workedSummary: '已工作 14.2s · 3 个步骤',
      workedMeta: '2 读取 · 1 测试通过',
      workedSteps: [
        { id: 'w1', text: 'READ crates/os-pool/src/semaphore.rs (lines 1-140)' },
        { id: 'w2', text: 'EDIT crates/os-pool/src/semaphore.rs (+70 -6)' },
        { id: 'w3', text: 'RUN  cargo test -p os-pool -- sticky_lease  (12 passed, 0 failed)', tone: 'ok' },
      ],
      pty: {
        label: 'PTY 终端 · powershell · D:\\Code\\Agent\\Meridian\\.worktrees\\wt-os-pool',
        status: 'cargo test — exit 0',
        lines: [
          '$ cargo test -p os-pool -- sticky_lease',
          '   Compiling os-pool v0.1.0 (D:\\Code\\Agent\\Meridian\\.worktrees\\wt-os-pool)',
          '    Finished `test` profile [unoptimized + debuginfo] target(s) in 6.41s',
          '     Running tests/sticky.rs (target/debug/deps/sticky-8f2c1a)',
          'test sticky_priority_preserves_thread_affinity ... ok',
          'test sticky_lease_expires_and_falls_back ... ok',
          'test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out',
        ],
      },
    },

    roles: [
      {
        id: 'role_main',
        roleId: 'video_director',
        dot: 'ok',
        title: 'main-daily · 全栈日常主力与实机验收',
        subtitle: 'Antigravity 主控 · 需求拆解、界面交互与跨模块合流',
      },
      {
        id: 'role_hardfix',
        roleId: 'rust_architect',
        dot: 'warn',
        title: 'hard-fix · 跨模块疑难与并发状态机',
        subtitle: 'codex @ codex-native (gpt-6.2-astra · max) · workspace-write',
      },
      {
        id: 'role_review',
        roleId: 'code_reviewer',
        dot: 'idle',
        title: 'code-review · 核心 Diff 终审与深度审计',
        subtitle: 'codex @ codex-native (gpt-6.2-sol · max) · read-only',
      },
      {
        id: 'role_research',
        roleId: 'voice_actor',
        dot: 'idle',
        title: 'research-dsh · 大仓只读扫库与链路追踪',
        subtitle: 'dsh @ workbuddy-dkqo (deepseek-v4.1-flash · max) · read-only',
      },
    ],

    cleanup: [
      {
        id: 'cl_worktrees',
        title: '已合入 Worktree 隔离副本 (3 项)',
        detail: '512 MB · crates 临时构建产物',
        bytesMb: 512,
      },
      {
        id: 'cl_frames',
        title: '浏览器截屏临时帧缓存',
        detail: '242 MB · 7 天前已过期帧',
        bytesMb: 242,
      },
    ],

    videoSceneNodes: [
      {
        id: 'comp_main_60s',
        label: '主合成 · comp_main_60s',
        kind: 'composition',
        start_sec: 0,
        duration_sec: 60,
        track: 1,
        lease_holder: null,
        status: 'ready',
      },
      {
        id: 'shot_01_hero',
        label: '分镜 01 · 产品主视觉 (Ark)',
        kind: 'generation',
        start_sec: 0,
        duration_sec: 12.5,
        track: 1,
        lease_holder: null,
        status: 'ready',
      },
      {
        id: 'voice_intro',
        label: '配音 · 开场解说 3 句',
        kind: 'voice',
        start_sec: 1.2,
        duration_sec: 18.4,
        track: 2,
        lease_holder: 'thr_vid_sub_voice',
        status: 'locked',
      },
      {
        id: 'shot_03_broll',
        label: '分镜 03 · B-Roll (待核对 Ambiguous)',
        kind: 'generation',
        start_sec: 12.5,
        duration_sec: 15,
        track: 1,
        lease_holder: null,
        status: 'dirty',
      },
      {
        id: 'layer_endcard',
        label: '片尾字幕 · 钨丝琥珀定版',
        kind: 'media',
        start_sec: 48,
        duration_sec: 12,
        track: 3,
        lease_holder: null,
        status: 'ready',
      },
    ],

    codeDiffs: [
      {
        worktree_id: 'wt-os-pool',
        branch: 'feat/os-pool-sticky-semaphore',
        file_path: 'crates/os-pool/src/semaphore.rs',
        additions: 70,
        deletions: 6,
        status: 'modified',
        hunk: `@@ -42,6 +42,12 @@ impl StickyPoolSemaphore {
-    let slot = self.pick_least_loaded()?;
+    let slot = match self.sticky_lease.get(&session_key) {
+        Some(lease) if lease.is_healthy_and_within_ttl(now) => lease.slot(),
+        _ => self.pick_least_loaded_preserving_cache(session_key)?,
+    };
     Ok(Permit::new(slot, session_key))`,
      },
    ],

    modelOptions: ['gpt-5.4', 'gpt-5.4-mini', 'gpt-6.2-astra', 'gpt-6.2-sol', 'gemini-3-pro'],
    effortOptions: ['Low', 'Medium', 'High', 'Max'],
    routeOptions: ['@自动矩阵', '@视频导演', '@代码架构', '@配音子员工'],
    assistantSuggestions: [
      '润色「定稿脚本」开场文案',
      '优化「主成片」节奏与转场',
      '核对 B-Roll 镜头 03 生成状态',
    ],
  };
}
