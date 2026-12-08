import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  CONFIG_NAV_SPACES,
  LEFT_PLUGIN_STACK,
  LIBRARY_NAV_SPACES,
  SPACE_REGISTRY,
  STUDIO_NAV_SPACES,
  UTILITY_NAV_SPACES,
} from '../src/app/spaces.ts';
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
import type { SpaceId, StudioSessionCtx } from '../src/contracts/os.ts';
import type { VideoNodeKind, VoiceDocument } from '../src/contracts/video-studio.ts';
import {
  loadCodeWorkspacesSeed,
  loadShellTelemetrySeed,
  loadVideoProjectSeed,
  loadVideoWorkspacesSeed,
} from '../src/lib/external-seeds.ts';
import {
  humanizeEffort,
  humanizeNodeKind,
  humanizePoolId,
  humanizeRoleId,
  humanizeSandbox,
  humanizeTier,
} from '../src/lib/humanize.ts';
import { t, TRANSLATIONS, type TranslationKey } from '../src/lib/i18n.ts';
import * as bridgeExports from '../src/lib/bridge.ts';
import {
  cancelTurn,
  formatBridgeError,
  KernelCommandError,
  listThreadNodes,
  registerWorkspace,
  steerTurn,
  switchBranch,
} from '../src/lib/bridge.ts';
import {
  cancelStudioTurn,
  fetchThreadHistory,
  historyViewToTurnMessages,
  registerStudioWorkspace,
  steerStudioTurn,
  switchThreadBranch,
} from '../src/lib/thread-actions.ts';
import {
  ExternalSeedCodeAdapter,
  TauriCodeStudioAdapter,
} from '../src/studios/code/ports/codeStudioPort.ts';
import {
  ExternalSeedVideoAdapter,
  TauriVideoStudioAdapter,
} from '../src/studios/video/ports/videoStudioPort.ts';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(TESTS_DIR, '..');
const SRC_ROOT = path.join(WEB_ROOT, 'src');

function walkFiles(dir: string, predicate?: (fullPath: string) => boolean): string[] {
  const results: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const fullPath = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...walkFiles(fullPath, predicate));
    } else if (!predicate || predicate(fullPath)) {
      results.push(fullPath);
    }
  }
  return results;
}

function withMockTauriInternals<T>(
  internals: NonNullable<Window['__TAURI_INTERNALS__']>,
  fn: () => Promise<T> | T,
): Promise<T> | T {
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
    const result = fn();
    if (result && typeof (result as Promise<T>).then === 'function') {
      return (result as Promise<T>).finally(restore);
    }
    restore();
    return result;
  } catch (err) {
    restore();
    throw err;
  }
}

function assertStrictVoiceDocSchema(doc: VoiceDocument): void {
  const allowedTopKeys = new Set(['version', 'title', 'voice', 'sentences', 'audio', 'updatedAt']);
  for (const key of Object.keys(doc)) {
    assert.ok(allowedTopKeys.has(key), `unexpected top-level voice key: ${key}`);
  }
  assert.equal(doc.version, 1);
  assert.equal(typeof doc.title, 'string');
  assert.ok(doc.voice === null || /^m_[0-9a-f]{32}$/.test(doc.voice), 'invalid voice timbre id');
  assert.ok(!Number.isNaN(Date.parse(doc.updatedAt)), 'updatedAt must be valid ISO date');
  assert.ok(Array.isArray(doc.sentences) && doc.sentences.length > 0);

  const allowedSentenceKeys = new Set([
    'id',
    'text',
    'voice',
    'gapAfter',
    'state',
    'error',
    'audio',
    'recognized',
    'diff',
    'words',
  ]);
  const allowedAudioKeys = new Set(['file', 'duration', 'sha256', 'sampleRate']);

  for (const sentence of doc.sentences) {
    for (const key of Object.keys(sentence)) {
      assert.ok(allowedSentenceKeys.has(key), `unexpected sentence key: ${key}`);
    }
    assert.ok(typeof sentence.id === 'string' && sentence.id.length > 0);
    assert.equal(typeof sentence.text, 'string');
    assert.ok(['empty', 'ready', 'stale', 'failed'].includes(sentence.state));
    if (sentence.voice !== undefined) {
      assert.match(sentence.voice, /^m_[0-9a-f]{32}$/);
    }
    if (sentence.gapAfter !== undefined) {
      assert.ok(sentence.gapAfter >= 0 && sentence.gapAfter <= 60);
    }
    if (sentence.audio) {
      for (const aKey of Object.keys(sentence.audio)) {
        assert.ok(allowedAudioKeys.has(aKey), `unexpected audio key: ${aKey}`);
      }
      assert.match(sentence.audio.sha256, /^[0-9a-f]{64}$/);
      assert.ok(sentence.audio.duration > 0);
    }
  }
}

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
