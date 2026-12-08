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
