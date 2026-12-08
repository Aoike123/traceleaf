import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ackQueueHeadDispatch,
  approveVideoPhaseGateAction,
  buildCodeSessionCtx,
  dispatchStudioTurnAction,
  enqueueThreadQueueItem,
  failQueueHeadDispatch,
  findMatchingPhaseGateAttention,
  getNextAutoDispatchItem,
  markQueueHeadDispatching,
  migrateThreadQueueScope,
  resolveAssistantFocus,
  resolveAtomicJumpBinding,
  selectScopedThread,
  steerTurnAction,
  type TurnQueueMap,
} from '../src/app/hooks/threadStreamingReducer.ts';
import { createThreadMessagesStore } from '../src/app/contexts/threadMessagesStore.ts';
import type { ThreadRecord } from '../src/contracts/os.ts';
import type { VideoCanvasDocument, VideoFocusSelection } from '../src/contracts/video-studio.ts';
import {
  buildAmbiguousResolutionPayload,
  filterScopedPendingAttentions,
  mapAttentionToApprovalCards,
} from '../src/lib/bridge/attention-cards.ts';
import {
  configurePreviewSimulation,
  createThread,
  resetPreviewSimulation,
  resolveEffectiveBridgeInfo,
  sendTurn,
} from '../src/lib/bridge/core.ts';
import { getQuickJumpShortcutLabel, t } from '../src/lib/i18n.ts';
import { resolveRetryDispatch } from '../src/shell/composerMeta.ts';
import {
  createEmptyTrashSnapshot,
  executeLockedBatchTrashDelete,
} from '../src/stages/assets/assetTrashBatch.ts';
import {
  pushCompositionHistory,
  redoCompositionHistory,
  undoCompositionHistory,
  type CompositionHistoryMap,
} from '../src/studios/video/director/timelineHistory.ts';
import {
  configurePreviewVideoPort,
  ExternalSeedVideoAdapter,
  resetPreviewVideoPort,
} from '../src/studios/video/ports/previewVideoPort.ts';
import {
  canvasDocumentReducer,
  INITIAL_CANVAS_STATE,
} from '../src/studios/video/state/useCanvasDocumentActions.ts';
import { reloadSingleConflictedSlot } from '../src/studios/video/state/useVideoWorkspace.ts';
import { compositionSaveSlot, type WorkspaceSaves } from '../src/studios/video/state/workspaceSaveQueue.ts';
import {
  createEmptyComposition,
  DEFAULT_ASPECT_STORAGE_KEY,
  DEFAULT_FPS_STORAGE_KEY,
  readVideoCreationDefaults,
  resolveVideoAspectDimensions,
} from '../src/studios/video/ports/videoPortShared.ts';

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

test('ambiguous_alert workspace/thread isolation, unified resolution payload, and pure canvas reducer', () => {
  const items = [
    {
      id: 'att_match_thread',
      studio_id: 'code',
      workspace_id: 'ws_code_1',
      thread_id: 'thr_1',
      kind: 'ambiguous_alert' as const,
      priority: 10,
      summary: 'Thread 1 alert',
      payload_json: {},
      status: 'pending' as const,
      created_at_ms: 1,
    },
    {
      id: 'att_match_ws_null',
      studio_id: 'code',
      workspace_id: 'ws_code_1',
      thread_id: null,
      kind: 'ambiguous_alert' as const,
      priority: 10,
      summary: 'Workspace 1 system alert',
      payload_json: {},
      status: 'pending' as const,
      created_at_ms: 2,
    },
    {
      id: 'att_other_thread',
      studio_id: 'code',
      workspace_id: 'ws_code_1',
      thread_id: 'thr_2',
      kind: 'ambiguous_alert' as const,
      priority: 10,
      summary: 'Thread 2 alert',
      payload_json: {},
      status: 'pending' as const,
      created_at_ms: 3,
    },
    {
      id: 'att_other_ws',
      studio_id: 'video',
      workspace_id: 'ws_vid_1',
      thread_id: null,
      kind: 'ambiguous_alert' as const,
      priority: 10,
      summary: 'Video workspace alert',
      payload_json: {},
      status: 'pending' as const,
      created_at_ms: 4,
    },
  ];

  const scoped = filterScopedPendingAttentions({
    pendingItems: items,
    resolvedApprovals: {},
    studioId: 'code',
    workspaceId: 'ws_code_1',
    threadId: 'thr_1',
  });
  assert.deepEqual(
    scoped.map((i) => i.id),
    ['att_match_thread', 'att_match_ws_null'],
  );

  assert.deepEqual(buildAmbiguousResolutionPayload('billed'), {
    approved: true,
    verified: true,
    outcome: 'billed',
    decision: 'confirmed_succeeded',
  });
  assert.deepEqual(buildAmbiguousResolutionPayload('not_billed'), {
    approved: false,
    verified: true,
    outcome: 'not_billed',
    decision: 'confirmed_not_billed',
  });

  // Pure canvasDocumentReducer
  const initialDoc: VideoCanvasDocument = {
    version: 1,
    projectId: 'p1',
    title: 'Canvas',
    rootComposition: 'main.composition.json',
    viewport: { x: 0, y: 0, k: 1 },
    nodes: [],
    edges: [],
    groups: [],
    comments: [],
    references: [],
    productSources: {},
    updatedAt: '2026-12-07T00:00:00Z',
  };
  let state = canvasDocumentReducer(INITIAL_CANVAS_STATE, { type: 'HYDRATE', doc: initialDoc });
  state = canvasDocumentReducer(state, {
    type: 'COMMIT',
    updater: (prev) => ({
      ...prev,
      nodes: [
        ...prev.nodes,
        { id: 'n1', kind: 'text', asset: 'a.txt', label: 'A', x: 0, y: 0, w: 120, h: 80 },
      ],
    }),
    recordUndo: true,
    persist: true,
  });
  assert.equal(state.doc?.nodes.length, 1);
  assert.equal(state.undoStack.length, 1);
  assert.equal(state.persistSeq, 1);

  state = canvasDocumentReducer(state, { type: 'UNDO' });
  assert.equal(state.doc?.nodes.length, 0);
  assert.equal(state.redoStack.length, 1);
  assert.equal(state.persistSeq, 2);

  state = canvasDocumentReducer(state, { type: 'REDO' });
  assert.equal(state.doc?.nodes.length, 1);
  assert.equal(state.persistSeq, 3);
});

test('Atomic jump binding to a branch with no existing thread enters pending-new-thread state and never falls back to another branch', () => {
  const existingThread: ThreadRecord = {
    id: 'thr_main',
    workspace_id: 'ws_code_1',
    studio_id: 'code',
    parent_thread_id: null,
    role_id: 'rust_architect',
    employee_id: 'emp_code_1',
    title: 'Main Branch Thread',
    active_leaf_id: null,
    track: { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null },
    ext_session_id: null,
    status: 'idle',
    isolation_ref: 'wt-main',
    archived: false,
    created_at_ms: 90,
    updated_at_ms: 100,
  };
  const bound = resolveAtomicJumpBinding({
    target: {
      studioId: 'code',
      workspaceId: 'ws_code_1',
      worktreeId: 'wt-feature-new',
    },
    employees: [],
    activeEmployee: null,
    codeProjects: [
      {
        id: 'pg_1',
        workspaceId: 'ws_code_1',
        label: 'Meridian',
        count: 2,
        defaultExpanded: true,
        rootPath: '/repo',
        worktrees: [
          { id: 'wt-main', label: 'main', space: 'code', status: 'idle', stat: '', branch: 'main' },
          { id: 'wt-feature-new', label: 'feature-new', space: 'code', status: 'idle', stat: '', branch: 'feature/new' },
        ],
      },
    ],
    videoProjects: [],
    threads: [existingThread],
  });

  assert.equal(bound.worktreeId, 'wt-feature-new');
  assert.equal(bound.workspaceId, 'ws_code_1');
  assert.equal(bound.threadId, null);

  assert.equal(
    selectScopedThread([existingThread], {
      studioId: 'code',
      workspaceId: 'ws_code_1',
      preferredThreadId: 'thr_main',
      isolationRef: 'wt-feature-new',
      strictWorkspace: true,
    }),
    null,
  );
});

test('Director Assistant attentionId gate awaits IPC approval before advancing phase and keeps phase on failure or missing gate', async () => {
  const workflow = {
    workspace_id: 'ws_vid_1',
    studio_id: 'video' as const,
    method_id: 'm_video',
    active_phase: 'script',
    high_water_phase: 'script',
    ready_turn_seq: 1,
    current_turn_seq: 1,
    steps: [
      { id: 's1', title: 'Script', phase: 'script', status: 'done' as const },
      { id: 's2', title: 'Storyboard', phase: 'storyboard', status: 'pending' as const },
    ],
    gates: [{ phase: 'storyboard', required_packs: [], human_confirm: true }],
  };

  // Missing pending gate blocks phase advance
  let currentPhase = workflow.active_phase;
  const missingResult = await approveVideoPhaseGateAction({
    nextPhase: 'storyboard',
    workspaceId: 'ws_vid_1',
    threadId: 'thr_vid_1',
    workflow,
    pendingItems: [],
    resolvedApprovals: {},
    handleResolveApproval: async () => ({ ok: true }),
    setVideoWorkflow: (updater) => {
      const next = typeof updater === 'function' ? updater(workflow) : updater;
      if (next) currentPhase = next.active_phase;
    },
    pushMessage: () => {},
  });
  assert.equal(missingResult.ok, false);
  assert.equal(currentPhase, 'script');

  // Exact match by (workspaceId, threadId, phase, status === 'pending')
  const matchingGate = findMatchingPhaseGateAttention({
    pendingItems: [
      {
        id: 'att_wrong_ws',
        studio_id: 'video',
        workspace_id: 'ws_other',
        thread_id: 'thr_vid_1',
        kind: 'phase_gate',
        priority: 10,
        summary: 'Wrong ws',
        payload_json: { to_phase: 'storyboard' },
        status: 'pending',
        created_at_ms: 1,
      },
      {
        id: 'att_exact',
        studio_id: 'video',
        workspace_id: 'ws_vid_1',
        thread_id: 'thr_vid_1',
        kind: 'phase_gate',
        priority: 10,
        summary: 'Enter storyboard',
        payload_json: { to_phase: 'storyboard' },
        status: 'pending',
        created_at_ms: 2,
      },
    ],
    resolvedApprovals: {},
    workspaceId: 'ws_vid_1',
    threadId: 'thr_vid_1',
    nextPhase: 'storyboard',
  });
  assert.equal(matchingGate?.id, 'att_exact');

  // IPC rejection keeps original phase
  const failResult = await approveVideoPhaseGateAction({
    nextPhase: 'storyboard',
    workspaceId: 'ws_vid_1',
    threadId: 'thr_vid_1',
    workflow,
    pendingItems: matchingGate ? [matchingGate] : [],
    resolvedApprovals: {},
    handleResolveApproval: async () => ({ ok: false, error: 'IPC timeout' }),
    setVideoWorkflow: (updater) => {
      const next = typeof updater === 'function' ? updater(workflow) : updater;
      if (next) currentPhase = next.active_phase;
    },
    pushMessage: () => {},
  });
  assert.equal(failResult.ok, false);
  assert.equal(currentPhase, 'script');

  // IPC approval advances phase and passes exact attentionId
  let submittedAttentionId = '';
  const passResult = await approveVideoPhaseGateAction({
    nextPhase: 'storyboard',
    workspaceId: 'ws_vid_1',
    threadId: 'thr_vid_1',
    workflow,
    pendingItems: matchingGate ? [matchingGate] : [],
    resolvedApprovals: {},
    handleResolveApproval: async (id) => {
      submittedAttentionId = id;
      return { ok: true };
    },
    setVideoWorkflow: (updater) => {
      const next = typeof updater === 'function' ? updater(workflow) : updater;
      if (next) currentPhase = next.active_phase;
    },
    pushMessage: () => {},
  });
  assert.equal(passResult.ok, true);
  assert.equal(submittedAttentionId, 'att_exact');
  assert.equal(currentPhase, 'storyboard');
});

test('Unverified ambiguous alerts stay in global drawer with Unverified Source badge, while ThreadMessagesContext isolates subscriptions per threadId', async () => {
  const unverifiedItem = {
    id: 'att_unverified',
    studio_id: 'video',
    workspace_id: '',
    thread_id: null,
    kind: 'ambiguous_alert' as const,
    priority: 100,
    summary: 'Orphaned media generation timeout',
    payload_json: { job_id: 'job_orphan_9', method_id: 'method_v1', version: 2 },
    status: 'pending' as const,
    created_at_ms: 100,
  };
  const scoped = filterScopedPendingAttentions({
    pendingItems: [unverifiedItem],
    resolvedApprovals: {},
    studioId: 'video',
    workspaceId: 'ws_vid_1',
    threadId: 'thr_1',
  });
  assert.equal(scoped.length, 0);

  const cards = mapAttentionToApprovalCards([unverifiedItem], 5000);
  assert.equal(cards[0]?.unverifiedSource, true);
  assert.equal(cards[0]?.department, '来源未核实');
  assert.equal(cards[0]?.spaceLabel, undefined);
  assert.equal(cards[0]?.mediaJobId, 'job_orphan_9');
  assert.equal(cards[0]?.methodId, 'method_v1');

  // Preview state machine validation & handshake gating
  assert.equal(resolveEffectiveBridgeInfo('tauri', 'connecting').kernelConnected, false);
  assert.equal(resolveEffectiveBridgeInfo('tauri', 'error').kernelConnected, false);
  assert.equal(resolveEffectiveBridgeInfo('tauri', 'connected').kernelConnected, true);

  resetPreviewSimulation();
  await assert.rejects(
    () =>
      sendTurn('thr_missing_in_preview', { text: 'hello' }),
    /Thread .* does not exist/i,
  );
  const created = await createThread({
    workspace_id: 'ws_sim',
    studio_id: 'code',
    role_id: 'rust_architect',
    title: 'Sim Thread',
    track: { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null },
  });
  configurePreviewSimulation({
    failNextByCommand: {
      send_turn: { message: 'simulated IPC reject' },
    },
  });
  await assert.rejects(
    () => sendTurn(created.thread_id, { text: 'hello' }),
    /simulated IPC reject/,
  );
  resetPreviewSimulation();

  // ThreadMessagesStore per-threadId subscription isolation
  const msgStore = createThreadMessagesStore();
  let callsA = 0;
  let callsB = 0;
  const unsubA = msgStore.subscribeThread('thr_a', () => {
    callsA += 1;
  });
  const unsubB = msgStore.subscribeThread('thr_b', () => {
    callsB += 1;
  });

  msgStore.setMap((prev) => ({
    ...prev,
    thr_a: [
      {
        id: 'm1',
        nodeId: 'n1',
        threadId: 'thr_a',
        role: 'assistant',
        text: 'streaming delta on A',
        workedSteps: [],
        streaming: true,
        status: 'streaming',
        createdAtMs: 1,
      },
    ],
  }));
  assert.equal(callsA, 1);
  assert.equal(callsB, 0);
  unsubA();
  unsubB();

  // Platform shortcut label & English locale consistency
  assert.equal(getQuickJumpShortcutLabel('Win32'), 'Ctrl+K');
  assert.equal(getQuickJumpShortcutLabel('Linux x86_64'), 'Ctrl+K');
  assert.equal(getQuickJumpShortcutLabel('MacIntel'), '⌘K');
  assert.equal(t('en', 'settings.secAppearance'), 'Appearance & Language');
});

test('buildCodeSessionCtx strictly binds root_path by resolvedWorkspaceId without unrelated code workspace fallback', () => {
  const tauriWorkspaces = [
    {
      id: 'ws_code_unrelated',
      studio_id: 'code',
      root_path: '/repos/unrelated',
      display_name: 'Unrelated Repo',
      fingerprint: null,
      created_at_ms: 1,
      last_opened_ms: 1,
    },
    {
      id: 'ws_code_target',
      studio_id: 'code',
      root_path: '/repos/target',
      display_name: 'Target Repo',
      fingerprint: null,
      created_at_ms: 2,
      last_opened_ms: 2,
    },
  ];

  const unmatchedCtx = buildCodeSessionCtx({
    kernelConnected: true,
    codeProjects: [],
    tauriWorkspaces,
    worktree: 'wt-unmatched',
    codeWorkspaceId: '',
  });
  assert.equal(unmatchedCtx.workspace_id, '');
  assert.equal(unmatchedCtx.root_path, '');

  const matchedByIdCtx = buildCodeSessionCtx({
    kernelConnected: true,
    codeProjects: [],
    tauriWorkspaces,
    worktree: 'wt-new-branch',
    codeWorkspaceId: 'ws_code_target',
  });
  assert.equal(matchedByIdCtx.workspace_id, 'ws_code_target');
  assert.equal(matchedByIdCtx.root_path, '/repos/target');
});
