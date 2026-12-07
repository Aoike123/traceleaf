/**
 * Preview telemetry ledger, quota cycles, leases, attentions, workflows, and studio artifacts.
 */
import type {
  AttentionItem,
  CodeDiffFile,
  FollowupItem,
  LlmCallTelemetry,
  MediaJobTelemetry,
  QuotaCycleSnapshot,
  ResourceLease,
  SopMethod,
  VideoSceneNode,
  WorkflowRecord,
} from '../../contracts/os.ts';
import { BUILTIN_METHODS } from '../playbook-resolver.ts';
import { INITIAL_CONTEXT_BREAKDOWN } from './types.ts';

const HOUR = 3600 * 1000;

export function createTelemetryLedger(nowMs: number): {
  llmCalls: LlmCallTelemetry[];
  mediaJobs: MediaJobTelemetry[];
  quotaCycles: QuotaCycleSnapshot[];
} {
  return {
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
        created_at_ms: nowMs - 38 * 60_000,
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
        created_at_ms: nowMs - 3 * 60_000,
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
        created_at_ms: nowMs - 25 * 60_000,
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
        created_at_ms: nowMs - 20 * 60_000,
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
        created_at_ms: nowMs - 3 * 24 * HOUR,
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
        created_at_ms: nowMs - 45 * 60_000,
        finished_at_ms: nowMs - 44 * 60_000,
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
        created_at_ms: nowMs - 5 * 60_000,
        finished_at_ms: nowMs - 4 * 60_000,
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
        created_at_ms: nowMs - 8 * 60_000,
        finished_at_ms: null,
      },
    ],
    quotaCycles: [
      {
        id: 'qc_c1_5h',
        pool_id: 'pool_codex_oauth',
        endpoint_id: 'ep_codex_acct_1',
        window_kind: 'five_hour',
        cycle_start_ms: nowMs - 3 * HOUR,
        resets_at_ms: nowMs + 2 * HOUR,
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
        cycle_start_ms: nowMs - 72 * HOUR,
        resets_at_ms: nowMs + 96 * HOUR,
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
        cycle_start_ms: nowMs - 1 * HOUR,
        resets_at_ms: nowMs + 4 * HOUR,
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
        cycle_start_ms: nowMs - 48 * HOUR,
        resets_at_ms: nowMs + 120 * HOUR,
        ended_at_ms: null,
        peak_used_fraction: 0.22,
        external_used_fraction: 0.02,
        implied_value_usd: 94.0,
        calibration_hypothesis: 'Ridge WLS',
        loocv_improvement: 0.198,
        frozen: false,
      },
    ],
  };
}

export function createGovernanceAndStudioState(nowMs: number): {
  leases: ResourceLease[];
  attentions: AttentionItem[];
  workflows: WorkflowRecord[];
  sopMethods: SopMethod[];
  followups: FollowupItem[];
  videoNodes: VideoSceneNode[];
  codeDiffs: CodeDiffFile[];
} {
  const videoMethod = BUILTIN_METHODS.find((m) => m.scope === 'video')!;
  const videoVersion = videoMethod.versions.find((v) => v.version === videoMethod.active_version)!;

  return {
    leases: [
      {
        lease_key: 'video:node:voice_intro',
        holder_thread: 'thr_vid_sub_voice',
        studio_id: 'video',
        acquired_at_ms: nowMs - 2 * 60_000,
        heartbeat_at_ms: nowMs - 5_000,
        expires_at_ms: nowMs + 25_000,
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
        summary: '「春季发布会 60s」分镜 03 生成结果未确认',
        payload_json: {
          driver_id: 'ark',
          node_id: 'shot_03_broll',
          action:
            '视频生成服务未返回明确结果，已暂停自动重试以防重复扣费。请先去服务商后台确认是否扣费成功。',
        },
        status: 'pending',
        created_at_ms: nowMs - 8 * 60_000,
      },
      {
        id: 'att_gate_2',
        studio_id: 'video',
        workspace_id: 'ws_vid_mv',
        thread_id: 'thr_vid_main',
        kind: 'phase_gate',
        priority: 7,
        summary: '「春季发布会 60s」粗剪已完成，是否进入最终导出？',
        payload_json: {
          from_phase: 'rough_cut',
          to_phase: 'final_export',
          reason: '当前已完成粗剪版本，确认画面和节奏满意后即可开始导出高清成片。',
        },
        status: 'pending',
        created_at_ms: nowMs - 6 * 60_000,
      },
      {
        id: 'att_merge_3',
        studio_id: 'code',
        workspace_id: 'ws_code_meridian',
        thread_id: 'thr_code_wt2',
        kind: 'merge_conflict',
        priority: 5,
        summary: '代码改动待确认：额度估算校准模块',
        payload_json: {
          worktree: 'wt-telemetry-loocv',
          reason: 'AI 已完成代码修改并通过测试，确认改动无误后即可合并到主版本。',
          files: ['crates/os-telemetry/src/calibration.rs'],
        },
        status: 'pending',
        created_at_ms: nowMs - 15 * 60_000,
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
          id: s.id,
          title: s.title,
          phase: s.id,
          status: s.id === 'voice' ? 'in_progress' : s.id === 'qa' ? 'pending' : 'done',
        })),
        gates: videoVersion.gates.map((g) => ({
          phase: g.after_step,
          required_packs: ['composition'],
          human_confirm: g.human_confirm,
        })),
      },
    ],
    sopMethods: BUILTIN_METHODS.map((m) => ({
      id: m.id,
      studio_id: m.scope,
      title: m.title,
      version: m.active_version,
      summary: m.versions
        .find((v) => v.version === m.active_version)!
        .steps.map((s) => s.title)
        .join(' → '),
      redactions_count: 0,
      updated_at_ms: nowMs,
    })),
    followups: [
      {
        id: 'fu_1',
        thread_id: 'thr_vid_main',
        text: '配音子员工完成后，自动刷新混音包络并输出 1080p 导出预检报告',
        created_at_ms: nowMs - 2 * 60_000,
      },
    ],
    videoNodes: [
      { id: 'comp_main_60s', label: '主合成 · comp_main_60s', kind: 'composition', start_sec: 0, duration_sec: 60, track: 1, lease_holder: null, status: 'ready' },
      { id: 'shot_01_hero', label: '分镜 01 · 产品主视觉 (Ark)', kind: 'generation', start_sec: 0, duration_sec: 12.5, track: 1, lease_holder: null, status: 'ready' },
      { id: 'voice_intro', label: '配音 · 开场解说 3 句', kind: 'voice', start_sec: 1.2, duration_sec: 18.4, track: 2, lease_holder: 'thr_vid_sub_voice', status: 'locked' },
      { id: 'shot_03_broll', label: '分镜 03 · B-Roll (待核对 Ambiguous)', kind: 'generation', start_sec: 12.5, duration_sec: 15.0, track: 1, lease_holder: null, status: 'dirty' },
      { id: 'layer_endcard', label: '片尾字幕 · 钨丝琥珀定版', kind: 'media', start_sec: 48.0, duration_sec: 12.0, track: 3, lease_holder: null, status: 'ready' },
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
  };
}
