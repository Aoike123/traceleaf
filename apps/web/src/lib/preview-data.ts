import type {
  AttentionItem,
  CodeDiffFile,
  ContextBreakdown,
  ExecutionTrack,
  FollowupItem,
  LlmCallTelemetry,
  MediaJobTelemetry,
  PoolEndpoint,
  QuotaCycleSnapshot,
  ResourceLease,
  RoleRoute,
  RoutingStrategy,
  SopMethod,
  ThreadNode,
  ThreadRecord,
  VideoSceneNode,
  WorkflowRecord,
  WorkspaceRecord,
  CeoDigest, DeptTicket, LegacyInventory, McnAccount, PlaybookLaunchRequest, PlaybookRun,
  ProfileTierId, QaGateReport, RenderJob, RolloutAction, UnifiedMethod,
} from '../contracts/os.ts';
import { BUILTIN_METHODS, diffMethodVersions, versionForLaunch } from './playbook-resolver.ts';

export interface PreviewAppState {
  workspaces: WorkspaceRecord[];
  threads: ThreadRecord[];
  nodes: ThreadNode[];
  endpoints: PoolEndpoint[];
  roleRoutes: RoleRoute[];
  poolStrategies: Record<string, RoutingStrategy>;
  autoWakeEnabled: boolean;
  llmCalls: LlmCallTelemetry[];
  mediaJobs: MediaJobTelemetry[];
  quotaCycles: QuotaCycleSnapshot[];
  leases: ResourceLease[];
  attentions: AttentionItem[];
  workflows: WorkflowRecord[];
  sopMethods: SopMethod[];
  followups: FollowupItem[];
  videoNodes: VideoSceneNode[];
  codeDiffs: CodeDiffFile[];
  renderLimit: number;
  renderActive: number;
  renderQueued: number;
}

const NOW = Date.now();
const HOUR = 3600 * 1000;

export const INITIAL_CONTEXT_BREAKDOWN: ContextBreakdown = {
  context_window: 200_000,
  total_tokens: 92_400,
  system_prompt: 5_200,
  studio_guide: 4_100,
  studio_state: 8_600,
  tools_schema: 11_400,
  skills_sop: 3_800,
  subagents: 4_200,
  chat_history: 41_900,
  tool_results: 13_200,
};

export const DRIVER_IDS = [
  'custom',
  'openai-compatible',
  'openrouter',
  'fal',
  'replicate',
  'dashscope',
  'ark',
  'minimax',
] as const;

export function createInitialPreviewState(): PreviewAppState {
  const videoMethod = BUILTIN_METHODS.find((m) => m.scope === 'video')!;
  const videoVersion = videoMethod.versions.find((v) => v.version === videoMethod.active_version)!;
  const trackVideo: ExecutionTrack = {
    track: 'native',
    pool_id: 'pool_api_sticky',
    model: 'gpt-5.4',
    reasoning_effort: 'high',
  };
  const trackCode: ExecutionTrack = {
    track: 'external_cli',
    backend: 'codex',
    pool_id: 'pool_codex_oauth',
    model: 'gpt-6.2-astra',
    reasoning_effort: 'max',
  };

  return {
    workspaces: [
      {
        id: 'ws_vid_mv',
        studio_id: 'video',
        root_path: 'D:\\Output Project\\spring-launch-mv',
        display_name: 'spring-launch-mv',
        fingerprint: 'sha256:9f2c11ab',
        created_at_ms: NOW - 48 * HOUR,
        last_opened_ms: NOW - 5 * 60_000,
      },
      {
        id: 'ws_code_meridian',
        studio_id: 'code',
        root_path: 'D:\\Code\\Agent\\Meridian',
        display_name: 'Meridian',
        fingerprint: 'git:02dfdf3',
        created_at_ms: NOW - 72 * HOUR,
        last_opened_ms: NOW - 2 * 60_000,
      },
    ],
    threads: [
      {
        id: 'thr_vid_main',
        workspace_id: 'ws_vid_mv',
        studio_id: 'video',
        parent_thread_id: null,
        role_id: 'video_director',
        title: '主成片：春季发布会 60s 混剪',
        active_leaf_id: 'node_v3',
        track: trackVideo,
        ext_session_id: null,
        isolation_ref: 'ws_vid_mv',
        status: 'idle',
        archived: false,
        created_at_ms: NOW - 6 * HOUR,
        updated_at_ms: NOW - 4 * 60_000,
      },
      {
        id: 'thr_vid_sub_voice',
        workspace_id: 'ws_vid_mv',
        studio_id: 'video',
        parent_thread_id: 'thr_vid_main',
        role_id: 'voice_actor',
        title: '子员工：逐句配音与停顿校准',
        active_leaf_id: 'node_vs1',
        track: trackVideo,
        ext_session_id: null,
        isolation_ref: 'video:node:voice_intro',
        status: 'running',
        archived: false,
        created_at_ms: NOW - 2 * HOUR,
        updated_at_ms: NOW - 60_000,
      },
      {
        id: 'thr_code_wt1',
        workspace_id: 'ws_code_meridian',
        studio_id: 'code',
        parent_thread_id: null,
        role_id: 'rust_architect',
        title: 'Worktree #1：os-pool 粘性路由与信号量',
        active_leaf_id: 'node_c2',
        track: trackCode,
        ext_session_id: 'codex_sess_881a',
        isolation_ref: 'wt-os-pool-sem',
        status: 'idle',
        archived: false,
        created_at_ms: NOW - 4 * HOUR,
        updated_at_ms: NOW - 9 * 60_000,
      },
      {
        id: 'thr_code_wt2',
        workspace_id: 'ws_code_meridian',
        studio_id: 'code',
        parent_thread_id: 'thr_code_wt1',
        role_id: 'code_reviewer',
        title: 'Worktree #2：telemetry LOOCV 权重校验',
        active_leaf_id: 'node_c3',
        track: trackCode,
        ext_session_id: 'codex_sess_902b',
        isolation_ref: 'wt-telemetry-loocv',
        status: 'blocked',
        archived: false,
        created_at_ms: NOW - 90 * 60_000,
        updated_at_ms: NOW - 15 * 60_000,
      },
    ],
    nodes: [
      {
        id: 'node_v1',
        thread_id: 'thr_vid_main',
        parent_node_id: null,
        turn_seq: 1,
        kind: 'message',
        payload: {
          role: 'user',
          text: '把片头 00:00-00:12 的节奏收紧到 120BPM，并把配音句 #2 换成沉稳男声后同步合成时间线。',
          focus_label: '主合成 · comp_main_60s',
        },
        created_at_ms: NOW - 40 * 60_000,
      },
      {
        id: 'node_v2',
        thread_id: 'thr_vid_main',
        parent_node_id: 'node_v1',
        turn_seq: 1,
        kind: 'message',
        payload: {
          role: 'assistant',
          text: '已完成主合成片头 3 个分镜的节拍对齐，并为 `voice_intro` 申请了节点写租约，派发配音子员工并行生成样音。',
          track_label: 'Track A · NativeLoop (gpt-5.4)',
          cost_usd: 0.0482,
          tokens_summary: 'in 12.4k · out 640 · reason 910',
          worked_steps: [
            {
              id: 'ws_1',
              kind: 'reasoning',
              title: '评估兄弟节点并发安全边界',
              detail: '视频部并发仅对 voice_intro 申请 ResourceLease，不锁住 shot_02 视觉生成节点。',
              duration_ms: 420,
              ok: true,
            },
            {
              id: 'ws_2',
              kind: 'tool_call',
              title: 'vw_composition_patch (comp_main_60s)',
              detail: '调整片头转场时长 0.45s -> 0.25s，写入纯项目目录零隐藏文件。',
              duration_ms: 195,
              wrote_targets: ['canvas.json', 'compositions/main.tsx'],
              ok: true,
            },
            {
              id: 'ws_3',
              kind: 'state_delta',
              title: '<studio_state_delta> 状态哈希更新',
              detail: 'state_hash=a41e8c02 · 触发下游成片导出脏标提醒',
              ok: true,
            },
          ],
        },
        created_at_ms: NOW - 38 * 60_000,
      },
      {
        id: 'node_v3',
        thread_id: 'thr_vid_main',
        parent_node_id: 'node_v2',
        turn_seq: 2,
        kind: 'message',
        payload: {
          role: 'user',
          text: '保留这版剪辑，同时把片尾字幕放大 10% 并做一次导出前预检。',
          focus_label: '片尾字幕 · layer_endcard',
        },
        created_at_ms: NOW - 10 * 60_000,
      },
      {
        id: 'node_vs1',
        thread_id: 'thr_vid_sub_voice',
        parent_node_id: null,
        turn_seq: 1,
        kind: 'message',
        payload: {
          role: 'assistant',
          text: '正在持租约 `video:node:voice_intro` 重新合成第 2 句配音（MiniMax Speech-02），保持前后句 `gapAfter=0.25s` 不变。',
          track_label: 'Track A · NativeLoop (gpt-5.4)',
          cost_usd: 0.019,
          tokens_summary: 'in 5.1k · out 310 · reason 420',
          worked_steps: [
            {
              id: 'wsv_1',
              kind: 'tool_call',
              title: 'vw_voice_update (voice_intro)',
              detail: '绑定托管音色 timbre_anchor_male_01，已写入跨进程认领锁。',
              duration_ms: 310,
              wrote_targets: ['nodes/voice_intro.json'],
              ok: true,
            },
          ],
        },
        created_at_ms: NOW - 3 * 60_000,
      },
      {
        id: 'node_c1',
        thread_id: 'thr_code_wt1',
        parent_node_id: null,
        turn_seq: 1,
        kind: 'message',
        payload: {
          role: 'user',
          text: '在独立 Git Worktree 中实现 `PoolRouter` 的 StickyPriority 选路和 Semaphore Drop 自动归还单测。',
          focus_label: 'crates/os-pool/src/lib.rs',
        },
        created_at_ms: NOW - 30 * 60_000,
      },
      {
        id: 'node_c2',
        thread_id: 'thr_code_wt1',
        parent_node_id: 'node_c1',
        turn_seq: 1,
        kind: 'message',
        payload: {
          role: 'assistant',
          text: '已在 worktree `wt-os-pool-sem` 完成信号量租约与 429 冷却状态机草案，Scoped MCP Gate 已拦截外部越权写并在 Turn 末完成验证。',
          track_label: 'Track B · Codex app-server (gpt-6.2-astra)',
          cost_usd: 0.142,
          tokens_summary: 'in 28.4k · out 1.4k · reason 2.8k',
          worked_steps: [
            {
              id: 'wsc_1',
              kind: 'tool_call',
              title: 'code_edit (crates/os-pool/src/router.rs)',
              detail: 'Scoped MCP Gate 放行 worktree 内写入，Turn 末自动 verify_edits 通过。',
              duration_ms: 680,
              wrote_targets: ['crates/os-pool/src/router.rs', 'crates/os-pool/tests/sticky.rs'],
              ok: true,
            },
          ],
        },
        created_at_ms: NOW - 20 * 60_000,
      },
      {
        id: 'node_c3',
        thread_id: 'thr_code_wt2',
        parent_node_id: null,
        turn_seq: 1,
        kind: 'message',
        payload: {
          role: 'assistant',
          text: '等待 CEO 对 `wt-telemetry-loocv` 合流前的 Ridge 正则系数变更进行最终拍板。',
          track_label: 'Track B · Codex app-server (gpt-6.2-astra)',
        },
        created_at_ms: NOW - 15 * 60_000,
      },
    ],
    endpoints: [
      {
        id: 'ep_openai_primary',
        pool_id: 'pool_api_sticky',
        endpoint_kind: {
          kind: 'llm_api',
          protocol: 'openai_responses',
          base_url: 'https://api.openai.com/v1',
        },
        credential_ref: 'keychain:meridian/openai_main',
        models: ['gpt-5.4', 'gpt-5.4-mini'],
        weight: 100,
        max_concurrency: 6,
        enabled: true,
        active_permits: 2,
        avg_latency_ms: 410,
      },
      {
        id: 'ep_anthropic_backup',
        pool_id: 'pool_api_sticky',
        endpoint_kind: {
          kind: 'llm_api',
          protocol: 'anthropic_messages',
          base_url: 'https://api.anthropic.com/v1',
        },
        credential_ref: 'keychain:meridian/anthropic_main',
        models: ['claude-sonnet-4.6', 'claude-opus-4.6'],
        weight: 80,
        max_concurrency: 4,
        enabled: true,
        active_permits: 1,
        avg_latency_ms: 520,
      },
      {
        id: 'ep_gemini_direct',
        pool_id: 'pool_api_sticky',
        endpoint_kind: {
          kind: 'llm_api',
          protocol: 'google_generative_ai',
          base_url: 'https://generativelanguage.googleapis.com/v1beta',
        },
        credential_ref: 'keychain:meridian/gemini_direct',
        models: ['gemini-3-pro', 'gemini-3-flash'],
        weight: 60,
        max_concurrency: 8,
        enabled: true,
        active_permits: 0,
        avg_latency_ms: 330,
      },
      {
        id: 'ep_codex_acct_1',
        pool_id: 'pool_codex_oauth',
        endpoint_kind: {
          kind: 'cli_oauth',
          backend: 'codex',
          isolated_home: '~/.meridian/homes/codex-acct-1',
          account_id: 'acct_plus_alpha',
        },
        credential_ref: 'home:codex-acct-1/auth.json',
        models: ['gpt-6.2-astra', 'gpt-6.2-sol'],
        weight: 100,
        max_concurrency: 3,
        enabled: true,
        active_permits: 1,
        avg_latency_ms: 590,
      },
      {
        id: 'ep_codex_acct_2',
        pool_id: 'pool_codex_oauth',
        endpoint_kind: {
          kind: 'cli_oauth',
          backend: 'codex',
          isolated_home: '~/.meridian/homes/codex-acct-2',
          account_id: 'acct_plus_beta',
        },
        credential_ref: 'home:codex-acct-2/auth.json',
        models: ['gpt-6.2-astra', 'gpt-6.2-sol'],
        weight: 90,
        max_concurrency: 3,
        enabled: true,
        active_permits: 0,
        avg_latency_ms: 620,
      },
      {
        id: 'ep_media_ark',
        pool_id: 'pool_media_drivers',
        endpoint_kind: {
          kind: 'media_driver',
          driver_id: 'ark',
          base_url: 'https://ark.cn-beijing.volces.com/api/v3',
        },
        credential_ref: 'keychain:meridian/ark_volc',
        models: ['doubao-seedance-1.5', 'doubao-seedream-3.0'],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
        active_permits: 0,
        avg_latency_ms: 1450,
      },
      {
        id: 'ep_media_minimax',
        pool_id: 'pool_media_drivers',
        endpoint_kind: {
          kind: 'media_driver',
          driver_id: 'minimax',
          base_url: 'https://api.minimaxi.com/v1',
        },
        credential_ref: 'keychain:meridian/minimax_tts',
        models: ['speech-02-hd', 'video-01'],
        weight: 100,
        max_concurrency: 3,
        enabled: true,
        active_permits: 1,
        avg_latency_ms: 780,
      },
    ],
    roleRoutes: [
      {
        role_id: 'video_director',
        studio_id: 'video',
        primary_pool_id: 'pool_api_sticky',
        fallback_pool_ids: ['pool_codex_oauth'],
      },
      {
        role_id: 'voice_actor',
        studio_id: 'video',
        primary_pool_id: 'pool_media_drivers',
        fallback_pool_ids: [],
      },
      {
        role_id: 'rust_architect',
        studio_id: 'code',
        primary_pool_id: 'pool_codex_oauth',
        fallback_pool_ids: ['pool_api_sticky'],
      },
      {
        role_id: 'code_reviewer',
        studio_id: 'code',
        primary_pool_id: 'pool_codex_oauth',
        fallback_pool_ids: ['pool_api_sticky'],
      },
    ],
    poolStrategies: {
      pool_api_sticky: 'sticky_priority',
      pool_codex_oauth: 'most_remaining',
      pool_media_drivers: 'weighted_round_robin',
    },
    autoWakeEnabled: false,
    llmCalls: [
      {
        id: 'llm_1',
        dedupe_key: 'resp_v_101',
        workspace_id: 'ws_vid_mv',
        studio_id: 'video',
        thread_id: 'thr_vid_main',
        parent_thread_id: null,
        deliverable_id: '成片: spring-launch-60s.mp4',
        workflow_phase: 'rough_cut',
        purpose: 'main',
        track_kind: 'native',
        pool_id: 'pool_api_sticky',
        endpoint_id: 'ep_openai_primary',
        model: 'gpt-5.4',
        input_tokens: 12_400,
        cache_read_tokens: 7_200,
        cache_write_tokens: 1_100,
        output_tokens: 640,
        reasoning_tokens: 910,
        ttft_ms: 390,
        stream_duration_ms: 2_100,
        stream_tok_per_sec: 84.2,
        context: INITIAL_CONTEXT_BREAKDOWN,
        cost_usd: 0.0482,
        cost_source: 'list_price',
        created_at_ms: NOW - 38 * 60_000,
      },
      {
        id: 'llm_2',
        dedupe_key: 'resp_v_102',
        workspace_id: 'ws_vid_mv',
        studio_id: 'video',
        thread_id: 'thr_vid_sub_voice',
        parent_thread_id: 'thr_vid_main',
        deliverable_id: '成片: spring-launch-60s.mp4',
        workflow_phase: 'voice_sync',
        purpose: 'subagent',
        track_kind: 'native',
        pool_id: 'pool_api_sticky',
        endpoint_id: 'ep_openai_primary',
        model: 'gpt-5.4-mini',
        input_tokens: 5_100,
        cache_read_tokens: 2_400,
        cache_write_tokens: 0,
        output_tokens: 310,
        reasoning_tokens: 420,
        ttft_ms: 280,
        stream_duration_ms: 980,
        stream_tok_per_sec: 112.0,
        context: null,
        cost_usd: 0.019,
        cost_source: 'list_price',
        created_at_ms: NOW - 3 * 60_000,
      },
      {
        id: 'llm_3',
        dedupe_key: 'resp_v_prefill_1',
        workspace_id: 'ws_vid_mv',
        studio_id: 'video',
        thread_id: 'thr_vid_main',
        parent_thread_id: null,
        deliverable_id: '成片: spring-launch-60s.mp4',
        workflow_phase: 'rough_cut',
        purpose: 'prefill',
        track_kind: 'native',
        pool_id: 'pool_api_sticky',
        endpoint_id: 'ep_gemini_direct',
        model: 'gemini-3-flash',
        input_tokens: 3_200,
        cache_read_tokens: 1_900,
        cache_write_tokens: 0,
        output_tokens: 95,
        reasoning_tokens: 0,
        ttft_ms: 195,
        stream_duration_ms: 340,
        stream_tok_per_sec: 146.0,
        context: null,
        cost_usd: 0.0024,
        cost_source: 'list_price',
        created_at_ms: NOW - 25 * 60_000,
      },
      {
        id: 'llm_4',
        dedupe_key: 'resp_c_201',
        workspace_id: 'ws_code_meridian',
        studio_id: 'code',
        thread_id: 'thr_code_wt1',
        parent_thread_id: null,
        deliverable_id: 'PR #12: os-pool-semaphore',
        workflow_phase: null,
        purpose: 'main',
        track_kind: 'external_cli',
        pool_id: 'pool_codex_oauth',
        endpoint_id: 'ep_codex_acct_1',
        model: 'gpt-6.2-astra',
        input_tokens: 28_400,
        cache_read_tokens: 19_600,
        cache_write_tokens: 0,
        output_tokens: 1_420,
        reasoning_tokens: 2_840,
        ttft_ms: 560,
        stream_duration_ms: 4_800,
        stream_tok_per_sec: 68.5,
        context: null,
        cost_usd: 0.142,
        cost_source: 'pool_override',
        created_at_ms: NOW - 20 * 60_000,
      },
      {
        id: 'llm_5',
        dedupe_key: 'resp_c_202',
        workspace_id: 'ws_code_meridian',
        studio_id: 'code',
        thread_id: 'thr_code_wt2',
        parent_thread_id: 'thr_code_wt1',
        deliverable_id: 'PR #13: telemetry-loocv',
        workflow_phase: null,
        purpose: 'subagent',
        track_kind: 'external_cli',
        pool_id: 'pool_codex_oauth',
        endpoint_id: 'ep_codex_acct_2',
        model: 'gpt-6.2-sol',
        input_tokens: 16_900,
        cache_read_tokens: 11_200,
        cache_write_tokens: 0,
        output_tokens: 890,
        reasoning_tokens: 1_650,
        ttft_ms: 610,
        stream_duration_ms: 3_100,
        stream_tok_per_sec: 71.2,
        context: null,
        cost_usd: 0.084,
        cost_source: 'pool_override',
        created_at_ms: NOW - 3 * 24 * HOUR,
      },
    ],
    mediaJobs: [
      {
        job_id: 'job_ark_shot01',
        workspace_id: 'ws_vid_mv',
        studio_id: 'video',
        thread_id: 'thr_vid_main',
        deliverable_id: '成片: spring-launch-60s.mp4',
        node_id: 'shot_01_hero',
        pack: 'generation',
        operation: 'generate_video',
        pool_id: 'pool_media_drivers',
        endpoint_id: 'ep_media_ark',
        driver_id: 'ark',
        model: 'doubao-seedance-1.5',
        status: 'completed',
        duration_ms: 18_400,
        cost_usd: 0.42,
        output_rel_path: 'renders/shot_01_hero.mp4',
        created_at_ms: NOW - 45 * 60_000,
        finished_at_ms: NOW - 44 * 60_000,
      },
      {
        job_id: 'job_mm_voice02',
        workspace_id: 'ws_vid_mv',
        studio_id: 'video',
        thread_id: 'thr_vid_sub_voice',
        deliverable_id: '成片: spring-launch-60s.mp4',
        node_id: 'voice_intro',
        pack: 'voice',
        operation: 'generate_speech',
        pool_id: 'pool_media_drivers',
        endpoint_id: 'ep_media_minimax',
        driver_id: 'minimax',
        model: 'speech-02-hd',
        status: 'completed',
        duration_ms: 2_300,
        cost_usd: 0.036,
        output_rel_path: 'audio/voice_intro_s2.wav',
        created_at_ms: NOW - 5 * 60_000,
        finished_at_ms: NOW - 4 * 60_000,
      },
      {
        job_id: 'job_ark_ambiguous',
        workspace_id: 'ws_vid_mv',
        studio_id: 'video',
        thread_id: 'thr_vid_main',
        deliverable_id: '成片: spring-launch-60s.mp4',
        node_id: 'shot_03_broll',
        pack: 'generation',
        operation: 'generate_video',
        pool_id: 'pool_media_drivers',
        endpoint_id: 'ep_media_ark',
        driver_id: 'ark',
        model: 'doubao-seedance-1.5',
        status: 'ambiguous',
        duration_ms: 30_000,
        cost_usd: null,
        output_rel_path: null,
        created_at_ms: NOW - 8 * 60_000,
        finished_at_ms: null,
      },
    ],
    quotaCycles: [
      {
        id: 'qc_c1_5h',
        pool_id: 'pool_codex_oauth',
        endpoint_id: 'ep_codex_acct_1',
        window_kind: 'five_hour',
        cycle_start_ms: NOW - 3 * HOUR,
        resets_at_ms: NOW + 2 * HOUR,
        ended_at_ms: null,
        peak_used_fraction: 0.35,
        external_used_fraction: 0.04,
        implied_value_usd: 14.8,
        calibration_hypothesis: 'Ridge WLS (H2: reason*1.35 + cache*0.1)',
        loocv_improvement: 0.184,
        frozen: false,
      },
      {
        id: 'qc_c1_wk',
        pool_id: 'pool_codex_oauth',
        endpoint_id: 'ep_codex_acct_1',
        window_kind: 'weekly',
        cycle_start_ms: NOW - 72 * HOUR,
        resets_at_ms: NOW + 96 * HOUR,
        ended_at_ms: null,
        peak_used_fraction: 0.42,
        external_used_fraction: 0.06,
        implied_value_usd: 89.4,
        calibration_hypothesis: 'Ridge WLS + 外部占用过滤',
        loocv_improvement: 0.215,
        frozen: false,
      },
      {
        id: 'qc_c2_5h',
        pool_id: 'pool_codex_oauth',
        endpoint_id: 'ep_codex_acct_2',
        window_kind: 'five_hour',
        cycle_start_ms: NOW - 1 * HOUR,
        resets_at_ms: NOW + 4 * HOUR,
        ended_at_ms: null,
        peak_used_fraction: 0.15,
        external_used_fraction: 0.0,
        implied_value_usd: 16.2,
        calibration_hypothesis: 'Ridge WLS',
        loocv_improvement: 0.162,
        frozen: false,
      },
      {
        id: 'qc_c2_wk',
        pool_id: 'pool_codex_oauth',
        endpoint_id: 'ep_codex_acct_2',
        window_kind: 'weekly',
        cycle_start_ms: NOW - 48 * HOUR,
        resets_at_ms: NOW + 120 * HOUR,
        ended_at_ms: null,
        peak_used_fraction: 0.22,
        external_used_fraction: 0.02,
        implied_value_usd: 94.0,
        calibration_hypothesis: 'Ridge WLS',
        loocv_improvement: 0.198,
        frozen: false,
      },
    ],
    leases: [
      {
        lease_key: 'video:node:voice_intro',
        holder_thread: 'thr_vid_sub_voice',
        studio_id: 'video',
        acquired_at_ms: NOW - 2 * 60_000,
        heartbeat_at_ms: NOW - 5_000,
        expires_at_ms: NOW + 25_000,
      },
    ],
    attentions: [
      {
        id: 'att_ambig_1',
        studio_id: 'video',
        workspace_id: 'ws_vid_mv',
        thread_id: 'thr_vid_main',
        kind: 'ambiguous_alert',
        priority: 10,
        summary: '媒体作业 job_ark_ambiguous 返回 Ambiguous（fail-closed 已熔断，严禁自动切渠道重提）',
        payload_json: {
          driver_id: 'ark',
          node_id: 'shot_03_broll',
          action: '请核对供应商账单与任务状态，再确认完成或作废。',
        },
        status: 'pending',
        created_at_ms: NOW - 8 * 60_000,
      },
      {
        id: 'att_gate_2',
        studio_id: 'video',
        workspace_id: 'ws_vid_mv',
        thread_id: 'thr_vid_main',
        kind: 'phase_gate',
        priority: 7,
        summary: '阶段门禁待 CEO 拍板：rough_cut → final_export（turn_seq=2 > ready_turn_seq=1）',
        payload_json: {
          from_phase: 'rough_cut',
          to_phase: 'final_export',
        },
        status: 'pending',
        created_at_ms: NOW - 6 * 60_000,
      },
      {
        id: 'att_merge_3',
        studio_id: 'code',
        workspace_id: 'ws_code_meridian',
        thread_id: 'thr_code_wt2',
        kind: 'merge_conflict',
        priority: 5,
        summary: 'Worktree wt-telemetry-loocv 请求合流前审阅 crates/os-telemetry/src/lib.rs',
        payload_json: {
          worktree: 'wt-telemetry-loocv',
          files: ['crates/os-telemetry/src/calibration.rs'],
        },
        status: 'pending',
        created_at_ms: NOW - 15 * 60_000,
      },
    ],
    workflows: [
      {
        workspace_id: 'ws_vid_mv',
        studio_id: 'video',
        method_id: videoMethod.id,
        active_phase: 'voice',
        high_water_phase: 'voice',
        ready_turn_seq: 1,
        current_turn_seq: 2,
        steps: videoVersion.steps.map((s) => ({
          id: s.id, title: s.title, phase: s.id, status: s.id === 'voice' ? 'in_progress' : s.id === 'qa' ? 'pending' : 'done',
        })),
        gates: videoVersion.gates.map((g) => ({
          phase: g.after_step, required_packs: ['composition'], human_confirm: g.human_confirm,
        })),
      },
    ],
    sopMethods: BUILTIN_METHODS.map((m) => ({
      id: m.id, studio_id: m.scope, title: m.title, version: m.active_version,
      summary: m.versions.find((v) => v.version === m.active_version)!.steps.map((s) => s.title).join(' → '),
      redactions_count: 0, updated_at_ms: NOW,
    })),
    followups: [
      {
        id: 'fu_1',
        thread_id: 'thr_vid_main',
        text: '配音子员工完成后，自动刷新混音包络并输出 1080p 导出预检报告',
        created_at_ms: NOW - 2 * 60_000,
      },
    ],
    videoNodes: [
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
        duration_sec: 15.0,
        track: 1,
        lease_holder: null,
        status: 'dirty',
      },
      {
        id: 'layer_endcard',
        label: '片尾字幕 · 钨丝琥珀定版',
        kind: 'media',
        start_sec: 48.0,
        duration_sec: 12.0,
        track: 3,
        lease_holder: null,
        status: 'ready',
      },
    ],
    codeDiffs: [
      {
        worktree_id: 'wt-os-pool-sem',
        branch: 'feat/os-pool-sticky-semaphore',
        file_path: 'crates/os-pool/src/router.rs',
        additions: 42,
        deletions: 6,
        status: 'modified',
        hunk: `@@ -18,6 +18,14 @@ impl PoolRouter for StickyPoolRouter {
+    async fn acquire(&self, req: PoolAcquireRequest, cancel: CancellationToken) -> Result<PoolLease, PoolError> {
+        let candidates = self.rank_candidates(&req);
+        for ep in candidates {
+            if let Ok(permit) = tokio::select! {
+                biased;
+                _ = cancel.cancelled() => return Err(PoolError::Cancelled),
+                res = ep.semaphore.clone().acquire_owned() => res,
+            } {
+                return Ok(PoolLease { endpoint: ep.meta.clone(), secret: self.resolve_secret(&ep).await?, permit });
+            }
+        }
+        Err(PoolError::NoHealthyEndpoint(req.pool_id))
+    }`,
      },
      {
        worktree_id: 'wt-os-pool-sem',
        branch: 'feat/os-pool-sticky-semaphore',
        file_path: 'crates/os-pool/tests/sticky.rs',
        additions: 28,
        deletions: 0,
        status: 'added',
        hunk: `@@ -0,0 +1,11 @@
+#[tokio::test]
+async fn sticky_priority_preserves_thread_affinity_for_prompt_cache() {
+    let router = StickyPoolRouter::with_test_endpoints(2);
+    let l1 = router.acquire(req_for_thread("thr_1"), token()).await.unwrap();
+    let first_id = l1.endpoint.id.clone();
+    drop(l1); // Drop returns semaphore permit immediately
+    let l2 = router.acquire(req_for_thread("thr_1"), token()).await.unwrap();
+    assert_eq!(l2.endpoint.id, first_id);
+}`,
      },
      {
        worktree_id: 'wt-telemetry-loocv',
        branch: 'feat/telemetry-loocv-wls',
        file_path: 'crates/os-telemetry/src/calibration.rs',
        additions: 31,
        deletions: 4,
        status: 'modified',
        hunk: `@@ -44,4 +44,10 @@ pub fn solve_ridge_wls(samples: &[QuotaSample], lambda: f64) -> CalibrationResult {
+    // Exclude external_used_fraction before estimating Meridian-owned token marginal value
+    let net_fractions: Vec<f64> = samples.iter()
+        .map(|s| (s.peak_used_fraction - s.external_used_fraction).max(0.0))
+        .collect();
+    run_analytic_loocv(&samples, &net_fractions, lambda)
 }`,
      },
    ],
    renderLimit: 2,
    renderActive: 0,
    renderQueued: 0,
  };
}

// One browser session shares the same inbox, catalog and library across all three stages.
// Only rollout pointers change. Runs keep the version they were launched with.
export function createPlaybookPreview() {
  let sequence = 0;
  const nextId = (prefix: string) => `${prefix}-${++sequence}`;
  const methods: UnifiedMethod[] = structuredClone([...BUILTIN_METHODS]);
  const attentions = createInitialPreviewState().attentions;
  const accounts: McnAccount[] = [
    { id: 'account-main', name: '科技主号', tier_id: 'flagship', daily_spend_usd: 8.42,
      daily_cap_usd: 20, monthly_spend_usd: 91.60, monthly_cap_usd: 360, frozen: false, calendar: [] },
    { id: 'account-daily', name: 'AI 日更号', tier_id: 'budget', daily_spend_usd: 6,
      daily_cap_usd: 6, monthly_spend_usd: 42.18, monthly_cap_usd: 120, frozen: true, calendar: [] },
  ];
  const video = methods.find((m) => m.scope === 'video')!;
  const code = methods.find((m) => m.scope === 'code')!;
  function slot(account: McnAccount, project: string, title: string, step: string, hours: number) {
    account.calendar.push({
      project_id: project, title, status: step === 'qa' ? '待审片' : '制作中', scheduled_at_ms: NOW + hours * HOUR,
      run: { id: project, workspace_id: project, method_id: video.id, version: video.active_version, step_id: step,
        scope: { kind: 'account', id: account.id, tier_id: account.tier_id } },
    });
  }
  slot(accounts[0], 'spring-launch-60s', '春季发布会 60s', 'voice', 4);
  slot(accounts[1], 'ai-brief-main', 'AI 大事 · 主成片', 'qa', 24);
  const tickets: DeptTicket[] = [
    { id: 'T-104', from_dept: '调研', to_dept: '视频', title: '春季发布会 · 分镜与参考素材', state: 'active' },
    { id: 'T-105', from_dept: '视频', to_dept: '数据', title: 'AI 大事 · 发布后 72h 复盘', state: 'blocked' },
    { id: 'T-106', from_dept: '数据', to_dept: '代码', title: '补齐账号日报查询接口', state: 'queued' },
    { id: 'T-103', from_dept: '数据', to_dept: '调研', title: '回传上期完播与选题去重结果', state: 'done' },
  ];
  const inventory: LegacyInventory = { source: '~/.video-workbench', entries: [
    { id: 'legacy-board', kind: 'asset', relative_path: 'assets/storyboard.json', imported: false },
    { id: 'legacy-voice', kind: 'asset', relative_path: 'assets/intro-voice.wav', imported: false },
    { id: 'legacy-cut', kind: 'method', relative_path: 'methods/launch-cut.json', imported: false },
  ] };
  function attention(id: string, studio: 'video' | 'code', summary: string, payload: Record<string, unknown>) {
    const item: AttentionItem = { id, studio_id: studio, workspace_id: studio === 'video' ? 'ws_vid_mv' : 'ws_code_meridian',
      thread_id: studio === 'video' ? 'thr_vid_main' : 'thr_code_wt1', kind: 'approval', priority: 8,
      summary, payload_json: payload, status: 'pending', created_at_ms: Date.now() };
    attentions.push(item);
    return item;
  }
  attention('att_publish', 'video', 'AI 大事 · 发布前终审', {
    gate: 'publish', project_id: 'ai-brief-main', reason: '成片已送审，等待 CEO 确认发布排期。',
  });
  attention('att_budget', 'video', 'AI 日更号 · 日预算触线', {
    gate: 'budget', account_id: 'account-daily', daily_cap_usd: 8,
    reason: '今日已用 $6.00 / $6.00。申请将日上限调整到 $8.00 后恢复派单。',
  });
  function requestChange(id: string, action: RolloutAction, version: number) {
    const method = methods.find((m) => m.id === id);
    if (!method?.versions.some((v) => v.version === version)) throw new Error('找不到做法版本');
    if (method.pending_change) throw new Error('已有待审批的版本变更');
    if (action === 'canary' ? method.canary || version <= method.active_version
      : version > method.active_version || (version === method.active_version && !method.canary)) {
      throw new Error('当前版本不能执行此操作');
    }
    const description = action === 'canary' ? '灰度试行 3 次' : '回滚';
    const from = method.versions.find((v) => v.version === (method.canary?.version ?? method.active_version));
    const to = method.versions.find((v) => v.version === version)!;
    method.pending_change = { action, version };
    return attention(nextId('sop'), method.scope, `${method.title} · ${description} v${version}`, {
      gate: 'sop', method_id: id, version, action,
      diff: diffMethodVersions(from, to).map((d) => `${d.label} · ${d.before ?? '无'} → ${d.after ?? '移除'}`).join('\n'),
      reason: `当前正式版本 v${method.active_version}，申请${description}至 v${version}。已启动的任务继续使用原版本。`,
    });
  }
  requestChange(code.id, 'canary', 2);
  function resolveAttention(id: string, resolution: Record<string, unknown>) {
    const item = attentions.find((a) => a.id === id);
    if (!item) throw new Error('审批项不存在');
    if (item.status === 'resolved') return structuredClone(item);
    const payload = item.payload_json;
    if (item.kind === 'ambiguous_alert' && resolution.verified !== true) throw new Error('需要人工核对结果');
    if (payload.gate === 'sop') {
      const method = methods.find((m) => m.id === payload.method_id)!;
      const change = method.pending_change;
      if (change && resolution.approved === true) {
        method.canary = change.action === 'canary' ? { version: change.version, remaining: 3 } : null;
        if (change.action === 'rollback') method.active_version = change.version;
      }
      method.pending_change = null;
    }
    if (resolution.approved === true && payload.gate === 'budget') {
      const account = accounts.find((a) => a.id === payload.account_id)!;
      account.daily_cap_usd = Number(payload.daily_cap_usd);
      account.frozen = account.daily_spend_usd >= account.daily_cap_usd || account.monthly_spend_usd >= account.monthly_cap_usd;
    }
    if (payload.gate === 'publish') {
      const target = accounts.flatMap((a) => a.calendar).find((s) => s.project_id === payload.project_id);
      if (target) target.status = resolution.approved === true ? '已确认排期' : '待修订';
    }
    item.status = 'resolved';
    item.resolution = resolution;
    return structuredClone(item);
  }
  const runs = new Map<string, PlaybookRun>(accounts.flatMap((a) => a.calendar.map((s) => [s.run.id, s.run] as const)));
  const renderJobs: (RenderJob & { complete_at: number })[] = [];
  function advanceRenderQueue() {
    const now = Date.now();
    for (const job of renderJobs) {
      if (job.state === 'running' && job.complete_at <= now) job.state = 'completed';
    }
    let available = 2 - renderJobs.filter((j) => j.state === 'running').length;
    for (const job of renderJobs) {
      if (available <= 0) break;
      if (job.state !== 'queued') continue;
      job.state = 'running';
      job.complete_at = now + 8000;
      available--;
    }
    return renderJobs.map(({ id, project_id, state }) => ({ id, project_id, state, cancellable: state === 'queued' }));
  }
  return {
    methods: () => structuredClone(methods),
    accounts: () => structuredClone(accounts),
    tickets: () => structuredClone(tickets),
    digest: (): CeoDigest[] => ['调研', '视频', '代码', '数据'].map((department) => {
      const incoming = tickets.filter((t) => t.to_dept === department);
      return { department, completed: incoming.filter((t) => t.state === 'done').length,
        blocked: incoming.filter((t) => t.state === 'blocked').length,
        pending: incoming.filter((t) => t.state === 'active' || t.state === 'queued').length,
        output_tokens: 0, reasoning_tokens: 0 };
    }),
    attentions: (includeResolved: boolean) => structuredClone(attentions.filter((a) => includeResolved || a.status === 'pending')),
    resolveAttention, requestChange,
    setBreaker(id: string, frozen: boolean) {
      const a = accounts.find((account) => account.id === id);
      if (!a) throw new Error('账号不存在');
      if (!frozen && (a.daily_spend_usd >= a.daily_cap_usd || a.monthly_spend_usd >= a.monthly_cap_usd)) {
        throw new Error('已达硬上限，请先在收件箱审批预算');
      }
      a.frozen = frozen;
      return structuredClone(a);
    },
    inventory: () => structuredClone(inventory),
    importAssets(ids: readonly string[]) {
      if (ids.some((id) => !inventory.entries.some((e) => e.id === id))) throw new Error('旧资产清单已变化，请重新扫描');
      for (const entry of inventory.entries) if (ids.includes(entry.id)) entry.imported = true;
      return structuredClone(inventory);
    },
    launch(request: PlaybookLaunchRequest): PlaybookRun {
      const method = methods.find((m) => m.id === request.method_id && m.scope === 'code');
      if (!method || versionForLaunch(method) !== request.version) throw new Error('做法版本已变化，请刷新后启动');
      const snapshot = method.versions.find((v) => v.version === request.version)!;
      if (method.canary?.version === snapshot.version) method.canary.remaining--;
      const run = { id: nextId('run'), workspace_id: request.workspace_id, worktree_id: request.worktree_id, method_id: method.id,
        version: snapshot.version, step_id: snapshot.steps[0].id, scope: request.scope, instruction: request.instruction };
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
      if (!run || run.method_id !== methodId || run.version !== version) throw new Error('没有对应版本的成片记录');
      const needsCut = projectId === 'spring-launch-60s';
      const rubric = [
        { label: '黑帧', detail: needsCut ? '连续黑帧 0.8s' : '未检出', score: needsCut ? 14 : 30, maximum: 30, passed: !needsCut },
        { label: '音画同步', detail: '偏差 0.12s / 上限 0.30s', score: 28, maximum: 30, passed: true },
        { label: '字幕安全区', detail: '全部字幕位于安全区', score: 20, maximum: 20, passed: true },
        { label: '单条成本', detail: '$1.12 / 上限 $1.50', score: 20, maximum: 20, passed: true },
      ];
      const score = rubric.reduce((total, row) => total + row.score, 0);
      return { rubric, score, threshold: 85,
        decision: score >= 85 && rubric.every((r) => r.passed) ? 'await_publish_approval' : 'needs_review' };
    },
    renderJobs: advanceRenderQueue,
    enqueueRender(projectId: string) {
      if (accounts.find((a) => a.calendar.some((s) => s.project_id === projectId))?.frozen) throw new Error('账号已熔断');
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
