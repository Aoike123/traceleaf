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
