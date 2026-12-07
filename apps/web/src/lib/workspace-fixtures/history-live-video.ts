/**
 * History, Live sessions, and Video Studio canvas preview fixtures.
 */
import type { HistoryFixture, LiveSessionFixture, VideoFixture } from './types.ts';

export function createHistoryFixture(): HistoryFixture {
  return {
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
        meta: '研发主管审批 · paused_handoff',
        tokens: 94_000,
        costUsd: 0.82,
      },
    ],
  };
}

export function createLiveSessionsFixture(): LiveSessionFixture[] {
  return [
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
  ];
}

export function createVideoFixture(): VideoFixture {
  return {
    projectId: 'spring-launch-60s',
    title: '春季发布会 60s',
    autosaveLabel: '自动保存',
    playheadSec: 7.5,
    totalSec: 8,
    nodes: [
      { id: 'cover_ref', label: '封面参考', kind: 'ref', x: 60, y: 150, w: 165, h: 112, badge: '建议参考', summary: '封面参考图 · 渐变钨丝琥珀主视觉' },
      { id: 'city_broll', label: '城市空镜', kind: 'ref', x: 295, y: 150, w: 170, h: 112, badge: '建议参考', summary: '城市空镜 · 胶片青色调' },
      { id: 'silhouette', label: '人物剪影', kind: 'ref', x: 535, y: 150, w: 155, h: 128, badge: '建议参考', summary: '人物剪影 · 正在生成中' },
      { id: 'script_final', label: '定稿脚本', kind: 'script', x: 60, y: 360, w: 205, h: 132, labelColor: 'var(--accent)', summary: '定稿脚本 · 开场 349 字 · 文稿' },
      { id: 'voice_over', label: '旁白配音', kind: 'voice', x: 300, y: 400, w: 165, h: 88, labelColor: 'var(--ok)', summary: '旁白配音 · 0:08 · 胶片青波形' },
      { id: 'main_cut', label: '主成片', kind: 'composition', x: 515, y: 400, w: 196, h: 124, labelColor: 'var(--accent)', sceneNodeId: 'comp_main_60s', summary: '主成片 · 4 层 · 30 fps · 00:08' },
    ],
    curves: [
      { id: 'cv1', d: 'M 225 220 C 260 220, 260 150, 300 150', dashed: true },
      { id: 'cv2', d: 'M 225 230 C 260 230, 260 210, 490 210 C 600 210, 620 340, 620 400', dashed: true },
      { id: 'cv3', d: 'M 465 210 C 495 210, 480 390, 515 410', dashed: true },
      { id: 'cv4', d: 'M 465 445 C 485 445, 495 445, 515 445', dashed: true, muted: true },
    ],
    assetGroups: [
      { id: 'ag_final', label: '成片 1', assets: [{ id: 'as_main', name: '主成片', used: true }] },
      { id: 'ag_voice', label: '配音 1', assets: [{ id: 'as_vo', name: '旁白配音', used: true }] },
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
  };
}
