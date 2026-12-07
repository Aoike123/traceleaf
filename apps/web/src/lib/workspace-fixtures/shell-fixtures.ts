/**
 * Shell, Overview, Code Studio, and System stage preview fixtures.
 * Preserves the left-rail navigation entries and strict output/reasoning token separation.
 */
import type {
  CleanupItemFixture,
  CodeFixture,
  LeftRailFixture,
  OverviewFixture,
  RoleFixture,
} from './types.ts';
import type { CodeDiffFile, VideoSceneNode } from '../../contracts/os.ts';

export function createLeftRailFixture(): LeftRailFixture {
  return {
    topNav: [
      { space: 'code', label: '代码工作区', badge: { kind: 'count' } },
      { space: 'assets', label: '片库', badge: { kind: 'none' } },
      { space: 'workshop', label: '做法库', badge: { kind: 'none' } },
      { space: 'strategy', label: '分工与策略', badge: { kind: 'none' } },
      { space: 'engines', label: '引擎与模型', badge: { kind: 'none' } },
      { space: 'settings', label: '偏好设置', badge: { kind: 'none' } },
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
  };
}

export function createOverviewFixture(): OverviewFixture {
  return {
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
      { id: 'user', label: '用户消息', tokens: 14_300, share: 1.4, color: 'var(--c-user)', shape: 'dot', group: 0 },
      { id: 'agent', label: '智能体回复', tokens: 40_200, share: 4.0, color: 'var(--c-agent)', shape: 'dot', group: 0 },
      { id: 'tool', label: '工具调用', tokens: 75_200, share: 7.5, color: 'var(--c-tool)', shape: 'dot', group: 0 },
      { id: 'system', label: '系统提示词', tokens: 2_400, share: 0.2, color: 'var(--c-system)', shape: 'square', group: 1 },
      { id: 'systool', label: '系统工具', tokens: 2_800, share: 0.3, color: 'var(--c-system)', shape: 'square', group: 1 },
      { id: 'custom', label: '规则与技能', tokens: 9_200, share: 0.9, color: 'var(--c-custom)', shape: 'square', group: 1 },
      { id: 'free', label: '剩余空间', tokens: 855_900, share: 85.6, color: 'transparent', shape: 'ring', group: 2 },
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
  };
}

export function createCodeFixture(): CodeFixture {
  return {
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
      label: '命令运行记录 · powershell · D:\\Code\\Agent\\Meridian\\.worktrees\\wt-os-pool',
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
  };
}

export function createSystemFixtures(): {
  roles: RoleFixture[];
  cleanup: CleanupItemFixture[];
  videoSceneNodes: VideoSceneNode[];
  codeDiffs: CodeDiffFile[];
} {
  return {
    roles: [
      {
        id: 'role_main',
        roleId: 'video_director',
        dot: 'ok',
        title: '日常统筹助手',
        subtitle: '负责拆解需求、协调界面修改与最终效果验收',
      },
      {
        id: 'role_hardfix',
        roleId: 'rust_architect',
        dot: 'warn',
        title: '疑难问题攻坚',
        subtitle: '专攻跨模块复杂故障、并发锁与底层状态问题（可改代码）',
      },
      {
        id: 'role_review',
        roleId: 'code_reviewer',
        dot: 'idle',
        title: '代码终审与安全排查',
        subtitle: '在合并前检查重大改动，排查安全与并发隐患（只读检查）',
      },
      {
        id: 'role_research',
        roleId: 'voice_actor',
        dot: 'idle',
        title: '大项目快速调研',
        subtitle: '快速扫读全仓代码、定位调用关系与分析报错日志（只读检查）',
      },
    ],
    cleanup: [
      {
        id: 'cl_worktrees',
        title: '已合并的临时开发副本（3 项）',
        detail: '512 MB · 历史编译与打包缓存',
        bytesMb: 512,
      },
      {
        id: 'cl_frames',
        title: '浏览器协助产生的临时截图',
        detail: '242 MB · 7 天前的过期画面缓存',
        bytesMb: 242,
      },
    ],
    videoSceneNodes: [
      { id: 'comp_main_60s', label: '主合成 · comp_main_60s', kind: 'composition', start_sec: 0, duration_sec: 60, track: 1, lease_holder: null, status: 'ready' },
      { id: 'shot_01_hero', label: '分镜 01 · 产品主视觉 (Ark)', kind: 'generation', start_sec: 0, duration_sec: 12.5, track: 1, lease_holder: null, status: 'ready' },
      { id: 'voice_intro', label: '配音 · 开场解说 3 句', kind: 'voice', start_sec: 1.2, duration_sec: 18.4, track: 2, lease_holder: 'thr_vid_sub_voice', status: 'locked' },
      { id: 'shot_03_broll', label: '分镜 03 · B-Roll (待核对 Ambiguous)', kind: 'generation', start_sec: 12.5, duration_sec: 15, track: 1, lease_holder: null, status: 'dirty' },
      { id: 'layer_endcard', label: '片尾字幕 · 钨丝琥珀定版', kind: 'media', start_sec: 48, duration_sec: 12, track: 3, lease_holder: null, status: 'ready' },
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
  };
}
