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

test('trackResolution: EFFORT_LADDER & clampEffort gracefully clamp unsupported ceilings', () => {
  assert.deepEqual([...EFFORT_LADDER], ['none', 'minimal', 'low', 'medium', 'high', 'xhigh']);

  const clamped = clampEffort('Max', 'high');
  assert.equal(clamped.effort, 'high');
  assert.equal(clamped.clamped, true);
  assert.equal(clamped.clampedFrom, 'max');
  assert.equal(clamped.clampedTo, 'high');

  const ultraClamped = clampEffort('ultra', 'medium');
  assert.equal(ultraClamped.effort, 'medium');
  assert.equal(ultraClamped.clamped, true);

  const unchanged = clampEffort('Medium', 'high');
  assert.equal(unchanged.effort, 'medium');
  assert.equal(unchanged.clamped, false);

  const floored = clampEffort('none', { min: 'low', max: 'xhigh' });
  assert.equal(floored.effort, 'low');
  assert.equal(floored.clamped, true);
});

test('trackResolution: deriveAvailableModels & resolveRoute derive dynamically without hardcoded pool_api_sticky', () => {
  assert.deepEqual(deriveAvailableModels([]), []);

  const models = deriveAvailableModels(SAMPLE_ENDPOINTS);
  assert.deepEqual(models, ['gpt-6.2-astra', 'gpt-6.2-sol', 'gpt-5.4', 'gpt-5.4-mini']);
  assert.equal(models.includes('speech-02-hd'), false);

  // Model-first cross-pool routing picks pool_openai_main for gpt-5.4-mini even if role primary is pool_codex_oauth
  const crossPool = resolveRoute({
    endpoints: SAMPLE_ENDPOINTS,
    roleRoutes: SAMPLE_ROUTES,
    roleId: 'rust_architect',
    studioId: 'code',
    desiredModel: 'gpt-5.4-mini',
  });
  assert.equal(crossPool.ok, true);
  assert.equal(crossPool.poolId, 'pool_openai_main');
  assert.deepEqual(crossPool.poolChain, ['pool_openai_main', 'pool_codex_oauth']);

  // Protocol incompatibility returns explicit Chinese error instead of hardcoded fallback
  const noGemini = resolveRoute({
    endpoints: SAMPLE_ENDPOINTS,
    roleRoutes: SAMPLE_ROUTES,
    desiredKind: 'external_cli',
    desiredBackend: 'gemini',
  });
  assert.equal(noGemini.ok, false);
  assert.equal(noGemini.poolId, null);
  assert.match(noGemini.error ?? '', /未找到协议兼容/);

  const adaptive = buildExecutionTrack({
    endpoints: SAMPLE_ENDPOINTS,
    roleRoutes: SAMPLE_ROUTES,
    roleId: 'rust_architect',
    studioId: 'code',
    mode: 'adaptive',
    model: 'gpt-5.4-mini',
    effort: 'max',
  });
  assert.equal(adaptive.track.track, 'adaptive');
  if (adaptive.track.track === 'adaptive') {
    assert.deepEqual(adaptive.track.pool_chain, ['pool_openai_main', 'pool_codex_oauth']);
    assert.equal(adaptive.track.reasoning_effort, 'medium');
    assert.equal('pool_id' in adaptive.track, false);
  }
  assert.equal(adaptive.clampedEffort.clamped, true);
});

test('trackResolution: resolveConfigCascade handles Thread>Employee>Method>Global, missing_combo_hub & auto_substitute', () => {
  const hubs: ComboHubRecord[] = [
    {
      id: 'hub_code',
      name: 'Code Hub',
      description: '',
      primary_track: {
        track: 'adaptive',
        pool_chain: ['pool_codex_oauth', 'pool_openai_main'],
        model: 'gpt-6.2-astra',
        reasoning_effort: 'high',
        preferred_cli_backend: 'codex',
      },
      step_assignments: [
        {
          role_id: 'rust_architect',
          label: '架构师',
          primary_pool_id: 'pool_codex_oauth',
          fallback_pool_ids: ['pool_openai_main'],
          model: 'gpt-6.2-astra',
          reasoning_effort: 'max',
          tier: 'flagship',
          exclusive_group: 'code_main',
          priority: 100,
          auto_substitute: true,
          preferred_patterns: ['gpt-5.4*'],
          lock_model: false,
        },
      ],
      param_priority: 'role',
      is_builtin: false,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
  ];
  const bindings: MethodComboBinding[] = [
    { method_id: 'm_code', combo_hub_id: 'hub_code', is_recommended: true, sort_order: 1 },
  ];
  const employee: EmployeeRecord = {
    id: 'emp_1',
    department_id: 'dept_1',
    name: '架构师',
    persona_prompt: '',
    avatar_kind: 'code',
    role_id: 'rust_architect',
    method_id: 'm_code',
    combo_hub_id: 'hub_code',
    model_hub: {
      primary_track: hubs[0]!.primary_track,
      step_assignments: hubs[0]!.step_assignments,
      param_priority: 'role',
      usage_priority: { mode: 'matrix' },
    },
    workspace_id: 'ws_1',
    view_kind: 'code',
    status: 'idle',
    sort_order: 1,
    created_at_ms: 1,
    updated_at_ms: 1,
  };

  // Missing thread combo_hub_id falls back gracefully and reports missing_combo_hub
  const missingCascade = resolveConfigCascade({
    thread: {
      role_id: 'rust_architect',
      studio_id: 'code',
      combo_hub_id: 'hub_deleted',
      usage_priority: { mode: 'pinned', pool_id: 'pool_openai_main' },
      pinned_pool_id: 'pool_openai_main',
      track: { track: 'adaptive', pool_chain: ['pool_openai_main'], model: 'gpt-5.4', reasoning_effort: 'high' },
    },
    employee,
    methodId: 'm_code',
    comboHubs: hubs,
    methodComboBindings: bindings,
    endpoints: SAMPLE_ENDPOINTS,
    roleRoutes: SAMPLE_ROUTES,
  });
  assert.equal(missingCascade.context.missing_combo_hub, 'hub_deleted');
  assert.equal(missingCascade.context.combo_hub_source, 'employee');
  assert.equal(missingCascade.context.usage_priority_source, 'thread');
  assert.equal(missingCascade.context.pinned_account_source, 'thread');
  assert.equal(missingCascade.effectivePinnedPoolId, 'pool_openai_main');

  // Auto-substitute triggers when primary pool is cooling down / auth-invalid
  const degradedEndpoints = SAMPLE_ENDPOINTS.map((ep) =>
    ep.id === 'ep_codex_1' ? { ...ep, auth_invalid_at_ms: 1000 } : ep,
  );
  const subCascade = resolveConfigCascade({
    employee,
    methodId: 'm_code',
    comboHubs: hubs,
    methodComboBindings: bindings,
    endpoints: degradedEndpoints,
    roleRoutes: SAMPLE_ROUTES,
  });
  assert.equal(subCascade.substitutedFrom, '↪ 替补 pool_codex_oauth -> pool_openai_main');
  assert.equal(subCascade.context.substituted_from, '↪ 替补 pool_codex_oauth -> pool_openai_main');
  assert.equal(subCascade.effectiveTrack.track, 'native');
  if (subCascade.effectiveTrack.track === 'native') {
    assert.equal(subCascade.effectiveTrack.pool_id, 'pool_openai_main');
    assert.equal(subCascade.effectiveTrack.model, 'gpt-5.4');
  }
});

test('kernelMessageMapper & codeStudioPort: Adaptive track label formatting and dynamic default track', () => {
  assert.equal(
    formatTrackLabel({
      track: 'adaptive',
      pool_chain: ['pool_codex_oauth', 'pool_openai_main'],
      model: 'gpt-6.2-astra',
      reasoning_effort: 'high',
    }),
    '自适应轮转 · gpt-6.2-astra',
  );
  assert.equal(
    formatTrackLabel({
      track: 'adaptive',
      pool_chain: ['pool_codex_oauth'],
      model: null,
      reasoning_effort: null,
    }),
    '自适应轮转 · pool_codex_oauth',
  );

  const threadRec = toThreadRecord({
    id: 'thr_1',
    workspace_id: 'ws_1',
    studio_id: 'code',
    parent_thread_id: null,
    role_id: 'rust_architect',
    title: 'Test',
    active_leaf_id: null,
    track: { track: 'adaptive', pool_chain: ['pool_codex_oauth'], model: null, reasoning_effort: 'high' },
    ext_session_id: null,
    isolation_ref: null,
    status: 'idle',
    archived: false,
    created_at_ms: 1,
    updated_at_ms: 2,
    combo_hub_id: 'hub_code_adaptive',
    usage_priority: { mode: 'pinned', pool_id: 'pool_codex_oauth' },
    pinned_pool_id: 'pool_codex_oauth',
  });
  assert.equal(threadRec.combo_hub_id, 'hub_code_adaptive');
  assert.equal(threadRec.pinned_pool_id, 'pool_codex_oauth');

  const defaultCodeTrack = resolveDefaultCodeTrack({
    endpoints: SAMPLE_ENDPOINTS,
    roleRoutes: SAMPLE_ROUTES,
  });
  assert.equal(defaultCodeTrack.track, 'adaptive');
  if (defaultCodeTrack.track === 'adaptive') {
    assert.deepEqual(defaultCodeTrack.pool_chain, ['pool_codex_oauth', 'pool_openai_main']);
    assert.equal(defaultCodeTrack.model, 'gpt-6.2-astra');
  }

  const emptyCodeTrack = resolveDefaultCodeTrack({});
  assert.equal(emptyCodeTrack.track, 'adaptive');
});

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

test('Composer trackResolution & clampEffort: protocol matching by EndpointKind, Native non-empty model guard, and pre-thread overrides', () => {
  const mixedEndpoints: PoolEndpoint[] = [
    ...SAMPLE_ENDPOINTS,
    {
      id: 'ep_llm_named_acp_decoy',
      pool_id: 'pool_acp_decoy',
      endpoint_kind: {
        kind: 'llm_api',
        protocol: 'openai_completions',
        base_url: 'https://decoy.example.com/v1',
      },
      credential_ref: 'vault:decoy',
      models: [],
      supported_models: [],
      weight: 50,
      max_concurrency: 2,
      enabled: true,
    },
    {
      id: 'ep_custom_driver_1',
      pool_id: 'pool_cli_custom_driver',
      endpoint_kind: {
        kind: 'cli_driver',
        driver_id: 'custom_acp',
        protocol: 'acp',
        command: 'my-agent',
        args: ['--acp'],
        auth_mode: 'host_auth',
      },
      credential_ref: 'host:my-agent',
      models: ['agent-v1'],
      supported_models: ['agent-v1'],
      weight: 90,
      max_concurrency: 2,
      enabled: true,
    },
  ];

  // ACP matches by EndpointKind protocol/driver_id, NEVER by decoy llm_api id containing 'acp'
  const acpSwitch = resolveComposerTrackSwitch({
    modeId: 'acp',
    endpoints: mixedEndpoints,
    roleRoutes: SAMPLE_ROUTES,
    roleId: 'rust_architect',
    studioId: 'code',
    requestedEffort: 'max',
  });
  assert.equal(acpSwitch.ok, true);
  if (acpSwitch.ok) {
    assert.equal(acpSwitch.track.track, 'external_cli');
    if (acpSwitch.track.track === 'external_cli') {
      assert.equal(acpSwitch.track.pool_id, 'pool_cli_custom_driver');
      assert.equal(acpSwitch.track.backend, 'acp');
    }
  }

  // Incompatible protocol fails closed instead of guessing pool_id across protocols
  const missingGemini = resolveComposerTrackSwitch({
    modeId: 'gemini',
    endpoints: mixedEndpoints,
    roleRoutes: SAMPLE_ROUTES,
    roleId: 'rust_architect',
    studioId: 'code',
  });
  assert.equal(missingGemini.ok, false);
  if (!missingGemini.ok) {
    assert.match(missingGemini.error, /未找到协议兼容/);
  }

  // Native rejects empty model instead of emitting model: ''
  const emptyNativeModel = resolveComposerTrackSwitch({
    modeId: 'native',
    endpoints: [mixedEndpoints[3]!], // only ep_llm_named_acp_decoy with models: []
    roleRoutes: [],
    requestedModel: '自动匹配',
  });
  assert.equal(emptyNativeModel.ok, false);
  if (!emptyNativeModel.ok) {
    assert.match(emptyNativeModel.error, /有效模型/);
  }

  // Effort clamping on lightweight model updates track reasoning_effort
  const clampedSwitch = resolveComposerTrackSwitch({
    modeId: 'native',
    endpoints: SAMPLE_ENDPOINTS,
    roleRoutes: SAMPLE_ROUTES,
    roleId: 'rust_architect',
    studioId: 'code',
    requestedModel: 'gpt-5.4-mini',
    requestedEffort: 'max',
  });
  assert.equal(clampedSwitch.ok, true);
  if (clampedSwitch.ok) {
    assert.equal(clampedSwitch.clampedEffort.clamped, true);
    assert.equal(clampedSwitch.clampedEffort.clampedTo, 'medium');
    assert.equal(clampedSwitch.track.track, 'native');
    if (clampedSwitch.track.track === 'native') {
      assert.equal(clampedSwitch.track.model, 'gpt-5.4-mini');
      assert.equal(clampedSwitch.track.reasoning_effort, 'medium');
    }
  }

  // Pre-thread Composer overrides are honored on first thread creation
  const initialOverride = resolveInitialThreadTrack({
    endpoints: mixedEndpoints,
    roleRoutes: SAMPLE_ROUTES,
    comboHubs: [],
    roleId: 'rust_architect',
    studioId: 'code',
    model: 'gpt-5.4-mini',
    effort: 'max',
    preferredTrackMode: { mode: 'native', backend: null },
  });
  assert.equal(initialOverride.track.track, 'native');
  if (initialOverride.track.track === 'native') {
    assert.equal(initialOverride.track.pool_id, 'pool_openai_main');
    assert.equal(initialOverride.track.model, 'gpt-5.4-mini');
    assert.equal(initialOverride.track.reasoning_effort, 'medium');
  }
});

test('Code & Video default tracks resolve non-empty pool_chain from dynamic endpoints and roleRoutes', () => {
  const videoRoutes: RoleRoute[] = [
    ...SAMPLE_ROUTES,
    {
      role_id: 'video_director',
      studio_id: 'video',
      primary_pool_id: 'pool_openai_main',
      fallback_pool_ids: ['pool_codex_oauth'],
    },
  ];

  const codeTrack = resolveDefaultCodeTrack({
    endpoints: SAMPLE_ENDPOINTS,
    roleRoutes: SAMPLE_ROUTES,
  });
  assert.equal(codeTrack.track, 'adaptive');
  if (codeTrack.track === 'adaptive') {
    assert.ok(codeTrack.pool_chain.length > 0);
    assert.deepEqual(codeTrack.pool_chain, ['pool_codex_oauth', 'pool_openai_main']);
  }

  const videoTrack = resolveDefaultVideoTrack(
    {
      endpoints: SAMPLE_ENDPOINTS,
      roleRoutes: videoRoutes,
      comboHubs: [],
    },
    'video_director',
  );
  assert.equal(videoTrack.track, 'adaptive');
  if (videoTrack.track === 'adaptive') {
    assert.ok(videoTrack.pool_chain.length > 0);
    assert.deepEqual(videoTrack.pool_chain, ['pool_openai_main', 'pool_codex_oauth']);
  }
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

test('Pinned(A) single-pool truth, methodComboBindings initial turn dispatch & employee_id thread isolation', async () => {
  const { selectScopedThread } = await import('../src/app/hooks/threadStreamingReducer.ts');

  const endpoints: PoolEndpoint[] = [
    ...SAMPLE_ENDPOINTS,
    {
      id: 'ep_pool_c',
      pool_id: 'pool_backup_c',
      endpoint_kind: {
        kind: 'llm_api',
        protocol: 'openai_completions',
        base_url: 'https://backup.invalid/v1',
      },
      credential_ref: 'vault:backup',
      models: ['gpt-5.4'],
      weight: 50,
      max_concurrency: 2,
      enabled: true,
    },
  ];
  const hubB: ComboHubRecord = {
    id: 'hub_target_b',
    name: 'Target B',
    description: '',
    primary_track: {
      track: 'native',
      pool_id: 'pool_openai_main',
      model: 'gpt-5.4',
      reasoning_effort: 'high',
    },
    step_assignments: [
      {
        role_id: 'rust_architect',
        label: 'Arch',
        primary_pool_id: 'pool_openai_main',
        fallback_pool_ids: ['pool_backup_c'],
        model: 'gpt-5.4',
        reasoning_effort: 'high',
        tier: 'flagship',
        exclusive_group: null,
        priority: 100,
        auto_substitute: true,
        preferred_patterns: [],
        lock_model: false,
      },
    ],
    param_priority: 'panel',
    is_builtin: false,
    created_at_ms: 1,
    updated_at_ms: 1,
  };

  // Pinned(pool_codex_oauth) never expands to [A, B] even when hub primary_track targets pool_openai_main
  const pinnedRes = resolveConfigCascade({
    thread: {
      role_id: 'rust_architect',
      studio_id: 'code',
      combo_hub_id: 'hub_target_b',
      usage_priority: { mode: 'pinned', pool_id: 'pool_codex_oauth' },
      usage_priority_explicit: true,
      pinned_pool_id: 'pool_codex_oauth',
      track: { track: 'native', pool_id: 'pool_openai_main', model: 'gpt-5.4', reasoning_effort: 'high' },
    },
    comboHubs: [hubB],
    endpoints,
    roleRoutes: SAMPLE_ROUTES,
  });
  assert.equal(pinnedRes.effectiveTrack.track, 'external_cli');
  if (pinnedRes.effectiveTrack.track === 'external_cli') {
    assert.equal(pinnedRes.effectiveTrack.pool_id, 'pool_codex_oauth');
  }

  // methodComboBindings propagates on initial turn even when employee has method_id: null & combo_hub_id: null
  const empNoMethod: EmployeeRecord = {
    id: 'emp_proj_method',
    department_id: 'dept_1',
    name: 'Project Member',
    persona_prompt: '',
    avatar_kind: 'code',
    role_id: 'rust_architect',
    method_id: null,
    combo_hub_id: null,
    model_hub: {
      primary_track: null,
      step_assignments: [],
      param_priority: 'panel',
      usage_priority: { mode: 'matrix' },
    },
    workspace_id: 'ws_1',
    view_kind: 'code',
    status: 'idle',
    sort_order: 1,
    created_at_ms: 1,
    updated_at_ms: 1,
  };
  const initialTurn = resolveInitialThreadTrack({
    endpoints,
    roleRoutes: SAMPLE_ROUTES,
    comboHubs: [hubB],
    methodComboBindings: [
      { method_id: 'wf_method_1', combo_hub_id: 'hub_target_b', is_recommended: true, sort_order: 0 },
    ],
    projectMethodId: 'wf_method_1',
    activeEmployee: empNoMethod,
    roleId: 'rust_architect',
    studioId: 'code',
    model: '',
    effort: '',
  });
  assert.equal(initialTurn.cascade.context.combo_hub_id, 'hub_target_b');
  assert.equal(initialTurn.cascade.context.combo_hub_source, 'method');
  assert.equal(initialTurn.track.track, 'adaptive');
  if (initialTurn.track.track === 'adaptive') {
    assert.deepEqual(initialTurn.track.pool_chain, ['pool_openai_main', 'pool_backup_c']);
  }

  // employee_id isolates two employees sharing the same workspace & studio
  const sharedWsThreads = [
    { id: 'thr_emp1', studio_id: 'video', workspace_id: 'ws_vid', archived: false, isolation_ref: null, employee_id: 'emp_1', role_id: 'video_director' },
    { id: 'thr_emp2', studio_id: 'video', workspace_id: 'ws_vid', archived: false, isolation_ref: null, employee_id: 'emp_2', role_id: 'video_director' },
  ];
  assert.equal(
    selectScopedThread(sharedWsThreads, {
      studioId: 'video',
      workspaceId: 'ws_vid',
      preferredThreadId: 'thr_emp1',
      employeeId: 'emp_2',
      roleId: 'video_director',
    })?.id,
    'thr_emp2',
  );
  assert.equal(
    selectScopedThread(sharedWsThreads, {
      studioId: 'video',
      workspaceId: 'ws_vid',
      preferredThreadId: 'thr_emp1',
      employeeId: 'emp_3',
      roleId: 'video_director',
    }),
    null,
  );

  // Legacy unowned threads (employee_id: null) only match when a single employee holds the triplet
  const legacyThreads = [
    { id: 'thr_legacy', studio_id: 'video', workspace_id: 'ws_vid', archived: false, isolation_ref: null, employee_id: null, role_id: 'video_director' },
  ];
  const twoEmployees = [
    {
      id: 'emp_a',
      department_id: 'dept_v',
      name: 'Director A',
      persona_prompt: '',
      avatar_kind: 'orb',
      role_id: 'video_director',
      method_id: null,
      combo_hub_id: null,
      model_hub: { primary_track: null, step_assignments: [], param_priority: 'role' as const, usage_priority: { mode: 'matrix' as const } },
      workspace_id: 'ws_vid',
      view_kind: 'video',
      status: 'idle' as const,
      sort_order: 0,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
    {
      id: 'emp_b',
      department_id: 'dept_v',
      name: 'Director B',
      persona_prompt: '',
      avatar_kind: 'orb',
      role_id: 'video_director',
      method_id: null,
      combo_hub_id: null,
      model_hub: { primary_track: null, step_assignments: [], param_priority: 'role' as const, usage_priority: { mode: 'matrix' as const } },
      workspace_id: 'ws_vid',
      view_kind: 'video',
      status: 'idle' as const,
      sort_order: 1,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
  ];
  assert.equal(
    selectScopedThread(legacyThreads, {
      studioId: 'video',
      workspaceId: 'ws_vid',
      employeeId: 'emp_a',
      roleId: 'video_director',
      employees: twoEmployees,
    }),
    null,
  );
  assert.equal(
    selectScopedThread(legacyThreads, {
      studioId: 'video',
      workspaceId: 'ws_vid',
      employeeId: 'emp_a',
      roleId: 'video_director',
      employees: [twoEmployees[0]!],
    })?.id,
    'thr_legacy',
  );
});

test('rankMethodComboBindings & resolveMethodComboBindingFallback keep Strategy/Workshop/Cascade ordering parity', () => {
  const hubs = [
    {
      id: 'hub_alt_1',
      primary_track: { track: 'adaptive' as const, pool_chain: ['pool_openai_main'], model: 'gpt-4o', reasoning_effort: 'medium' },
      step_assignments: [],
      param_priority: 'role' as const,
    },
    {
      id: 'hub_alt_2',
      primary_track: { track: 'adaptive' as const, pool_chain: ['pool_codex_oauth'], model: 'gpt-5-codex', reasoning_effort: 'high' },
      step_assignments: [],
      param_priority: 'role' as const,
    },
  ];
  const bindings = [
    { method_id: 'm_1', combo_hub_id: 'hub_deleted', is_recommended: true, sort_order: 0 },
    { method_id: 'm_1', combo_hub_id: 'hub_alt_2', is_recommended: false, sort_order: 5 },
    { method_id: 'm_1', combo_hub_id: 'hub_alt_1', is_recommended: false, sort_order: 1 },
  ];

  const ranked = rankMethodComboBindings(bindings, 'm_1', hubs);
  assert.deepEqual(
    ranked.map((r) => r.binding.combo_hub_id),
    ['hub_deleted', 'hub_alt_1', 'hub_alt_2'],
  );

  const fallback = resolveMethodComboBindingFallback(bindings, 'm_1', hubs);
  assert.deepEqual(fallback.skippedMissingHubIds, ['hub_deleted']);
  assert.equal(fallback.selected?.hub?.id, 'hub_alt_1');
  assert.ok(fallback.fallbackReason);

  const cascade = resolveConfigCascade({
    methodId: 'm_1',
    comboHubs: hubs,
    methodComboBindings: bindings,
    endpoints: SAMPLE_ENDPOINTS,
    roleRoutes: SAMPLE_ROUTES,
  });
  assert.equal(cascade.activeHub?.id, 'hub_alt_1');
  assert.equal(cascade.context.missing_combo_hub, 'hub_deleted');
});
