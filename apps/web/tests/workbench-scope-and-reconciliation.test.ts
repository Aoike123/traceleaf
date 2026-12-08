import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  mergeScopedTelemetryOverview,
  reconcileTurnAckMessages,
  reconcileTurnMessage,
  toThreadRecord,
} from '../src/app/useTauriKernelSync.ts';
import {
  resolveCodeWorkspaceId,
  selectScopedThread,
  upsertRoleRoute,
} from '../src/app/useWorkbenchActions.ts';
import { historyViewToTurnMessages } from '../src/lib/thread-actions.ts';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(TESTS_DIR, '..');
const SRC_ROOT = path.join(WEB_ROOT, 'src');

test('workspace isolation: resolveCodeWorkspaceId and selectScopedThread prevent cross-workspace bleed', () => {
  const codeProjects = [
    {
      id: 'ws_repo_alpha',
      label: 'Alpha',
      count: 1,
      defaultExpanded: true,
      workspaceId: 'ws_repo_alpha',
      rootPath: 'D:\\Code\\alpha',
      worktrees: [{ id: 'wt-alpha', label: 'alpha', space: 'code' as const, status: 'idle' as const, stat: 'ready' }],
    },
    {
      id: 'ws_repo_beta',
      label: 'Beta',
      count: 1,
      defaultExpanded: true,
      workspaceId: 'ws_repo_beta',
      rootPath: 'D:\\Code\\beta',
      worktrees: [{ id: 'wt-beta', label: 'beta', space: 'code' as const, status: 'idle' as const, stat: 'ready' }],
    },
  ];
  const tauriWorkspaces = [
    { id: 'ws_repo_alpha', studio_id: 'code', root_path: 'D:\\Code\\alpha', display_name: 'Alpha', fingerprint: null, created_at_ms: 1, last_opened_ms: 1 },
    { id: 'ws_repo_beta', studio_id: 'code', root_path: 'D:\\Code\\beta', display_name: 'Beta', fingerprint: null, created_at_ms: 1, last_opened_ms: 1 },
  ];

  assert.equal(
    resolveCodeWorkspaceId({ worktreeLabel: 'wt-beta', codeProjects, tauriWorkspaces }),
    'ws_repo_beta',
  );
  // Unknown worktree across two code workspaces must return undefined instead of defaulting to first workspace.
  assert.equal(
    resolveCodeWorkspaceId({ worktreeLabel: 'wt-unknown', codeProjects, tauriWorkspaces }),
    undefined,
  );

  const threads = [
    { id: 'thr_alpha', studio_id: 'code', workspace_id: 'ws_repo_alpha', archived: false, isolation_ref: 'wt-alpha' },
    { id: 'thr_beta', studio_id: 'code', workspace_id: 'ws_repo_beta', archived: false, isolation_ref: 'wt-beta-other' },
  ];
  assert.equal(
    selectScopedThread(threads, {
      studioId: 'code',
      workspaceId: 'ws_repo_beta',
      preferredThreadId: 'thr_alpha',
      isolationRef: 'wt-beta',
      strictWorkspace: true,
    }),
    null,
  );
  assert.equal(
    selectScopedThread(threads, {
      studioId: 'code',
      workspaceId: 'ws_repo_beta',
      isolationRef: 'wt-beta-other',
      strictWorkspace: true,
    })?.id,
    'thr_beta',
  );
});

test('turn reconciliation & telemetry isolation: idempotent ACK merge, terminal immutability, unknown studio_id preserved', () => {
  const acked = reconcileTurnAckMessages(
    {
      thr_1: [
        {
          id: 'turn_t1',
          threadId: 'thr_1',
          turnId: 't1',
          nodeId: 't1',
          role: 'assistant',
          text: 'delta-first',
          workedSteps: [],
          streaming: false,
          status: 'completed',
          createdAtMs: 100,
        },
      ],
    },
    {
      threadId: 'thr_1',
      turnId: 't1',
      userNodeId: 'node_u_1',
      userText: '请检查构图',
      trackLabel: 'Track A · NativeLoop (gpt-5.4)',
      nowMs: 90,
    },
  );
  assert.equal(acked.thr_1.filter((m) => m.role === 'assistant').length, 1);
  assert.equal(acked.thr_1.filter((m) => m.role === 'user').length, 1);

  const lateStart = reconcileTurnMessage(acked, 'thr_1', 't1', 'Track A', (m) => ({
    ...m,
    streaming: true,
    status: 'streaming',
  }));
  assert.equal(lateStart.thr_1[0].status, 'completed');
  assert.equal(lateStart.thr_1[0].streaming, false);

  const mergedBg = mergeScopedTelemetryOverview(
    {
      llm_call_count: 2,
      media_job_count: 1,
      total_input_tokens: 100,
      total_cache_read_tokens: 20,
      total_cache_write_tokens: 0,
      total_output_tokens: 50,
      total_reasoning_tokens: 10,
      total_llm_cost_usd: 0.05,
      total_media_cost_usd: 0.01,
      total_cost_usd: 0.06,
      ambiguous_media_jobs: 0,
      session_thread_id: 'thr_active',
      session_input_tokens: 100,
      session_output_tokens: 50,
      session_cost_usd: 0.05,
      quota_cycles: [],
    },
    {
      llm_call_count: 4,
      media_job_count: 2,
      total_input_tokens: 500,
      total_cache_read_tokens: 40,
      total_cache_write_tokens: 0,
      total_output_tokens: 220,
      total_reasoning_tokens: 30,
      total_llm_cost_usd: 0.25,
      total_media_cost_usd: 0.02,
      total_cost_usd: 0.27,
      ambiguous_media_jobs: 1,
      session_thread_id: 'thr_background',
      session_input_tokens: 400,
      session_output_tokens: 170,
      session_cost_usd: 0.2,
      quota_cycles: [],
    },
    'thr_active',
  );
  assert.equal(mergedBg?.session_thread_id, 'thr_active');
  assert.equal(mergedBg?.session_cost_usd, 0.05);
  assert.equal(mergedBg?.total_cost_usd, 0.27);
  assert.equal(mergedBg?.ambiguous_media_jobs, 1);

  const extThread = toThreadRecord({
    id: 'thr_audio',
    workspace_id: 'ws_audio',
    studio_id: 'audio_studio',
    parent_thread_id: null,
    role_id: 'sound_designer',
    title: 'Audio Studio',
    active_leaf_id: null,
    track: { track: 'native', pool_id: 'pool_api_sticky', model: 'gpt-5.4', reasoning_effort: 'medium' },
    ext_session_id: null,
    isolation_ref: null,
    status: 'idle',
    archived: false,
    created_at_ms: 1000,
    updated_at_ms: 1000,
  });
  assert.equal(extThread.studio_id, 'audio_studio');

  const updatedRoutes = upsertRoleRoute(
    [
      { role_id: 'reviewer', studio_id: 'code', primary_pool_id: 'pool_a', fallback_pool_ids: [] },
      { role_id: 'reviewer', studio_id: 'video', primary_pool_id: 'pool_b', fallback_pool_ids: [] },
    ],
    { role_id: 'reviewer', studio_id: 'code', primary_pool_id: 'pool_c', fallback_pool_ids: [] },
  );
  assert.equal(updatedRoutes.find((r) => r.studio_id === 'code')?.primary_pool_id, 'pool_c');
  assert.equal(updatedRoutes.find((r) => r.studio_id === 'video')?.primary_pool_id, 'pool_b');
});

test('interrupted turn status stays terminal across history hydration and live reconciliation', () => {
  const parsed = historyViewToTurnMessages({
    thread: {
      id: 'thr_int',
      workspace_id: 'ws_1',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      title: 'Interrupted Turn',
      active_leaf_id: 'n_int',
      track: { track: 'native', pool_id: 'pool_api_sticky', model: 'gpt-5.4', reasoning_effort: 'high' },
      ext_session_id: null,
      isolation_ref: 'wt-1',
      status: 'idle',
      archived: false,
      created_at_ms: 1000,
      updated_at_ms: 2000,
    },
    nodes: [
      {
        id: 'n_int',
        thread_id: 'thr_int',
        parent_node_id: null,
        turn_seq: 1,
        kind: 'message',
        payload_json: JSON.stringify({
          role: 'assistant',
          turn_id: 'turn_int',
          text: 'turn interrupted by process restart',
          status: 'interrupted',
        }),
        created_at_ms: 2000,
      },
    ],
    branch_leaves: ['n_int'],
  });

  assert.equal(parsed.activeMessages.length, 1);
  assert.equal(parsed.activeMessages[0].status, 'interrupted');

  const afterLateStart = reconcileTurnMessage(
    { thr_int: parsed.activeMessages },
    'thr_int',
    'turn_int',
    'Track A',
    (m) => ({ ...m, streaming: true, status: 'streaming' }),
  );
  assert.equal(afterLateStart.thr_int[0].status, 'interrupted');
  assert.equal(afterLateStart.thr_int[0].streaming, false);

  const kernelCtxRaw = fs.readFileSync(
    path.join(SRC_ROOT, 'app', 'contexts', 'KernelSessionContext.tsx'),
    'utf8',
  );
  assert.equal(kernelCtxRaw.includes('setOperationsRevision: () =>'), false);
  const routingPanelRaw = fs.readFileSync(
    path.join(SRC_ROOT, 'stages', 'strategy', 'RoleRoutingPanel.tsx'),
    'utf8',
  );
  assert.equal(routingPanelRaw.includes('./StrategyStage.tsx'), false);
});
