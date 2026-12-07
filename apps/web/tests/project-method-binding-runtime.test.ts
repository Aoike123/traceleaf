import assert from 'node:assert/strict';
import test from 'node:test';
import {
  applyProjectMethodBindingCache,
  bindAndCacheProjectMethod,
  resolveActiveWorkspaceId,
  syncProjectMethodBindingForWorkspace,
} from '../src/app/hooks/projectMethodBinding.ts';
import { dispatchStudioTurnAction } from '../src/app/hooks/threadStreamingReducer.ts';
import { resolveConfigCascade } from '../src/app/hooks/trackResolution.ts';
import type {
  ComboHubRecord,
  EmployeeRecord,
  MethodComboBinding,
  PoolEndpoint,
  RoleRoute,
  ThreadNode,
  ThreadRecord,
} from '../src/contracts/os.ts';
import { getProjectMethodBinding } from '../src/lib/bridge.ts';

function withMockTauriInvoke<T>(
  invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>,
  fn: () => Promise<T>,
): Promise<T> {
  const prevWindow = (globalThis as { window?: unknown }).window;
  (globalThis as { window?: unknown }).window = {
    __TAURI_INTERNALS__: { invoke },
  };
  return fn().finally(() => {
    if (prevWindow === undefined) {
      delete (globalThis as { window?: unknown }).window;
    } else {
      (globalThis as { window?: unknown }).window = prevWindow;
    }
  });
}

const TEST_ENDPOINTS: PoolEndpoint[] = [
  {
    id: 'ep_api_alpha',
    pool_id: 'pool_api_sticky',
    endpoint_kind: {
      kind: 'llm_api',
      protocol: 'openai_responses',
      base_url: 'https://api.openai.com/v1',
    },
    credential_ref: 'vault:openai',
    models: ['gpt-5.4'],
    supported_models: ['gpt-5.4', 'gpt-5.4-mini'],
    weight: 100,
    max_concurrency: 4,
    enabled: true,
    credential_bound: true,
  },
  {
    id: 'ep_codex_beta',
    pool_id: 'pool_codex_oauth',
    endpoint_kind: {
      kind: 'cli_oauth',
      backend: 'codex',
      isolated_home: '/tmp/cli/codex',
      account_id: 'acct_beta',
    },
    credential_ref: 'home:codex',
    models: ['gpt-6.2-astra'],
    supported_models: ['gpt-6.2-astra'],
    weight: 100,
    max_concurrency: 2,
    enabled: true,
    credential_bound: true,
  },
];

const TEST_ROUTES: RoleRoute[] = [
  {
    role_id: 'video_director',
    studio_id: 'video',
    primary_pool_id: 'pool_api_sticky',
    fallback_pool_ids: [],
  },
];

const HUB_RECOMMENDED_A: ComboHubRecord = {
  id: 'hub_method_alpha',
  name: '做法 Alpha 推荐组合',
  description: '',
  primary_track: {
    track: 'native',
    pool_id: 'pool_api_sticky',
    model: 'gpt-5.4-mini',
    reasoning_effort: 'medium',
  },
  step_assignments: [
    {
      role_id: 'video_director',
      label: '视频导演',
      primary_pool_id: 'pool_api_sticky',
      fallback_pool_ids: [],
      model: 'gpt-5.4-mini',
      reasoning_effort: 'medium',
      tier: 'balanced',
      exclusive_group: null,
      priority: 1,
      auto_substitute: false,
      preferred_patterns: [],
      lock_model: false,
    },
  ],
  param_priority: 'role',
  is_builtin: false,
  created_at_ms: 1,
  updated_at_ms: 1,
};

const HUB_RECOMMENDED_B: ComboHubRecord = {
  id: 'hub_method_beta',
  name: '做法 Beta 推荐组合',
  description: '',
  primary_track: {
    track: 'external_cli',
    backend: 'codex',
    pool_id: 'pool_codex_oauth',
    model: 'gpt-6.2-astra',
    reasoning_effort: 'high',
  },
  step_assignments: [
    {
      role_id: 'video_director',
      label: '视频导演',
      primary_pool_id: 'pool_codex_oauth',
      fallback_pool_ids: [],
      model: 'gpt-6.2-astra',
      reasoning_effort: 'high',
      tier: 'deep',
      exclusive_group: null,
      priority: 1,
      auto_substitute: false,
      preferred_patterns: [],
      lock_model: false,
    },
  ],
  param_priority: 'role',
  is_builtin: false,
  created_at_ms: 1,
  updated_at_ms: 1,
};

const METHOD_COMBO_BINDINGS: MethodComboBinding[] = [
  {
    method_id: 'method_alpha',
    combo_hub_id: 'hub_method_alpha',
    is_recommended: true,
    sort_order: 0,
  },
  {
    method_id: 'method_beta',
    combo_hub_id: 'hub_method_beta',
    is_recommended: true,
    sort_order: 0,
  },
];

const UNBOUND_EMPLOYEE: EmployeeRecord = {
  id: 'emp_director_unbound',
  department_id: 'dept_video',
  name: '未绑做法导演',
  persona_prompt: '',
  avatar_kind: 'director',
  role_id: 'video_director',
  method_id: null,
  combo_hub_id: null,
  model_hub: {
    primary_track: null,
    step_assignments: [],
    param_priority: 'role',
    usage_priority: { mode: 'matrix' },
  },
  workspace_id: 'ws_vid_mv',
  view_kind: 'video',
  status: 'idle',
  sort_order: 0,
  created_at_ms: 1,
  updated_at_ms: 1,
};

test('runtime projectMethodId lookup feeds resolveConfigCascade and first-turn createStudioThread without manual injection', async () => {
  let serverBoundMethod: string | null = 'method_alpha';
  const createdSpecs: Array<Record<string, unknown>> = [];
  let bindingsCache: Record<string, string | null> = {};

  await withMockTauriInvoke(
    async (cmd, args) => {
      if (cmd === 'get_project_method_binding') {
        assert.equal(args?.workspaceId, 'ws_vid_mv');
        return {
          workspace_id: 'ws_vid_mv',
          method_id: serverBoundMethod,
          method_version: 1,
          active_phase: 'script',
          updated_at_ms: Date.now(),
        };
      }
      if (cmd === 'bind_project_method') {
        serverBoundMethod = (args?.methodId as string | null) ?? null;
        return {
          workspace_id: String(args?.workspaceId),
          method_id: serverBoundMethod,
          method_version: 1,
          active_phase: 'script',
          updated_at_ms: Date.now(),
        };
      }
      if (cmd === 'create_thread') {
        const spec = (args?.spec ?? {}) as Record<string, unknown>;
        createdSpecs.push(spec);
        return {
          thread_id: `thr_created_${createdSpecs.length}`,
          workspace_id: String(spec.workspace_id ?? 'ws_vid_mv'),
          studio_id: String(spec.studio_id ?? 'video'),
          role_id: String(spec.role_id ?? 'video_director'),
          track: spec.track,
        };
      }
      if (cmd === 'send_turn') {
        return {
          thread_id: String(args?.threadId ?? 'thr_created_1'),
          turn_id: 'turn_1',
          user_node_id: 'node_u1',
          turn_seq: 1,
        };
      }
      if (cmd === 'get_telemetry_overview') {
        return {
          llm_call_count: 0,
          media_job_count: 0,
          total_input_tokens: 0,
          total_cache_read_tokens: 0,
          total_output_tokens: 0,
          total_reasoning_tokens: 0,
          total_cost_usd: 0,
          quota_cycles: [],
          session_thread_id: null,
        };
      }
      throw new Error(`unexpected command: ${cmd}`);
    },
    async () => {
      // 1. Resolve activeWorkspaceId from workspace/project/employee state
      const workspaces = [
        {
          id: 'ws_vid_mv',
          studio_id: 'video' as const,
          root_path: 'D:\\Projects\\spring-launch-mv',
          display_name: 'spring-launch-mv',
          fingerprint: 'fp1',
          created_at_ms: 1,
          last_opened_ms: 1,
        },
      ];
      const activeWorkspaceId = resolveActiveWorkspaceId({
        studioId: 'video',
        activeEmployee: UNBOUND_EMPLOYEE,
        activeVideoProject: { id: 'spring-launch-60s', workspaceId: 'ws_vid_mv' },
        worktreeLabel: '',
        codeProjects: [],
        tauriWorkspaces: workspaces,
      });
      assert.equal(activeWorkspaceId, 'ws_vid_mv');

      // 2. Fetch getProjectMethodBinding(activeWorkspaceId) and populate catalog cache
      const synced = await syncProjectMethodBindingForWorkspace(
        activeWorkspaceId!,
        getProjectMethodBinding,
      );
      assert.ok(synced);
      bindingsCache = applyProjectMethodBindingCache(
        bindingsCache,
        synced.workspaceId,
        synced.methodId,
      );
      const derivedProjectMethodId = bindingsCache[activeWorkspaceId!] ?? null;
      assert.equal(derivedProjectMethodId, 'method_alpha');

      // 3. Verify resolveConfigCascade consumes catalog-synced projectMethodId
      const inherited = resolveConfigCascade({
        thread: null,
        employee: UNBOUND_EMPLOYEE,
        projectMethodId: derivedProjectMethodId,
        comboHubs: [HUB_RECOMMENDED_A, HUB_RECOMMENDED_B],
        methodComboBindings: METHOD_COMBO_BINDINGS,
        endpoints: TEST_ENDPOINTS,
        roleRoutes: TEST_ROUTES,
      });
      assert.equal(inherited.context.combo_hub_source, 'method');
      assert.equal(inherited.activeHub?.id, 'hub_method_alpha');
      assert.deepEqual(inherited.effectiveTrack, {
        track: 'native',
        pool_id: 'pool_api_sticky',
        model: 'gpt-5.4-mini',
        reasoning_effort: 'medium',
      });

      // 4. First-turn dispatchStudioTurnAction creates thread with method_alpha's recommended ComboHub
      let threads: ThreadRecord[] = [];
      let nodes: ThreadNode[] = [];
      const activeThreadIdRef = { current: null as string | null };
      const ok = await dispatchStudioTurnAction(
        {
          bridge: { mode: 'tauri', kernelConnected: true },
          endpoints: TEST_ENDPOINTS,
          roleRoutes: TEST_ROUTES,
          comboHubs: [HUB_RECOMMENDED_A, HUB_RECOMMENDED_B],
          methodComboBindings: METHOD_COMBO_BINDINGS,
          projectMethodId: derivedProjectMethodId,
          activeEmployee: UNBOUND_EMPLOYEE,
          threads,
          threadNodes: nodes,
          tauriWorkspaces: workspaces,
          tauriThreadsRef: { current: [] },
          activeThreadIdRef,
          activeVideoProjectId: 'spring-launch-60s',
          activeVideoProjectIdRef: { current: 'spring-launch-60s' },
          model: '',
          effort: '',
          worktree: '',
          setActiveThreadId: (id) => {
            activeThreadIdRef.current = id;
          },
          setThreads: (updater) => {
            threads = updater(threads);
          },
          setThreadNodes: (updater) => {
            nodes = updater(nodes);
          },
          setMessagesByThread: () => {},
          setTauriThreads: () => {},
          setTauriTelemetry: () => {},
          pushMessage: () => {},
        },
        {
          target: 'ops',
          studioId: 'video',
          roleId: 'video_director',
          title: 'Video · spring-launch-60s',
          text: '按项目绑定做法执行第一轮',
          focusJson: {},
          workspaceId: activeWorkspaceId!,
        },
      );
      assert.equal(ok, true);
      assert.equal(createdSpecs.length, 1);
      assert.deepEqual(createdSpecs[0]?.track, {
        track: 'native',
        pool_id: 'pool_api_sticky',
        model: 'gpt-5.4-mini',
        reasoning_effort: 'medium',
      });

      // 5. Re-bind workspace to method_beta -> refresh cache -> next thread uses hub_method_beta
      const rebound = await bindAndCacheProjectMethod(activeWorkspaceId!, 'method_beta');
      bindingsCache = applyProjectMethodBindingCache(
        bindingsCache,
        rebound.workspace_id,
        rebound.method_id,
      );
      const refreshedSynced = await syncProjectMethodBindingForWorkspace(
        activeWorkspaceId!,
        getProjectMethodBinding,
      );
      assert.equal(refreshedSynced?.methodId, 'method_beta');
      const nextProjectMethodId = bindingsCache[activeWorkspaceId!] ?? null;
      assert.equal(nextProjectMethodId, 'method_beta');

      activeThreadIdRef.current = null;
      threads = [];
      const ok2 = await dispatchStudioTurnAction(
        {
          bridge: { mode: 'tauri', kernelConnected: true },
          endpoints: TEST_ENDPOINTS,
          roleRoutes: TEST_ROUTES,
          comboHubs: [HUB_RECOMMENDED_A, HUB_RECOMMENDED_B],
          methodComboBindings: METHOD_COMBO_BINDINGS,
          projectMethodId: nextProjectMethodId,
          activeEmployee: UNBOUND_EMPLOYEE,
          threads,
          threadNodes: nodes,
          tauriWorkspaces: workspaces,
          tauriThreadsRef: { current: [] },
          activeThreadIdRef,
          activeVideoProjectId: 'spring-launch-60s',
          activeVideoProjectIdRef: { current: 'spring-launch-60s' },
          model: '',
          effort: '',
          worktree: '',
          setActiveThreadId: (id) => {
            activeThreadIdRef.current = id;
          },
          setThreads: (updater) => {
            threads = updater(threads);
          },
          setThreadNodes: (updater) => {
            nodes = updater(nodes);
          },
          setMessagesByThread: () => {},
          setTauriThreads: () => {},
          setTauriTelemetry: () => {},
          pushMessage: () => {},
        },
        {
          target: 'ops',
          studioId: 'video',
          roleId: 'video_director',
          title: 'Video · spring-launch-60s',
          text: '切换做法后的第一轮',
          focusJson: {},
          workspaceId: activeWorkspaceId!,
        },
      );
      assert.equal(ok2, true);
      assert.equal(createdSpecs.length, 2);
      assert.deepEqual(createdSpecs[1]?.track, {
        track: 'external_cli',
        backend: 'codex',
        pool_id: 'pool_codex_oauth',
        model: 'gpt-6.2-astra',
        reasoning_effort: 'high',
      });
    },
  );
});
