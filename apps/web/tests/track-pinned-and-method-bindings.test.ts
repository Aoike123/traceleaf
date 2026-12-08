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
