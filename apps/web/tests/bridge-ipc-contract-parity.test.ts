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
