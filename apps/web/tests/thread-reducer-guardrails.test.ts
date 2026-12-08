import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import type {
  ComboHubRecord,
  EmployeeRecord,
  MethodComboBinding,
  PoolEndpoint,
  RoleRoute,
  ThreadRecord,
} from '../src/contracts/os.ts';
import {
  buildCodeSessionCtx,
  buildCodeThreadRecord,
  buildForkedMessagesPrefix,
  buildPreviewTurnPair,
  buildVideoSessionCtx,
  appendSteerMessage,
  applyCancelToMessages,
  applyThreadLeafUpdate,
  applyThreadStatusUpdate,
  applyTurnAckToThreads,
  resolveInitialThreadTrack,
  toAssistantMessages,
} from '../src/app/hooks/threadStreamingReducer.ts';
import {
  buildExecutionTrack,
  clampEffort,
  deriveAvailableModels,
  EFFORT_LADDER,
  rankMethodComboBindings,
  resolveComposerTrackSwitch,
  resolveConfigCascade,
  resolveMethodComboBindingFallback,
  resolveRoute,
} from '../src/app/hooks/trackResolution.ts';
import { formatTrackLabel, toThreadRecord } from '../src/app/kernelMessageMapper.ts';
import { getExecutionGuardrails, updateExecutionGuardrails } from '../src/lib/bridge/platform.ts';
import { parseExecutionBaseline, serializeExecutionBaseline } from '../src/lib/execution-baseline.ts';
import { resolveDefaultCodeTrack } from '../src/studios/code/ports/codeStudioPort.ts';
import { collectAmbiguousMediaAlerts } from '../src/studios/video/components/ambiguousAlerts.ts';
import { resolveDefaultVideoTrack } from '../src/studios/video/ports/videoStudioPort.ts';

const SAMPLE_ENDPOINTS: PoolEndpoint[] = [
  {
    id: 'ep_codex_1',
    pool_id: 'pool_codex_oauth',
    endpoint_kind: {
      kind: 'cli_oauth',
      backend: 'codex',
      isolated_home: '/tmp/cli/codex-1',
      account_id: 'acct_1',
    },
    credential_ref: 'home:codex-1',
    models: ['gpt-6.2-astra'],
    supported_models: ['gpt-6.2-astra', 'gpt-6.2-sol'],
    weight: 100,
    max_concurrency: 2,
    enabled: true,
    credential_bound: true,
  },
  {
    id: 'ep_api_1',
    pool_id: 'pool_openai_main',
    endpoint_kind: {
      kind: 'llm_api',
      protocol: 'openai_responses',
      base_url: 'https://api.openai.com/v1',
    },
    credential_ref: 'vault:openai',
    models: ['gpt-5.4'],
    supported_models: ['gpt-5.4', 'gpt-5.4-mini'],
    weight: 90,
    max_concurrency: 4,
    enabled: true,
    credential_bound: true,
  },
  {
    id: 'ep_media_1',
    pool_id: 'pool_media_tts',
    endpoint_kind: {
      kind: 'media_driver',
      driver_id: 'minimax',
      base_url: 'https://api.minimaxi.com/v1',
    },
    credential_ref: 'vault:minimax',
    models: ['speech-02-hd'],
    weight: 100,
    max_concurrency: 2,
    enabled: true,
  },
];

const SAMPLE_ROUTES: RoleRoute[] = [
  {
    role_id: 'rust_architect',
    studio_id: 'code',
    primary_pool_id: 'pool_codex_oauth',
    fallback_pool_ids: ['pool_openai_main'],
  },
];

test('threadStreamingReducer: pure state transitions and R4 line-budget check', () => {
  const pair = buildPreviewTurnPair({
    threadId: 'thr_1',
    studioId: 'code',
    roleId: 'rust_architect',
    title: 'Code',
    text: 'Check pool lease',
    model: 'gpt-6.2-astra',
    effort: 'high',
    worktree: 'wt-1',
    baseTurnSeq: 1,
    nowMs: 1000,
  });
  assert.equal(pair.userMsg.role, 'user');
  assert.equal(pair.assistantMsg.role, 'assistant');
  assert.equal(pair.assistantMsg.status, 'completed');

  const steered = appendSteerMessage({ thr_1: [pair.userMsg] }, 'thr_1', '注意并发锁', 2000);
  assert.equal(steered.thr_1.length, 2);
  assert.match(steered.thr_1[1]!.text, /实时引导/);

  const cancelled = applyCancelToMessages(
    {
      thr_1: [
        { ...pair.assistantMsg, streaming: true, status: 'streaming' },
      ],
    },
    'thr_1',
  );
  assert.equal(cancelled.thr_1[0]!.streaming, false);
  assert.equal(cancelled.thr_1[0]!.status, 'cancelled');

  const threads: ThreadRecord[] = [
    {
      id: 'thr_1',
      workspace_id: 'ws_1',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      title: 'T1',
      active_leaf_id: null,
      track: { track: 'adaptive', pool_chain: ['p1'], model: null, reasoning_effort: null },
      ext_session_id: null,
      isolation_ref: 'wt-1',
      status: 'idle',
      archived: false,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
  ];
  assert.equal(applyTurnAckToThreads(threads, 'thr_1', 'node_u1', 500)[0]!.status, 'running');
  assert.equal(applyThreadLeafUpdate(threads, 'thr_1', 'node_leaf')[0]!.active_leaf_id, 'node_leaf');
  assert.equal(applyThreadStatusUpdate(threads, 'thr_1', 'done')[0]!.status, 'done');

  const forkedMsgs = buildForkedMessagesPrefix([pair.userMsg, pair.assistantMsg], 'thr_fork', pair.userMsg.id);
  assert.equal(forkedMsgs.length, 1);
  assert.equal(forkedMsgs[0]!.threadId, 'thr_fork');

  const assistantMsgs = toAssistantMessages([pair.assistantMsg]);
  assert.equal(assistantMsgs.length, 1);

  const codeCtx = buildCodeSessionCtx({
    kernelConnected: true,
    codeProjects: [],
    tauriWorkspaces: [{ id: 'ws_c', studio_id: 'code', root_path: 'D:\\Code', display_name: 'Code', fingerprint: null, created_at_ms: 1, last_opened_ms: 1 }],
    worktree: 'wt-1',
    codeWorkspaceId: 'ws_c',
    activeCodeThread: { id: 'thr_1', role_id: 'rust_architect' },
  });
  assert.equal(codeCtx.thread_id, 'thr_1');

  const videoCtx = buildVideoSessionCtx({
    activeVideoProject: { workspaceId: 'ws_v', rootPath: 'D:\\Video' },
    activeVideoThread: { id: 'thr_v1', role_id: 'video_director' },
    tauriWorkspaces: [],
    focusSelection: { kind: 'node', id: 'n1', label: 'Shot 1' },
  });
  assert.equal(videoCtx.workspace_id, 'ws_v');

  const rec = buildCodeThreadRecord({
    threadId: 'thr_c2',
    ctx: codeCtx,
    track: { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: 'high' },
    fallbackIsolationRef: 'wt-1',
  });
  assert.equal(rec.isolation_ref, 'wt-1');

  // R4 line count invariant: useThreadStreaming.ts <= 450 lines
  const testsDir = path.dirname(fileURLToPath(import.meta.url));
  const hookPath = path.resolve(testsDir, '..', 'src', 'app', 'hooks', 'useThreadStreaming.ts');
  const hookLines = fs.readFileSync(hookPath, 'utf8').split(/\r?\n/).length;
  assert.ok(hookLines <= 450, `useThreadStreaming.ts must be <= 450 lines, got ${hookLines}`);
});

test('execution_baseline serialization and guardrail IPC persistence parity', async () => {
  assert.deepEqual(parseExecutionBaseline(''), { mode: 'risk_tested', customNote: '' });
  assert.deepEqual(parseExecutionBaseline('lean'), { mode: 'lean', customNote: '' });
  assert.deepEqual(parseExecutionBaseline('custom:仅修改前端'), {
    mode: 'custom',
    customNote: '仅修改前端',
  });
  assert.equal(serializeExecutionBaseline('lean', 'ignored'), 'lean');
  assert.equal(serializeExecutionBaseline('risk_tested', 'ignored'), 'risk_tested');
  assert.equal(serializeExecutionBaseline('custom', '仅修改前端'), 'custom:仅修改前端');

  const initial = await getExecutionGuardrails();
  const savedLean = await updateExecutionGuardrails({
    ...initial,
    execution_baseline: serializeExecutionBaseline('lean'),
  });
  assert.equal(savedLean.execution_baseline, 'lean');
  assert.equal((await getExecutionGuardrails()).execution_baseline, 'lean');

  const savedCustom = await updateExecutionGuardrails({
    ...savedLean,
    execution_baseline: serializeExecutionBaseline('custom', '保留既有测试'),
  });
  assert.equal(savedCustom.execution_baseline, 'custom:保留既有测试');
  assert.deepEqual(
    parseExecutionBaseline((await getExecutionGuardrails()).execution_baseline),
    { mode: 'custom', customNote: '保留既有测试' },
  );
});

test('collectAmbiguousMediaAlerts deduplicates ambiguous_alert + ambiguous media jobs and filters voice pack', () => {
  const alerts = collectAmbiguousMediaAlerts({
    workspaceId: 'ws_vid_1',
    pendingItems: [
      {
        id: 'attn_tts_1',
        studio_id: 'video',
        workspace_id: 'ws_vid_1',
        thread_id: 'thr_v1',
        kind: 'ambiguous_alert',
        priority: 100,
        summary: 'TTS 语音合成请求超时，待核实',
        payload_json: { job_id: 'job_tts_1', pack: 'voice' },
        status: 'pending',
        created_at_ms: 1000,
      },
      {
        id: 'attn_img_1',
        studio_id: 'video',
        workspace_id: 'ws_vid_1',
        thread_id: 'thr_v1',
        kind: 'ambiguous_alert',
        priority: 100,
        summary: '生图请求超时',
        payload_json: { job_id: 'job_img_1', pack: 'generation' },
        status: 'pending',
        created_at_ms: 1001,
      },
    ],
    recentMediaJobs: [
      {
        job_id: 'job_tts_1',
        workspace_id: 'ws_vid_1',
        studio_id: 'video',
        thread_id: 'thr_v1',
        deliverable_id: null,
        node_id: null,
        pack: 'voice',
        operation: 'vw_synthesize_voice',
        pool_id: 'pool_media_tts',
        endpoint_id: 'ep_tts',
        driver_id: 'minimax',
        model: 'speech-02-hd',
        status: 'ambiguous',
        duration_ms: 15000,
        cost_usd: null,
        output_rel_path: 'audio/s1.wav',
        created_at_ms: 1000,
        finished_at_ms: null,
      },
    ],
    packFilter: 'voice',
  });

  assert.equal(alerts.length, 1);
  assert.equal(alerts[0]!.attentionId, 'attn_tts_1');
  assert.equal(alerts[0]!.title, '待核实（已阻断自动重试）');
});

test('golden_config_vectors.json: 100% parity with Rust config_resolver across all 15 vectors', () => {
  const testsDir = path.dirname(fileURLToPath(import.meta.url));
  const vectorsPath = path.resolve(
    testsDir,
    '..',
    '..',
    '..',
    'crates',
    'os-app',
    'tests',
    'golden_config_vectors.json',
  );
  const raw = JSON.parse(fs.readFileSync(vectorsPath, 'utf8')) as {
    version: number;
    effort_ladder: string[];
    vectors: Array<{
      id: string;
      description: string;
      input: {
        thread?: {
          combo_hub_id?: string | null;
          usage_priority?: { mode: 'matrix' } | { mode: 'pinned'; pool_id: string };
          usage_priority_explicit?: boolean;
          pinned_pool_id?: string | null;
          missing_combo_hub?: string | null;
        };
        employee?: {
          id?: string;
          combo_hub_id?: string | null;
          method_id?: string | null;
          model_hub?: EmployeeRecord['model_hub'];
          missing_combo_hub?: string | null;
        };
        project_method_id?: string | null;
        method_bindings?: MethodComboBinding[];
        combo_hubs?: Array<
          Pick<ComboHubRecord, 'id' | 'primary_track' | 'step_assignments' | 'param_priority'>
        >;
        role_route?: RoleRoute | null;
        global_auto_substitute?: boolean;
        exhausted_pools?: string[];
        blocked_accounts?: string[];
        request: {
          role_id: string;
          studio_id: string;
          model?: string | null;
          reasoning_effort?: string | null;
        };
        endpoints: PoolEndpoint[];
      };
      expected: {
        combo_hub_id: string | null;
        combo_hub_source: string;
        usage_priority_source: string;
        pinned_account_source: string;
        missing_combo_hub: string | null;
        overrides_applied?: string[];
        substituted_from?: string | null;
        clamped_effort?: string | null;
        track: Record<string, unknown>;
      };
    }>;
  };

  assert.deepEqual([...EFFORT_LADDER], raw.effort_ladder);
  assert.ok(raw.vectors.length >= 15);

  for (const vec of raw.vectors) {
    const inp = vec.input;
    const res = resolveConfigCascade({
      thread: inp.thread
        ? {
            role_id: inp.request.role_id,
            studio_id: inp.request.studio_id,
            combo_hub_id: inp.thread.combo_hub_id ?? null,
            usage_priority: inp.thread.usage_priority,
            usage_priority_explicit: inp.thread.usage_priority_explicit,
            pinned_pool_id: inp.thread.pinned_pool_id ?? null,
            missing_combo_hub: inp.thread.missing_combo_hub ?? null,
            track: { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null },
          }
        : {
            role_id: inp.request.role_id,
            studio_id: inp.request.studio_id,
            track: { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null },
          },
      employee: inp.employee
        ? {
            id: inp.employee.id ?? 'emp_vec',
            role_id: inp.request.role_id,
            view_kind: inp.request.studio_id,
            combo_hub_id: inp.employee.combo_hub_id ?? null,
            method_id: inp.employee.method_id ?? null,
            missing_combo_hub: inp.employee.missing_combo_hub ?? null,
            model_hub: {
              primary_track: inp.employee.model_hub?.primary_track ?? null,
              step_assignments: inp.employee.model_hub?.step_assignments ?? [],
              param_priority: inp.employee.model_hub?.param_priority ?? 'role',
              usage_priority: inp.employee.model_hub?.usage_priority ?? { mode: 'matrix' },
            },
          }
        : null,
      projectMethodId: inp.project_method_id ?? null,
      methodComboBindings: inp.method_bindings ?? [],
      comboHubs: (inp.combo_hubs ?? []).map((h) => ({
        id: h.id,
        name: h.id,
        description: '',
        primary_track: h.primary_track ?? null,
        step_assignments: h.step_assignments ?? [],
        param_priority: h.param_priority ?? 'role',
        is_builtin: false,
        created_at_ms: 0,
        updated_at_ms: 0,
      })),
      endpoints: inp.endpoints,
      roleRoutes: inp.role_route ? [inp.role_route] : [],
      globalAutoSubstitute: inp.global_auto_substitute ?? false,
      exhaustedPools: inp.exhausted_pools ?? [],
      blockedAccounts: inp.blocked_accounts ?? [],
      requestedModel: inp.request.model ?? null,
      requestedEffort: inp.request.reasoning_effort ?? null,
    });

    assert.equal(res.context.combo_hub_id, vec.expected.combo_hub_id, `${vec.id}: combo_hub_id`);
    assert.equal(res.context.combo_hub_source, vec.expected.combo_hub_source, `${vec.id}: combo_hub_source`);
    assert.equal(res.context.usage_priority_source, vec.expected.usage_priority_source, `${vec.id}: usage_priority_source`);
    assert.equal(res.context.pinned_account_source, vec.expected.pinned_account_source, `${vec.id}: pinned_account_source`);
    assert.equal(res.context.missing_combo_hub, vec.expected.missing_combo_hub, `${vec.id}: missing_combo_hub`);
    if (vec.expected.overrides_applied) {
      for (const ov of vec.expected.overrides_applied) {
        assert.ok(res.context.overrides_applied.includes(ov), `${vec.id}: missing override ${ov}`);
      }
    }
    if (vec.expected.substituted_from !== undefined) {
      assert.equal(res.context.substituted_from, vec.expected.substituted_from, `${vec.id}: substituted_from`);
    }
    if (vec.expected.clamped_effort !== undefined) {
      assert.equal(res.context.clamped_effort, vec.expected.clamped_effort, `${vec.id}: clamped_effort`);
    }
    assert.deepEqual(res.effectiveTrack, vec.expected.track, `${vec.id}: track`);
  }
});
