/**
 * Quota meter, cycle history bar chart, drill-down segments, and static prompt budget fixtures.
 */
import type { CycleDrillFixture, QuotaAccountFixture, QuotaFixture } from './types.ts';

function makeDrill(
  columnId: string,
  dateLabel: string,
  window: string,
  meanUsd: number,
  surgeFactor: string,
  spentUsd: number,
  usagePct: number,
  heights: [number, number, number, number, number, number],
  surgeIndex?: number,
): CycleDrillFixture {
  return {
    columnId,
    dateLabel,
    window,
    meanUsd,
    baselineUsd: 4.44,
    surgeFactor,
    spentUsd,
    usagePct,
    segments: heights.map((heightPx, idx) => ({
      id: `s${idx + 1}`,
      heightPx,
      surge: idx === surgeIndex,
    })),
  };
}

const nov7 = (id: string) =>
  makeDrill(id, '11/7', '11/7 09:20–11:05', 5.12, '×1.1', 1.14, 16, [22, 30, 26, 34, 20, 18]);
const nov14 = (id: string) =>
  makeDrill(id, '11/14', '11/14 13:40–15:10', 4.78, '×1.2', 1.32, 19, [20, 28, 36, 24, 30, 22]);
const nov18 = (id: string) =>
  makeDrill(id, '11/18', '11/18 14:10–16:40', 6.55, '×1.6', 1.82, 24, [28, 40, 64, 36, 44, 22], 2);
const nov25 = (id: string) =>
  makeDrill(id, '11/25', '11/25 10:05–12:30', 7.9, '×1.4', 2.06, 28, [34, 46, 38, 52, 30, 26], 3);
const sep30 = (id: string, dateLabel: string, window: string) =>
  makeDrill(id, dateLabel, window, 4.02, '×1.0', 0.92, 12, [18, 24, 22, 26, 20, 16]);
const oct14 = (id: string, dateLabel: string, window: string) =>
  makeDrill(id, dateLabel, window, 7.4, '×1.5', 1.96, 27, [30, 38, 58, 42, 34, 24], 2);

const ACCOUNTS: QuotaAccountFixture[] = [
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
];

const C_ACCENT_32 = 'color-mix(in srgb, var(--accent) 32%, transparent)';
const C_ACCENT_40 = 'color-mix(in srgb, var(--accent) 40%, transparent)';
const C_ACCENT_45 = 'color-mix(in srgb, var(--accent) 45%, transparent)';
const C_ACCENT_55 = 'color-mix(in srgb, var(--accent) 55%, transparent)';
const C_ACCENT_78 = 'color-mix(in srgb, var(--accent) 78%, transparent)';
const C_OK_30 = 'color-mix(in srgb, var(--ok) 30%, transparent)';

export function createQuotaFixture(): QuotaFixture {
  return {
    accounts: structuredClone(ACCOUNTS),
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
          { id: 'c6', label: '11/7', clickable: true, cells: [null, C_ACCENT_55, C_ACCENT_45] },
          { id: 'c7', label: '11/14', clickable: true, cells: [null, C_OK_30, C_ACCENT_32] },
          { id: 'c8', label: '11/18', clickable: true, cells: ['var(--crit-soft)', '#4c8df6', 'var(--t-user)'] },
          { id: 'c9', label: '11/25', clickable: true, cells: [null, C_ACCENT_78, C_ACCENT_78] },
        ],
        drills: {
          c6: nov7('c6'),
          c7: nov14('c7'),
          c8: nov18('c8'),
          c9: nov25('c9'),
        },
      },
      quarter: {
        peakUsd: 15.2,
        currentUsd: 11.36,
        deltaPct: -25.3,
        deltaTone: 'crit',
        columns: [
          { id: 'q0', label: null, clickable: false, cells: [null, null, null] },
          { id: 'q1', label: '9/30', clickable: true, cells: [null, C_ACCENT_40, C_ACCENT_40] },
          { id: 'q2', label: '10/7', clickable: true, cells: [null, C_OK_30, C_ACCENT_55] },
          { id: 'q3', label: '10/14', clickable: true, cells: [null, '#4c8df6', C_ACCENT_78] },
          { id: 'q4', label: '10/21', clickable: true, cells: [null, C_ACCENT_32, C_ACCENT_55] },
          { id: 'q5', label: '10/28', clickable: true, cells: [null, C_ACCENT_55, C_ACCENT_78] },
          { id: 'q6', label: '11/7', clickable: true, cells: [null, C_ACCENT_55, C_ACCENT_45] },
          { id: 'q7', label: '11/14', clickable: true, cells: [null, C_OK_30, C_ACCENT_32] },
          { id: 'q8', label: '11/18', clickable: true, cells: ['var(--crit-soft)', '#4c8df6', 'var(--t-user)'] },
          { id: 'q9', label: '11/25', clickable: true, cells: [null, C_ACCENT_78, C_ACCENT_78] },
        ],
        drills: {
          q1: sep30('q1', '9/30', '9/30 08:15–10:40'),
          q2: makeDrill('q2', '10/7', '10/7 11:00–13:20', 4.65, '×1.1', 1.08, 15, [22, 30, 28, 32, 24, 18]),
          q3: oct14('q3', '10/14', '10/14 15:05–17:45'),
          q4: makeDrill('q4', '10/21', '10/21 09:30–11:15', 5.3, '×1.2', 1.24, 17, [24, 32, 30, 36, 26, 20]),
          q5: makeDrill('q5', '10/28', '10/28 13:10–16:00', 6.9, '×1.4', 1.71, 23, [28, 44, 40, 56, 32, 24], 3),
          q6: nov7('q6'),
          q7: nov14('q7'),
          q8: nov18('q8'),
          q9: nov25('q9'),
        },
      },
      all: {
        peakUsd: 18.6,
        currentUsd: 14.02,
        deltaPct: -24.6,
        deltaTone: 'crit',
        columns: [
          { id: 'a0', label: '6/2', clickable: true, cells: [null, null, null] },
          { id: 'a1', label: '7/7', clickable: true, cells: [null, C_ACCENT_32, C_ACCENT_32] },
          { id: 'a2', label: '8/4', clickable: true, cells: [null, C_OK_30, C_ACCENT_45] },
          { id: 'a3', label: '9/1', clickable: true, cells: [null, '#4c8df6', C_ACCENT_78] },
          { id: 'a4', label: '9/29', clickable: true, cells: [null, C_ACCENT_40, C_ACCENT_40] },
          { id: 'a5', label: '10/13', clickable: true, cells: [null, '#4c8df6', C_ACCENT_78] },
          { id: 'a6', label: '11/7', clickable: true, cells: [null, C_ACCENT_55, C_ACCENT_45] },
          { id: 'a7', label: '11/14', clickable: true, cells: [null, C_OK_30, C_ACCENT_32] },
          { id: 'a8', label: '11/18', clickable: true, cells: ['var(--crit-soft)', '#4c8df6', 'var(--t-user)'] },
          { id: 'a9', label: '11/25', clickable: true, cells: [null, C_ACCENT_78, C_ACCENT_78] },
        ],
        drills: {
          a0: makeDrill('a0', '6/2', '6/2 10:00–10:25', 2.1, '×0.6', 0.38, 5, [12, 14, 10, 16, 12, 10]),
          a1: makeDrill('a1', '7/7', '7/7 09:00–11:30', 3.4, '×0.9', 0.74, 10, [16, 20, 24, 18, 22, 14]),
          a2: makeDrill('a2', '8/4', '8/4 14:20–16:05', 4.1, '×1.0', 0.95, 13, [20, 26, 24, 30, 22, 18]),
          a3: makeDrill('a3', '9/1', '9/1 16:00–18:30', 8.4, '×1.7', 2.34, 31, [32, 48, 66, 44, 36, 28], 2),
          a4: sep30('a4', '9/29', '9/29 08:15–10:40'),
          a5: oct14('a5', '10/13', '10/13 15:05–17:45'),
          a6: nov7('a6'),
          a7: nov14('a7'),
          a8: nov18('a8'),
          a9: nov25('a9'),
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
        { widthPct: 28, color: 'var(--t-agent)' },
        { widthPct: 34, color: 'var(--q-high)' },
        { widthPct: 22, color: 'var(--t-user)' },
        { widthPct: 16, color: 'var(--t-custom)' },
      ],
      breakdown: [
        { label: '系统提示词', tokens: 4_100, color: 'var(--t-agent)' },
        { label: '工作室指南', tokens: 5_000, color: 'var(--q-high)' },
        { label: '工具 Schema', tokens: 3_300, color: 'var(--t-user)' },
        { label: '规则与技能', tokens: 2_400, color: 'var(--t-custom)' },
      ],
    },
  };
}
