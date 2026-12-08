import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import type { AttentionItem, CliDriverPreset, LlmCallTelemetry } from '../src/contracts/os.ts';
import {
  browserCaptureToThread,
  browserNavigate,
  buildTauriHistoryFixture,
  buildTauriOverviewFixture,
  convertFileSrc,
  createThread,
  deleteComboHub,
  deleteDepartment,
  deleteEmployee,
  deletePoolEndpoint,
  deriveTauriCostMetrics,
  detectBridgeMode,
  fetchBootstrapState,
  forkThread,
  getTelemetryOverview,
  KernelCommandError,
  linkMethodComboHub,
  listAccounts,
  listCliDriverPresets,
  listComboHubs,
  listDepartments,
  listEmployees,
  listPoolStrategies,
  listRecentMediaJobs,
  mapAttentionToApprovalCards,
  probePoolEndpoint,
  resolveAttentionItem,
  sendTurn,
  setEmployeeMethodHub,
  setPoolStrategy,
  setRoleRoute,
  studioCallTool,
  subscribeKernelEvent,
  switchThreadComboHub,
  switchTrack,
  togglePoolEndpoint,
  upsertComboHub,
  upsertDepartment,
  upsertEmployee,
  upsertPoolEndpoint,
  upsertUnifiedMethod,
  listRenderJobs,
  enqueueRender,
  cancelQueuedRender,
  type BootstrapState,
  type KernelEventName,
  type TelemetryOverview,
  type UpsertPoolEndpointRequest,
} from '../src/lib/bridge.ts';

function withMockTauriInternals(
  internals: NonNullable<Window['__TAURI_INTERNALS__']>,
  fn: () => Promise<void> | void,
): Promise<void> | void {
  const globalObj = globalThis as unknown as { window?: Window };
  const hadWindow = Object.prototype.hasOwnProperty.call(globalObj, 'window');
  const prevWindow = globalObj.window;
  globalObj.window = { __TAURI_INTERNALS__: internals } as Window;

  const restore = () => {
    if (hadWindow) {
      globalObj.window = prevWindow;
    } else {
      delete globalObj.window;
    }
  };

  try {
    const res = fn();
    if (res && typeof (res as Promise<void>).then === 'function') {
      return (res as Promise<void>).finally(restore);
    }
    restore();
    return;
  } catch (err) {
    restore();
    throw err;
  }
}

test('fetchBootstrapState invokes get_bootstrap_state via window.__TAURI_INTERNALS__.invoke', async () => {
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
  const sampleBootstrap: BootstrapState = {
    app_version: '0.1.0',
    db_path: 'C:\\Users\\demo\\meridian.db',
    studios: [
      {
        id: 'video',
        label: 'Video Studio',
        icon: 'play',
        concurrency_mode: 'resource_lease',
        cost_unit_label: 'render',
      },
    ],
    workspaces: [],
    threads: [],
    attention_pending_count: 1,
    pool_endpoints: [],
    role_routes: [
      {
        role_id: 'rust_architect',
        studio_id: 'code',
        primary_pool_id: 'pool_codex_oauth',
        fallback_pool_ids: ['pool_api_sticky'],
        primary_track: null,
        updated_at_ms: 1_700_000_000_000,
      },
    ],
    telemetry: {
      llm_call_count: 4,
      media_job_count: 1,
      total_input_tokens: 12_000,
      total_cache_read_tokens: 4_500,
      total_cache_write_tokens: 200,
      total_output_tokens: 340,
      total_reasoning_tokens: 910,
      total_llm_cost_usd: 0.42,
      total_media_cost_usd: 0.18,
      total_cost_usd: 0.6,
      ambiguous_media_jobs: 1,
      quota_cycles: [],
    },
  };

  await withMockTauriInternals(
    {
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args });
        assert.equal(cmd, 'get_bootstrap_state');
        return sampleBootstrap as T;
      },
    },
    async () => {
      assert.deepEqual(detectBridgeMode(), { kernelConnected: true, mode: 'tauri' });
      const boot = await fetchBootstrapState();
      assert.equal(boot.app_version, '0.1.0');
      assert.equal(boot.attention_pending_count, 1);
      assert.equal(boot.telemetry.total_cost_usd, 0.6);
      assert.equal(boot.role_routes[0]?.primary_pool_id, 'pool_codex_oauth');
    },
  );

  assert.equal(calls.length, 1);
  assert.deepEqual(detectBridgeMode(), { kernelConnected: false, mode: 'preview' });
});

test('resolveAttentionItem and setRoleRoute forward exact Tauri IPC commands and payloads', async () => {
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];

  await withMockTauriInternals(
    {
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args });
        if (cmd === 'resolve_attention_item') {
          return {
            id: String(args?.id),
            studio_id: 'video',
            workspace_id: 'ws_1',
            thread_id: 'thr_1',
            kind: 'ambiguous_alert',
            priority: 10,
            summary: 'Ark ambiguous job',
            payload_json: { job_id: 'j_1', resolution: args?.resolution },
            status: 'resolved',
            created_at_ms: 2000,
          } as T;
        }
        if (cmd === 'set_role_route') {
          const route = args?.route as Record<string, unknown>;
          return {
            role_id: String(route.role_id),
            studio_id: String(route.studio_id),
            primary_pool_id: String(route.primary_pool_id),
            fallback_pool_ids: (route.fallback_pool_ids as string[]) ?? [],
            primary_track: null,
            updated_at_ms: 3000,
          } as T;
        }
        throw new Error(`unexpected command: ${cmd}`);
      },
    },
    async () => {
      const resolved = await resolveAttentionItem('att_1', {
        approved: false,
        verified: true,
        outcome: 'human_verified_void',
      });
      assert.equal(resolved.id, 'att_1');
      assert.equal(resolved.status, 'resolved');

      const savedRoute = await setRoleRoute({
        role_id: 'rust_architect',
        studio_id: 'code',
        primary_pool_id: 'pool_api_sticky',
        fallback_pool_ids: ['pool_codex_oauth'],
      });
      assert.equal(savedRoute.primary_pool_id, 'pool_api_sticky');
    },
  );

  assert.equal(calls[0]?.cmd, 'resolve_attention_item');
  assert.equal(calls[0]?.args?.id, 'att_1');
  assert.deepEqual(calls[0]?.args?.resolution, {
    approved: false,
    verified: true,
    outcome: 'human_verified_void',
  });

  assert.equal(calls[1]?.cmd, 'set_role_route');
  assert.deepEqual(calls[1]?.args?.route, {
    role_id: 'rust_architect',
    studio_id: 'code',
    primary_pool_id: 'pool_api_sticky',
    fallback_pool_ids: ['pool_codex_oauth'],
  });
});

test('subscribeKernelEvent uses plugin:event|listen + transformCallback in Tauri mode and no-ops in preview mode', async () => {
  // Preview mode safe no-op
  const previewUnsub = subscribeKernelEvent('os://attention-updated', () => {
    throw new Error('should not fire in preview mode');
  });
  previewUnsub();

  const callbacks = new Map<number, (response: unknown) => void>();
  let nextCbId = 1;
  const invokeCalls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
  const received: unknown[] = [];

  await withMockTauriInternals(
    {
      transformCallback: (cb) => {
        const id = nextCbId++;
        if (cb) callbacks.set(id, cb);
        return id;
      },
      unregisterCallback: (id) => {
        callbacks.delete(id);
      },
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        invokeCalls.push({ cmd, args });
        if (cmd === 'plugin:event|listen') {
          return 77 as T;
        }
        return undefined as T;
      },
    },
    async () => {
      const unsub = subscribeKernelEvent<{ id: string }>('os://attention-updated', (payload) => {
        received.push(payload);
      });
      // Let the listen promise resolve
      await Promise.resolve();
      const cb = callbacks.get(1);
      assert.ok(cb, 'callback should be registered');
      cb({ event: 'os://attention-updated', id: 77, payload: { id: 'att_99' } });
      assert.deepEqual(received, [{ id: 'att_99' }]);

      unsub();
      await Promise.resolve();
    },
  );

  assert.equal(invokeCalls[0]?.cmd, 'plugin:event|listen');
  assert.equal(invokeCalls[0]?.args?.event, 'os://attention-updated');
  assert.equal(invokeCalls[1]?.cmd, 'plugin:event|unlisten');
  assert.equal(invokeCalls[1]?.args?.eventId, 77);
});

test('Exit Gate #5: mapAttentionToApprovalCards maps pending items and removes retry/switch-pool labels on ambiguous_alert', () => {
  const now = 1_700_000_120_000;
  const items: AttentionItem[] = [
    {
      id: 'att_ambig_1',
      studio_id: 'video',
      workspace_id: 'ws_vid',
      thread_id: 'thr_vid_1',
      kind: 'ambiguous_alert',
      priority: 10,
      summary: 'Ark ambiguous job j_039a',
      payload_json: {
        job_id: 'j_039a',
        pool_id: 'pool_media_drivers',
        endpoint_id: 'ep_media_ark',
      },
      status: 'pending',
      created_at_ms: now - 120_000,
    },
    {
      id: 'att_resolved_ignored',
      studio_id: 'code',
      workspace_id: 'ws_code',
      thread_id: 'thr_code_1',
      kind: 'merge_conflict',
      priority: 5,
      summary: 'Already resolved',
      payload_json: {},
      status: 'resolved',
      created_at_ms: now - 60_000,
    },
  ];

  const cards = mapAttentionToApprovalCards(items, now);
  assert.equal(cards.length, 1);

  const ambig = cards[0]!;
  assert.equal(ambig.id, 'att_ambig_1');
  assert.equal(ambig.kind, 'ambiguous_alert');
  assert.equal(ambig.primarySpace, 'video');

  // Must only expose human-verified confirmation buttons (no retry/switch-pool wording)
  const forbiddenPattern = /重跑|重试|retry|switch|切池|切换算力池/i;
  assert.equal(forbiddenPattern.test(ambig.primaryLabel), false);
  assert.equal(forbiddenPattern.test(ambig.secondaryLabel), false);
  assert.equal(forbiddenPattern.test(ambig.primaryDecision ?? ''), false);
  assert.equal(forbiddenPattern.test(ambig.secondaryDecision ?? ''), false);
  assert.ok(ambig.primaryLabel.includes('人工核对'));
  assert.ok(ambig.secondaryLabel.includes('人工核对'));
});

test('Exit Gate #3 & Tauri parity: deriveTauriCostMetrics separates output/reasoning tokens and omits +0.76 preview offset', () => {
  const telemetry: TelemetryOverview = {
    llm_call_count: 5,
    media_job_count: 2,
    total_input_tokens: 24_000,
    total_cache_read_tokens: 9_000,
    total_cache_write_tokens: 500,
    total_output_tokens: 1_250,
    total_reasoning_tokens: 3_480,
    total_llm_cost_usd: 0.31,
    total_media_cost_usd: 0.44,
    total_cost_usd: 0.75,
    ambiguous_media_jobs: 0,
    quota_cycles: [],
  };

  const metrics = deriveTauriCostMetrics(telemetry);
  assert.equal(metrics.outputTokens, 1_250);
  assert.equal(metrics.reasoningTokens, 3_480);
  assert.notEqual(metrics.outputTokens, metrics.reasoningTokens);
  assert.equal(metrics.liveCostUsd, 0.75);
  assert.equal(metrics.sessionCostUsd, 0.75);
  assert.equal(metrics.inputTokens, 24_000);
  assert.equal(metrics.cacheReadTokens, 9_000);
  assert.equal(metrics.sessionTokens, 24_000 + 1_250 + 3_480 + 500);
});

test('createThread, sendTurn, and getTelemetryOverview(threadId) forward exact Tauri IPC commands', async () => {
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];

  await withMockTauriInternals(
    {
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args });
        if (cmd === 'create_thread') {
          const spec = args?.spec as Record<string, unknown>;
          return {
            thread_id: 'thr_new_1',
            active_leaf_id: null,
            track: spec.track,
          } as T;
        }
        if (cmd === 'send_turn') {
          return {
            thread_id: String(args?.threadId),
            turn_id: 'turn_1',
            user_node_id: 'node_1',
            turn_seq: 1,
            event: {
              type: 'turn_started',
              thread_id: String(args?.threadId),
              turn_id: 'turn_1',
              parent_node_id: null,
              track: {
                track: 'native',
                pool_id: 'pool_api_sticky',
                model: 'gpt-5.4',
                reasoning_effort: 'high',
              },
            },
          } as T;
        }
        if (cmd === 'get_telemetry_overview') {
          return {
            llm_call_count: 1,
            media_job_count: 0,
            total_input_tokens: 100,
            total_cache_read_tokens: 0,
            total_cache_write_tokens: 0,
            total_output_tokens: 20,
            total_reasoning_tokens: 50,
            total_llm_cost_usd: 0.01,
            total_media_cost_usd: 0,
            total_cost_usd: 0.01,
            ambiguous_media_jobs: 0,
            quota_cycles: [],
            session_thread_id: (args?.threadId as string | undefined) ?? null,
            session_llm_call_count: args?.threadId ? 1 : 0,
            session_output_tokens: args?.threadId ? 20 : 0,
            session_reasoning_tokens: args?.threadId ? 50 : 0,
            session_cost_usd: args?.threadId ? 0.01 : 0,
          } as T;
        }
        throw new Error(`unexpected command: ${cmd}`);
      },
    },
    async () => {
      const thr = await createThread({
        workspace_id: 'ws_code',
        studio_id: 'code',
        role_id: 'rust_architect',
        title: 'Test thread',
        track: {
          track: 'native',
          pool_id: 'pool_api_sticky',
          model: 'gpt-5.4',
          reasoning_effort: 'high',
        },
      });
      assert.equal(thr.thread_id, 'thr_new_1');

      const turn = await sendTurn(thr.thread_id, {
        text: 'hello kernel',
        image_paths: [],
        focus_json: { worktree: 'wt-os-pool' },
      });
      assert.equal(turn.thread_id, 'thr_new_1');
      assert.equal(turn.turn_seq, 1);

      const globalOverview = await getTelemetryOverview();
      assert.equal(globalOverview.session_thread_id, null);

      const scopedOverview = await getTelemetryOverview(thr.thread_id);
      assert.equal(scopedOverview.session_thread_id, 'thr_new_1');
      assert.equal(scopedOverview.session_output_tokens, 20);
      assert.equal(scopedOverview.session_reasoning_tokens, 50);
    },
  );

  assert.equal(calls[0]?.cmd, 'create_thread');
  assert.equal(calls[1]?.cmd, 'send_turn');
  assert.equal(calls[1]?.args?.threadId, 'thr_new_1');
  assert.deepEqual(calls[2], { cmd: 'get_telemetry_overview', args: {} });
  assert.deepEqual(calls[3], { cmd: 'get_telemetry_overview', args: { threadId: 'thr_new_1' } });
});

test('Exit Gate #3 · Tauri overview & history builders yield $0.00 and 0 output/reasoning on empty ledger and never leak preview or company totals into session', () => {
  const emptyOverview = buildTauriOverviewFixture(null);
  assert.equal(emptyOverview.sessionCostUsd, 0);
  assert.equal(emptyOverview.sessionCostUsd.toFixed(2), '0.00');
  assert.equal(emptyOverview.outputTokens, 0);
  assert.equal(emptyOverview.reasoningTokens, 0);
  assert.equal(emptyOverview.inputTokens, 0);
  assert.equal(emptyOverview.cacheReadTokens, 0);
  assert.equal(emptyOverview.sessionTokens, 0);
  assert.equal(emptyOverview.callCount, 0);
  assert.equal(emptyOverview.streamTokPerSec, 0);
  assert.equal(emptyOverview.avgTokPerSec, 0);
  assert.equal(emptyOverview.medianTokPerSec, 0);
  assert.equal(emptyOverview.endToEndTokPerSec, 0);
  assert.equal(emptyOverview.ttftSec, 0);
  assert.deepEqual(emptyOverview.modelSpeeds, []);
  assert.deepEqual(emptyOverview.tokenRows, []);

  const emptyHistory = buildTauriHistoryFixture(null);
  for (const periodKey of ['today', '7d', '30d', 'all'] as const) {
    const p = emptyHistory.periods[periodKey];
    assert.equal(p.costUsd, 0);
    assert.equal(p.costUsd.toFixed(2), '0.00');
    assert.equal(p.outputTokens, 0);
    assert.equal(p.reasoningTokens, 0);
    assert.equal(p.inputTokens, 0);
    assert.equal(p.cacheReadTokens, 0);
    assert.equal(p.tokens, 0);
    assert.equal(p.calls, 0);
  }
  assert.deepEqual(emptyHistory.models, []);
  assert.deepEqual(emptyHistory.sessionList, []);

  // Company-wide totals must NOT bleed into session-scoped overview when session_* fields are absent
  const companyOnlyLedger: TelemetryOverview = {
    llm_call_count: 8,
    media_job_count: 1,
    total_input_tokens: 50_000,
    total_cache_read_tokens: 12_000,
    total_cache_write_tokens: 400,
    total_output_tokens: 1_800,
    total_reasoning_tokens: 6_200,
    total_llm_cost_usd: 1.45,
    total_media_cost_usd: 0.55,
    total_cost_usd: 2.0,
    ambiguous_media_jobs: 0,
    quota_cycles: [],
  };

  const sessionWithoutScopedFields = buildTauriOverviewFixture(companyOnlyLedger);
  assert.equal(sessionWithoutScopedFields.sessionCostUsd, 0);
  assert.equal(sessionWithoutScopedFields.outputTokens, 0);
  assert.equal(sessionWithoutScopedFields.reasoningTokens, 0);
  assert.equal(sessionWithoutScopedFields.callCount, 0);

  const hydratedHistory = buildTauriHistoryFixture(companyOnlyLedger);
  assert.equal(hydratedHistory.periods.all.costUsd, 2.0);
  assert.equal(hydratedHistory.periods.all.outputTokens, 1_800);
  assert.equal(hydratedHistory.periods.all.reasoningTokens, 6_200);
  assert.notEqual(
    hydratedHistory.periods.all.outputTokens,
    hydratedHistory.periods.all.reasoningTokens,
  );
  assert.equal(
    hydratedHistory.periods.all.tokens,
    50_000 + 1_800 + 6_200 + 400,
  );

  // Thread-scoped session_* metrics + live runtime call samples
  const threadScopedLedger: TelemetryOverview = {
    ...companyOnlyLedger,
    session_thread_id: 'thr_active',
    session_llm_call_count: 2,
    session_input_tokens: 3_000,
    session_cache_read_tokens: 1_000,
    session_cache_write_tokens: 100,
    session_output_tokens: 210,
    session_reasoning_tokens: 640,
    session_llm_cost_usd: 0.12,
    session_media_cost_usd: 0,
    session_cost_usd: 0.12,
  };
  const liveCalls: LlmCallTelemetry[] = [
    {
      id: 'c_live_1',
      dedupe_key: 'dk_1',
      workspace_id: 'ws_code',
      studio_id: 'code',
      thread_id: 'thr_active',
      parent_thread_id: null,
      deliverable_id: null,
      workflow_phase: null,
      purpose: 'main',
      track_kind: 'native',
      pool_id: 'pool_api_sticky',
      endpoint_id: 'ep_1',
      model: 'gpt-5.4',
      input_tokens: 3_000,
      cache_read_tokens: 1_000,
      cache_write_tokens: 100,
      output_tokens: 210,
      reasoning_tokens: 640,
      ttft_ms: 850,
      stream_duration_ms: 4200,
      stream_tok_per_sec: 142.5,
      context: null,
      cost_usd: 0.12,
      cost_source: 'list_price',
      created_at_ms: 1_700_000_000_000,
    },
  ];
  const scopedOverview = buildTauriOverviewFixture(threadScopedLedger, {
    threadCalls: liveCalls,
  });
  assert.equal(scopedOverview.callCount, 2);
  assert.equal(scopedOverview.sessionCostUsd, 0.12);
  assert.equal(scopedOverview.outputTokens, 210);
  assert.equal(scopedOverview.reasoningTokens, 640);
  assert.notEqual(scopedOverview.outputTokens, scopedOverview.reasoningTokens);
  assert.equal(scopedOverview.sessionTokens, 3_000 + 210 + 640 + 100);
  assert.equal(scopedOverview.streamTokPerSec, 142.5);
  assert.equal(scopedOverview.modelSpeeds.length, 1);
  assert.equal(scopedOverview.modelSpeeds[0]?.outputTokens, 210);
  assert.equal(scopedOverview.modelSpeeds[0]?.reasoningTokens, 640);
});

test('listCliDriverPresets, upsertPoolEndpoint, and togglePoolEndpoint forward exact Tauri IPC commands and work in preview mode', async () => {
  // Preview fallback behavior
  const previewPresets = await listCliDriverPresets();
  assert.ok(previewPresets.some((p) => p.driver_id === 'agy' && p.protocol === 'acp'));
  assert.ok(previewPresets.some((p) => p.driver_id === 'codex' && p.protocol === 'codex_app_server'));

  const request: UpsertPoolEndpointRequest = {
    id: 'ep_cli_agy_1',
    pool_id: 'pool_cli_agy',
    endpoint_kind: {
      kind: 'cli_driver',
      driver_id: 'agy',
      protocol: 'acp',
      command: 'agy',
      args: ['acp'],
      auth_mode: 'isolated_home',
      isolated_home: '~/.meridian/homes/agy',
    },
    credential_ref: 'home:agy',
    models: ['agy'],
    weight: 100,
    max_concurrency: 2,
    enabled: true,
  };

  const previewSaved = await upsertPoolEndpoint(request);
  assert.equal(previewSaved.id, 'ep_cli_agy_1');
  assert.equal(previewSaved.pool_id, 'pool_cli_agy');
  assert.equal(previewSaved.endpoint_kind.kind, 'cli_driver');

  const previewToggled = await togglePoolEndpoint('ep_cli_agy_1', false);
  assert.equal(previewToggled.id, 'ep_cli_agy_1');
  assert.equal(previewToggled.enabled, false);

  // Tauri IPC command & payload forwarding
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
  const tauriPreset: CliDriverPreset = {
    driver_id: 'agy',
    display_name: 'Antigravity (agy)',
    protocol: 'acp',
    command: 'agy',
    args: ['acp'],
    auth_mode: 'isolated_home',
    mcp_server_name: 'meridian',
    detected_path: 'C:\\tools\\agy.exe',
  };

  await withMockTauriInternals(
    {
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args });
        if (cmd === 'list_cli_driver_presets') {
          return [tauriPreset] as T;
        }
        if (cmd === 'upsert_pool_endpoint') {
          const req = args?.request as UpsertPoolEndpointRequest;
          return {
            ...req,
            weight: req.weight ?? 100,
            max_concurrency: req.max_concurrency ?? 2,
            enabled: req.enabled ?? true,
          } as T;
        }
        if (cmd === 'toggle_pool_endpoint') {
          return {
            ...request,
            weight: 100,
            max_concurrency: 2,
            enabled: Boolean(args?.enabled),
          } as T;
        }
        throw new Error(`unexpected command: ${cmd}`);
      },
    },
    async () => {
      const presets = await listCliDriverPresets();
      assert.equal(presets.length, 1);
      assert.equal(presets[0]?.detected_path, 'C:\\tools\\agy.exe');

      const saved = await upsertPoolEndpoint(request);
      assert.equal(saved.pool_id, 'pool_cli_agy');
      assert.equal(saved.endpoint_kind.kind, 'cli_driver');

      const toggled = await togglePoolEndpoint('ep_cli_agy_1', false);
      assert.equal(toggled.enabled, false);
    },
  );

  assert.deepEqual(calls[0], { cmd: 'list_cli_driver_presets', args: {} });
  assert.equal(calls[1]?.cmd, 'upsert_pool_endpoint');
  assert.deepEqual(calls[1]?.args?.request, request);
  assert.deepEqual(calls[2], {
    cmd: 'toggle_pool_endpoint',
    args: { id: 'ep_cli_agy_1', enabled: false },
  });
});

test('listRenderJobs, enqueueRender, and cancelQueuedRender forward unified studio_call_tool and cancel_queued_render IPC', async () => {
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];

  await withMockTauriInternals(
    {
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args });
        if (cmd === 'get_bootstrap_state') {
          return {
            app_version: '0.1.0',
            db_path: 'memory',
            studios: [],
            workspaces: [
              {
                id: 'ws_vid',
                studio_id: 'video',
                root_path: 'D:\\work\\video',
                display_name: 'Video',
                fingerprint: null,
                created_at_ms: 1,
                last_opened_ms: 1,
              },
            ],
            threads: [
              {
                id: 'thr_vid',
                workspace_id: 'ws_vid',
                studio_id: 'video',
                parent_thread_id: null,
                role_id: 'director',
                title: 'Main',
                active_leaf_id: null,
                track: { track: 'native', pool_id: 'api', model: 'gpt-5.4', reasoning_effort: null },
                ext_session_id: null,
                isolation_ref: null,
                status: 'idle',
                archived: false,
                created_at_ms: 1,
                updated_at_ms: 1,
              },
            ],
            attention_pending_count: 0,
            pool_endpoints: [],
            role_routes: [],
            telemetry: {
              llm_call_count: 0,
              media_job_count: 0,
              total_input_tokens: 0,
              total_cache_read_tokens: 0,
              total_cache_write_tokens: 0,
              total_output_tokens: 0,
              total_reasoning_tokens: 0,
              total_llm_cost_usd: 0,
              total_media_cost_usd: 0,
              total_cost_usd: 0,
              ambiguous_media_jobs: 0,
              quota_cycles: [],
              session_thread_id: null,
            },
          } as T;
        }
        if (cmd === 'studio_call_tool') {
          const call = args?.call as { name: string };
          if (call.name === 'vw_export_status') {
            return {
              ok: true,
              content: [
                {
                  jobs: [{ job_id: 'j_1', deliverable_id: 'proj_1', workspace_id: 'ws_vid', status: 'running' }],
                  stats: { limit: 2 },
                },
              ],
            } as T;
          }
          if (call.name === 'vw_export_render') {
            return { ok: true, content: [{ job: { job_id: 'j_1', status: 'running' }, stats: { limit: 2 } }] } as T;
          }
        }
        if (cmd === 'cancel_queued_render') {
          return [{ id: String(args?.id), project_id: 'proj_1', state: 'cancelled' }] as T;
        }
        throw new Error(`unexpected command: ${cmd}`);
      },
    },
    async () => {
      const queue = await listRenderJobs('ws_vid');
      assert.equal(queue.limit, 2);
      assert.equal(queue.jobs[0]?.state, 'running');

      await enqueueRender('proj_1', 'ws_vid');
      const cancelled = await cancelQueuedRender('j_1');
      assert.equal(cancelled[0]?.state, 'cancelled');
    },
  );

  const studioCalls = calls.filter((c) => c.cmd === 'studio_call_tool');
  assert.equal(studioCalls.length, 2);
  assert.equal(studioCalls[0]?.args?.studioId, 'video');
  assert.equal(studioCalls[1]?.args?.studioId, 'video');
  const cancelCall = calls.find((c) => c.cmd === 'cancel_queued_render');
  assert.deepEqual(cancelCall, { cmd: 'cancel_queued_render', args: { id: 'j_1' } });
});

test('forkThread, studioCallTool, convertFileSrc, secret forwarding, pool strategies, and browserCaptureToThread enforce IPC parity', async () => {
  // Preview mode checks
  assert.equal(convertFileSrc('D:\\Video\\clip.mp4'), null);
  const previewFork = await forkThread('thr_src', 'node_3', '  Fork Title  ');
  assert.ok(previewFork.thread_id.startsWith('thr_fork_'));
  assert.equal(previewFork.active_leaf_id, 'node_3');

  await assert.rejects(
    () =>
      studioCallTool(
        'code',
        {
          studio_id: 'code',
          workspace_id: 'ws_1',
          root_path: 'D:\\Code\\demo',
          thread_id: 'thr_1',
          role_id: 'rust_architect',
        },
        { name: 'code_diff', arguments: {} },
      ),
    /Tauri 内核未连接/,
  );

  const previewStrat = await setPoolStrategy('pool_api_sticky', 'lowest_latency');
  assert.deepEqual(previewStrat, { pool_api_sticky: 'lowest_latency' });

  // Preview browser capture fails honestly when no frame exists
  await browserNavigate('thr_browser_preview', 'https://example.com');
  await assert.rejects(() => browserCaptureToThread('thr_browser_preview'), /无可截取/);

  // Tauri mode checks
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
  await withMockTauriInternals(
    {
      convertFileSrc: (filePath: string, protocol?: string) =>
        `${protocol ?? 'asset'}://localhost/${encodeURIComponent(filePath)}`,
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args });
        if (cmd === 'fork_thread') {
          return {
            thread_id: 'thr_forked_99',
            active_leaf_id: String(args?.fromNodeId),
            track: {
              track: 'native',
              pool_id: 'pool_api_sticky',
              model: 'gpt-5.4',
              reasoning_effort: 'high',
            },
          } as T;
        }
        if (cmd === 'studio_call_tool') {
          return {
            ok: true,
            content: [{ ok: true, echoed: (args?.call as { name: string }).name }],
            wrote_targets: [],
            workspace_released: false,
          } as T;
        }
        if (cmd === 'upsert_pool_endpoint') {
          const req = args?.request as UpsertPoolEndpointRequest;
          return {
            id: req.id,
            pool_id: req.pool_id,
            endpoint_kind: req.endpoint_kind,
            credential_ref: req.credential_ref,
            models: req.models,
            weight: req.weight ?? 100,
            max_concurrency: req.max_concurrency ?? 2,
            enabled: req.enabled ?? true,
          } as T;
        }
        if (cmd === 'list_pool_strategies') {
          return { pool_api_sticky: 'sticky_priority', pool_codex_oauth: 'most_remaining' } as T;
        }
        if (cmd === 'set_pool_strategy') {
          return { [String(args?.poolId)]: args?.strategy } as T;
        }
        if (cmd === 'browser_capture_to_thread') {
          return {
            summary: 'Captured example.com',
            image_path: 'C:\\data\\browser_captures\\thr_1\\cap.png',
            url: 'https://example.com',
            width: 1280,
            height: 800,
          } as T;
        }
        throw new Error(`unexpected command: ${cmd}`);
      },
    },
    async () => {
      assert.equal(
        convertFileSrc('D:\\Video\\clip.mp4'),
        'asset://localhost/D%3A%5CVideo%5Cclip.mp4',
      );
      assert.equal(
        convertFileSrc('D:\\Video\\clip.mp4', 'stream'),
        'stream://localhost/D%3A%5CVideo%5Cclip.mp4',
      );

      const forked = await forkThread('thr_parent', 'node_7', '  New Branch  ');
      assert.equal(forked.thread_id, 'thr_forked_99');

      const toolRes = await studioCallTool<{ ok: boolean; echoed: string }>(
        'code',
        {
          studio_id: 'code',
          workspace_id: 'ws_1',
          root_path: 'D:\\Code\\demo',
          thread_id: 'thr_1',
          role_id: 'rust_architect',
        },
        { call_id: 'call_custom_1', name: 'code_diff', arguments: { scope: 'all' } },
      );
      assert.equal(toolRes.ok, true);
      assert.equal(toolRes.content[0]?.echoed, 'code_diff');

      const secretReq: UpsertPoolEndpointRequest = {
        id: 'ep_api_1',
        pool_id: 'pool_api_sticky',
        endpoint_kind: {
          kind: 'llm_api',
          protocol: 'openai_responses',
          base_url: 'https://api.openai.com/v1',
        },
        credential_ref: 'vault:ep_api_1',
        models: ['gpt-5.4'],
        secret: 'sk-test-secret-value',
      };
      const savedEp = await upsertPoolEndpoint(secretReq);
      assert.equal('secret' in savedEp, false);

      const strategies = await listPoolStrategies();
      assert.equal(strategies.pool_api_sticky, 'sticky_priority');
      const updatedStrategies = await setPoolStrategy('pool_api_sticky', 'weighted_round_robin');
      assert.equal(updatedStrategies.pool_api_sticky, 'weighted_round_robin');

      const capture = await browserCaptureToThread('thr_1');
      assert.equal(capture.url, 'https://example.com');
      assert.equal(capture.width, 1280);
      assert.equal(capture.height, 800);
      assert.ok(capture.image_path.endsWith('cap.png'));
    },
  );

  // Preview fallback for upsertPoolEndpoint with secret must never echo secret back in PoolEndpointView
  const previewEp = await upsertPoolEndpoint({
    id: 'ep_preview_secret',
    pool_id: 'pool_api_sticky',
    endpoint_kind: {
      kind: 'llm_api',
      protocol: 'openai_responses',
      base_url: 'https://api.openai.com/v1',
    },
    credential_ref: 'vault:ep_preview_secret',
    models: ['gpt-5.4'],
    secret: 'sk-preview-only',
  });
  assert.equal('secret' in previewEp, false);

  assert.deepEqual(calls[0], {
    cmd: 'fork_thread',
    args: { threadId: 'thr_parent', fromNodeId: 'node_7', title: 'New Branch' },
  });
  assert.equal(calls[1]?.cmd, 'studio_call_tool');
  assert.equal(calls[1]?.args?.studioId, 'code');
  assert.deepEqual(calls[1]?.args?.call, {
    call_id: 'call_custom_1',
    name: 'code_diff',
    arguments: { scope: 'all' },
  });
  assert.equal(calls[2]?.cmd, 'upsert_pool_endpoint');
  assert.equal(
    (calls[2]?.args?.request as UpsertPoolEndpointRequest).secret,
    'sk-test-secret-value',
  );
  assert.deepEqual(calls[3], { cmd: 'list_pool_strategies', args: {} });
  assert.deepEqual(calls[4], {
    cmd: 'set_pool_strategy',
    args: { poolId: 'pool_api_sticky', strategy: 'weighted_round_robin' },
  });
  assert.deepEqual(calls[5], {
    cmd: 'browser_capture_to_thread',
    args: { threadId: 'thr_1' },
  });
});

test('IPC_CONTRACT 3-way parity: bridge covers all 69 Tauri commands and 4 os://* runtime events', () => {
  const EXPECTED_COMMANDS_69 = [
    // Core & Governance (33)
    'get_bootstrap_state',
    'list_attention_queue',
    'resolve_attention_item',
    'list_dept_tickets',
    'evaluate_qa_gate',
    'list_ceo_digest',
    'list_accounts',
    'set_account_circuit_breaker',
    'list_pool_endpoints',
    'list_pool_strategies',
    'set_pool_strategy',
    'list_cli_driver_presets',
    'upsert_pool_endpoint',
    'toggle_pool_endpoint',
    'list_role_routes',
    'set_role_route',
    'list_role_profiles',
    'list_unified_methods',
    'resolve_role_binding',
    'request_method_change',
    'launch_playbook_run',
    'set_run_tier',
    'create_thread',
    'fork_thread',
    'send_turn',
    'steer_turn',
    'cancel_turn',
    'list_thread_nodes',
    'switch_branch',
    'register_workspace',
    'studio_call_tool',
    'cancel_queued_render',
    'get_telemetry_overview',
    // Group A: AssetHub (5)
    'list_global_assets',
    'upsert_global_asset',
    'trash_global_asset',
    'restore_global_asset',
    'apply_asset_to_project',
    // Group B: Method CRUD, Binding & Guardrails (6)
    'upsert_unified_method',
    'delete_unified_method',
    'get_project_method_binding',
    'bind_project_method',
    'get_execution_guardrails',
    'update_execution_guardrails',
    // Group C: In-Thread Browser Session (6)
    'get_browser_session',
    'browser_navigate',
    'browser_takeover',
    'browser_resume',
    'browser_capture_to_thread',
    'resolve_browser_approval',
    // Group D: Cleanup & Quota Cycle Drill (3)
    'list_cleanup_candidates',
    'execute_session_cleanup',
    'get_quota_cycle_drill',
    // Group E: Track Switch, Endpoint Probe/Delete & Media Jobs (4: #54-#57)
    'switch_track',
    'probe_pool_endpoint',
    'delete_pool_endpoint',
    'list_recent_media_jobs',
    // Group F: Dynamic Departments, Employees & N:M ComboHubs (12: #58-#69)
    'list_departments',
    'upsert_department',
    'delete_department',
    'list_employees',
    'upsert_employee',
    'delete_employee',
    'set_employee_method_hub',
    'list_combo_hubs',
    'upsert_combo_hub',
    'delete_combo_hub',
    'link_method_combo_hub',
    'switch_thread_combo_hub',
  ] as const;

  assert.equal(EXPECTED_COMMANDS_69.length, 69);
  assert.equal(new Set(EXPECTED_COMMANDS_69).size, 69);

  const testsDir = path.dirname(fileURLToPath(import.meta.url));
  const srcRoot = path.resolve(testsDir, '..', 'src');
  const bridgeDir = path.join(srcRoot, 'lib', 'bridge');
  const bridgeSource = fs
    .readdirSync(bridgeDir)
    .filter((file) => file.endsWith('.ts'))
    .map((file) => fs.readFileSync(path.join(bridgeDir, file), 'utf8'))
    .join('\n');

  for (const cmd of EXPECTED_COMMANDS_69) {
    assert.ok(
      bridgeSource.includes(`'${cmd}'`),
      `bridge/ must invoke registered IPC command '${cmd}'`,
    );
  }

  const EXPECTED_EVENTS_4: readonly KernelEventName[] = [
    'os://attention-updated',
    'os://telemetry-updated',
    'os://runtime-event',
    'os://runtime-lagged',
  ];
  assert.equal(EXPECTED_EVENTS_4.length, 4);

  const typesRaw = fs.readFileSync(path.join(bridgeDir, 'types.ts'), 'utf8');
  const syncRaw = fs.readFileSync(path.join(srcRoot, 'app', 'useTauriKernelSync.ts'), 'utf8');
  for (const eventName of EXPECTED_EVENTS_4) {
    assert.ok(
      typesRaw.includes(`'${eventName}'`),
      `bridge/types.ts must declare KernelEventName '${eventName}'`,
    );
    assert.ok(
      syncRaw.includes(`'${eventName}'`),
      `useTauriKernelSync.ts must subscribe to '${eventName}'`,
    );
  }
});

test('Commands #54-#69: preview fallbacks & Tauri IPC forwarding for Adaptive track, probes, org & ComboHubs', async () => {
  // Preview mode checks
  const depts = await listDepartments();
  assert.ok(depts.length >= 2);
  assert.equal(depts.some((d) => d.id === 'ceo'), false);

  const createdDept = await upsertDepartment({ name: '测试部门', description: 'QA' });
  assert.equal(createdDept.name, '测试部门');

  const createdEmp = await upsertEmployee({
    department_id: createdDept.id,
    name: '测试专员',
    role_id: 'custom_qa',
    view_kind: 'code',
  });
  assert.equal(createdEmp.department_id, createdDept.id);
  const deptEmployees = await listEmployees(createdDept.id);
  assert.equal(deptEmployees.some((e) => e.id === createdEmp.id), true);

  const customHub = await upsertComboHub({
    name: '自定义组合',
    primary_track: {
      track: 'adaptive',
      pool_chain: ['pool_codex_oauth', 'pool_api_sticky'],
      model: 'gpt-6.2-astra',
      reasoning_effort: 'high',
    },
  });
  const linked = await linkMethodComboHub('code-crud-feature-v1', customHub.id, {
    isRecommended: true,
    sortOrder: 2,
  });
  assert.ok(linked.some((b) => b.combo_hub_id === customHub.id));

  const updatedEmp = await setEmployeeMethodHub(
    createdEmp.id,
    'code-crud-feature-v1',
    customHub.id,
  );
  assert.equal(updatedEmp.combo_hub_id, customHub.id);

  // Built-in ComboHub deletion must reject
  const allHubs = await listComboHubs();
  const builtinHub = allHubs.find((h) => h.is_builtin);
  assert.ok(builtinHub);
  await assert.rejects(() => deleteComboHub(builtinHub.id), /不可删除/);

  const switchedHubThread = await switchThreadComboHub(
    'thr_code_wt1',
    customHub.id,
    createdEmp.id,
    { mode: 'pinned', pool_id: 'pool_codex_oauth' },
    'pool_codex_oauth',
  );
  assert.equal(switchedHubThread.combo_hub_id, customHub.id);
  assert.deepEqual(switchedHubThread.usage_priority, { mode: 'pinned', pool_id: 'pool_codex_oauth' });
  assert.equal(switchedHubThread.pinned_pool_id, 'pool_codex_oauth');

  // Switching to an incompatible multi-pool track while pinned must fail with conflict unless unpinPool=true
  await assert.rejects(
    () =>
      switchTrack('thr_code_wt1', {
        track: 'adaptive',
        pool_chain: ['pool_codex_oauth', 'pool_api_sticky'],
        model: 'gpt-6.2-sol',
        reasoning_effort: 'high',
      }),
    /pinned_pool_conflict/,
  );

  const switchedTrackThread = await switchTrack(
    'thr_code_wt1',
    {
      track: 'adaptive',
      pool_chain: ['pool_codex_oauth', 'pool_api_sticky'],
      model: 'gpt-6.2-sol',
      reasoning_effort: 'high',
    },
    true,
  );
  assert.equal(switchedTrackThread.track.track, 'adaptive');
  assert.equal(switchedTrackThread.pinned_pool_id, null);
  assert.deepEqual(switchedTrackThread.usage_priority, { mode: 'matrix' });

  const probe = await probePoolEndpoint('ep_openai_primary');
  assert.equal(probe.endpoint_id, 'ep_openai_primary');
  assert.ok(probe.detected_models.length > 0);

  const mediaJobs = await listRecentMediaJobs('ws_vid_mv', 5);
  assert.ok(mediaJobs.length >= 1);

  await deleteComboHub(customHub.id);
  await deleteEmployee(createdEmp.id);
  await deleteDepartment(createdDept.id);
  await deletePoolEndpoint('ep_nonexistent');

  // Tauri mode IPC forwarding checks
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
  await withMockTauriInternals(
    {
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args });
        if (cmd === 'switch_track') {
          return {
            id: String(args?.threadId),
            workspace_id: 'ws_1',
            studio_id: 'code',
            parent_thread_id: null,
            role_id: 'rust_architect',
            title: 'Code',
            active_leaf_id: null,
            track: args?.track,
            ext_session_id: null,
            isolation_ref: null,
            status: 'idle',
            archived: false,
            created_at_ms: 1,
            updated_at_ms: 2,
          } as T;
        }
        if (cmd === 'probe_pool_endpoint') {
          return {
            endpoint_id: String(args?.endpointId),
            ok: true,
            status: 'ok',
            latency_ms: 42,
            http_status: 200,
            detected_models: ['gpt-5.4'],
            message: 'ok',
          } as T;
        }
        if (cmd === 'delete_pool_endpoint') return undefined as T;
        if (cmd === 'list_recent_media_jobs') return [] as T;
        if (cmd === 'switch_thread_combo_hub') {
          return {
            id: String(args?.threadId),
            workspace_id: 'ws_1',
            studio_id: 'code',
            parent_thread_id: null,
            role_id: 'rust_architect',
            title: 'Code',
            active_leaf_id: null,
            track: { track: 'adaptive', pool_chain: ['p1'], model: 'm1', reasoning_effort: 'high' },
            ext_session_id: null,
            isolation_ref: null,
            status: 'idle',
            archived: false,
            created_at_ms: 1,
            updated_at_ms: 2,
            combo_hub_id: args?.comboHubId,
            usage_priority: args?.usagePriority ?? { mode: 'matrix' },
            pinned_pool_id: args?.pinnedPoolId ?? null,
          } as T;
        }
        throw new Error(`unexpected command: ${cmd}`);
      },
    },
    async () => {
      const tr = await switchTrack('thr_t1', {
        track: 'adaptive',
        pool_chain: ['p_a', 'p_b'],
        model: 'm_1',
        reasoning_effort: 'high',
      });
      assert.equal(tr.track.track, 'adaptive');
      const pr = await probePoolEndpoint('ep_1');
      assert.equal(pr.ok, true);
      await deletePoolEndpoint('ep_1');
      const mj = await listRecentMediaJobs('ws_1', 10);
      assert.deepEqual(mj, []);
      const sw = await switchThreadComboHub('thr_t1', 'hub_1', 'emp_1', { mode: 'matrix' }, null);
      assert.equal(sw.combo_hub_id, 'hub_1');
    },
  );

  assert.deepEqual(
    calls.map((c) => c.cmd),
    [
      'switch_track',
      'probe_pool_endpoint',
      'delete_pool_endpoint',
      'list_recent_media_jobs',
      'switch_thread_combo_hub',
    ],
  );
  assert.deepEqual(calls[4]?.args, {
    threadId: 'thr_t1',
    comboHubId: 'hub_1',
    persistForEmployeeId: 'emp_1',
    usagePriority: { mode: 'matrix' },
    pinnedPoolId: null,
  });
});

test('Wave A-2 parity: switchThreadComboHub preview NotFound/mismatch errors, nullable AttentionItem.thread_id, nullable AccountView.calendar.run & BootstrapState descriptors', async () => {
  // Missing threadId in preview mode must reject with NotFound instead of synthesizing a thread
  await assert.rejects(
    () => switchThreadComboHub('thr_does_not_exist', 'hub_code_adaptive'),
    (err: unknown) => err instanceof KernelCommandError && err.code === 'NotFound',
  );

  // Missing comboHubId in preview mode must reject with NotFound
  await assert.rejects(
    () => switchThreadComboHub('thr_code_wt1', 'hub_does_not_exist'),
    (err: unknown) => err instanceof KernelCommandError && err.code === 'NotFound',
  );

  // Studio mismatch between employee and thread must reject
  await assert.rejects(
    () => switchThreadComboHub('thr_code_wt1', null, 'emp_video_director'),
    (err: unknown) => err instanceof KernelCommandError && err.code === 'InvalidArgument',
  );

  // Threadless workspace alert (thread_id: null) maps cleanly without synthesizing 'ceo'
  const threadlessCards = mapAttentionToApprovalCards([
    {
      id: 'attn_null_thread',
      studio_id: 'video',
      workspace_id: 'ws_vid_mv',
      thread_id: null,
      kind: 'ambiguous_alert',
      priority: 100,
      summary: 'Untracked media ambiguous outcome',
      payload_json: { job_id: 'j_null_1', pool_id: 'pool_media_drivers' },
      status: 'pending',
      created_at_ms: Date.now(),
    },
  ]);
  assert.equal(threadlessCards.length, 1);
  assert.match(threadlessCards[0]!.command, /workspace: ws_vid_mv/);
  assert.equal(threadlessCards[0]!.command.includes('thread: null'), false);

  // Nullable calendar[].run & 3rd studio method scope parity
  await withMockTauriInternals(
    {
      invoke: async <T = unknown>(cmd: string): Promise<T> => {
        if (cmd === 'list_accounts') {
          return [
            {
              id: 'acct_1',
              name: 'Main',
              platform: 'youtube',
              workspace_id: 'ws_vid_mv',
              tier_id: 'flagship',
              daily_spend_usd: 0,
              daily_cap_usd: 20,
              monthly_spend_usd: 0,
              monthly_cap_usd: 200,
              frozen: false,
              circuit_reason: null,
              calendar: [
                {
                  project_id: 'proj_unscheduled',
                  title: 'Pending Slot',
                  scheduled_at_ms: 1700000000000,
                  status: 'planned',
                  method_id: null,
                  thread_id: null,
                  run: null,
                },
              ],
            },
          ] as T;
        }
        if (cmd === 'get_bootstrap_state') {
          return {
            app_version: '0.1.0',
            db_path: 'memory',
            studios: [],
            workspaces: [],
            threads: [],
            attention_pending_count: 0,
            pool_endpoints: [],
            role_routes: [],
            telemetry: {
              llm_call_count: 0,
              media_job_count: 0,
              total_input_tokens: 0,
              total_cache_read_tokens: 0,
              total_cache_write_tokens: 0,
              total_output_tokens: 0,
              total_reasoning_tokens: 0,
              total_llm_cost_usd: 0,
              total_media_cost_usd: 0,
              total_cost_usd: 0,
              ambiguous_media_jobs: 0,
              quota_cycles: [],
            },
            studio_descriptors: [
              {
                id: 'research',
                label: 'Research Studio',
                icon: 'search',
                concurrency_mode: 'resource_lease',
                cost_unit_label: null,
                capabilities: {
                  supports_canvas: false,
                  supports_timeline: false,
                  supports_worktree: false,
                  supports_media_drivers: false,
                  supports_tts: false,
                  supports_browser_session: true,
                  default_role_id: 'researcher',
                  label_zh: '深度调研室',
                  crumb_root_zh: '深度调研',
                },
              },
            ],
            media_driver_descriptors: [],
            cli_presets: [],
          } as T;
        }
        throw new Error(`unexpected: ${cmd}`);
      },
    },
    async () => {
      const accounts = await listAccounts();
      assert.equal(accounts[0]?.calendar[0]?.run, null);
      const boot = await fetchBootstrapState();
      assert.equal(boot.studio_descriptors?.[0]?.id, 'research');
    },
  );

  const researchMethod = await upsertUnifiedMethod({
    scope: 'research',
    title: '深度行业调研',
    steps_json: [{ id: 's1', title: '检索一手信源', owner_role: 'researcher' }],
  });
  assert.equal(researchMethod.scope, 'research');
});

test('createThread overrides, switchTrack unpinPool, and MediaJobStatus resolved contract parity', async () => {
  const recorded: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
  await withMockTauriInternals(
    {
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        recorded.push({ cmd, args });
        if (cmd === 'create_thread') {
          return {
            thread_id: 'thr_override_1',
            active_leaf_id: null,
            track: (args?.spec as Record<string, unknown>)?.track,
          } as T;
        }
        if (cmd === 'switch_track') {
          return {
            id: String(args?.threadId),
            workspace_id: 'ws_1',
            studio_id: 'code',
            parent_thread_id: null,
            role_id: 'rust_architect',
            title: 'Code',
            active_leaf_id: null,
            track: args?.track,
            ext_session_id: null,
            isolation_ref: null,
            status: 'idle',
            archived: false,
            created_at_ms: 1,
            updated_at_ms: 2,
            pinned_pool_id: args?.unpinPool ? null : 'pool_api_sticky',
          } as T;
        }
        if (cmd === 'list_recent_media_jobs') {
          return [
            {
              job_id: 'job_resolved_1',
              workspace_id: 'ws_1',
              studio_id: 'video',
              thread_id: null,
              deliverable_id: null,
              node_id: null,
              pack: 'generation',
              operation: 'generate_video',
              pool_id: 'pool_media',
              endpoint_id: 'ep_media_1',
              driver_id: 'mock_video',
              model: 'gen-v1',
              status: 'resolved',
              duration_ms: 500,
              cost_usd: 0.25,
              output_rel_path: null,
              created_at_ms: 1,
              finished_at_ms: 501,
            },
          ] as T;
        }
        throw new Error(`unexpected: ${cmd}`);
      },
    },
    async () => {
      await createThread({
        workspace_id: 'ws_1',
        studio_id: 'code',
        role_id: 'rust_architect',
        title: 'Override thread',
        track: { track: 'native', pool_id: 'pool_api_sticky', model: 'gpt-5.4', reasoning_effort: 'high' },
        combo_hub_id: 'hub_code_adaptive',
        usage_priority: { mode: 'pinned', pool_id: 'pool_api_sticky' },
        usage_priority_explicit: true,
        pinned_pool_id: 'pool_api_sticky',
      });

      const unpinned = await switchTrack(
        'thr_override_1',
        { track: 'adaptive', pool_chain: ['pool_backup'], model: 'gpt-5.4', reasoning_effort: 'high' },
        true,
      );
      assert.equal(unpinned.pinned_pool_id, null);

      const jobs = await listRecentMediaJobs('ws_1', 10);
      assert.equal(jobs[0]?.status, 'resolved');
    },
  );

  assert.equal(recorded[0]?.cmd, 'create_thread');
  assert.deepEqual(recorded[0]?.args, {
    spec: {
      workspace_id: 'ws_1',
      studio_id: 'code',
      role_id: 'rust_architect',
      title: 'Override thread',
      track: { track: 'native', pool_id: 'pool_api_sticky', model: 'gpt-5.4', reasoning_effort: 'high' },
      parent_thread_id: null,
      employee_id: null,
      combo_hub_id: 'hub_code_adaptive',
      usage_priority: { mode: 'pinned', pool_id: 'pool_api_sticky' },
      usage_priority_explicit: true,
      pinned_pool_id: 'pool_api_sticky',
    },
  });
  assert.equal(recorded[1]?.cmd, 'switch_track');
  assert.equal(recorded[1]?.args?.unpinPool, true);
});
