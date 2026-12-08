import assert from 'node:assert/strict';
import test from 'node:test';
import type { AttentionItem, LlmCallTelemetry } from '../src/contracts/os.ts';
import {
  buildTauriHistoryFixture,
  buildTauriOverviewFixture,
  createThread,
  deriveTauriCostMetrics,
  detectBridgeMode,
  hasTauriKernel,
  TauriRuntimeRequiredError,
  fetchBootstrapState,
  listCliDriverPresets,
  listDepartments,
  listRenderJobs,
  listUnifiedMethods,
  listGlobalAssets,
  getTelemetryOverview,
  mapAttentionToApprovalCards,
  resolveAttentionItem,
  sendTurn,
  setRoleRoute,
  subscribeKernelEvent,
  type BootstrapState,
  type TelemetryOverview,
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
  assert.deepEqual(detectBridgeMode(), { kernelConnected: false, mode: 'disconnected' });
});

test('a browser without Tauri invoke rejects bootstrap, catalogs, and video reads', async () => {
  await withMockTauriInternals({}, async () => {
    assert.equal(hasTauriKernel(), false);
    const reads: Array<[string, () => Promise<unknown>]> = [
      ['get_bootstrap_state', fetchBootstrapState],
      ['list_cli_driver_presets', listCliDriverPresets],
      ['list_departments', listDepartments],
      ['list_unified_methods', listUnifiedMethods],
      ['list_global_assets', listGlobalAssets],
      ['get_bootstrap_state', () => listRenderJobs('workspace')],
    ];
    for (const [command, read] of reads) {
      await assert.rejects(read(), (error) =>
        error instanceof TauriRuntimeRequiredError &&
        error.code === 'TAURI_RUNTIME_REQUIRED' &&
        error.command === command);
    }
  });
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

test('subscribeKernelEvent uses plugin:event|listen + transformCallback in Tauri mode and no-ops in disconnected mode', async () => {
  // Disconnected mode safe no-op
  const disconnectedUnsub = subscribeKernelEvent('os://attention-updated', () => {
    throw new Error('should not fire in disconnected mode');
  });
  disconnectedUnsub();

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
