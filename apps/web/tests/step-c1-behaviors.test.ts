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

test('C-P0-01: per-thread FIFO queue is isolated, manual send never pops queue, and head stays on failure until ACK', async () => {
  let queues: TurnQueueMap = {};
  queues = enqueueThreadQueueItem(queues, 'thr_a', 'queued A1', 'q_a1');
  queues = enqueueThreadQueueItem(queues, 'thr_a', 'queued A2', 'q_a2');
  queues = enqueueThreadQueueItem(queues, 'thr_b', 'queued B1', 'q_b1');

  assert.equal(queues.thr_a?.length, 2);
  assert.equal(queues.thr_b?.length, 1);

  // Manual send dispatches ONLY typed input and never pops queued items
  const sentCmds: string[] = [];
  let threads: ThreadRecord[] = [
    {
      id: 'thr_a',
      workspace_id: 'ws_1',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      title: 'Thread A',
      active_leaf_id: null,
      track: { track: 'adaptive', pool_chain: ['p1'], model: null, reasoning_effort: null },
      ext_session_id: null,
      isolation_ref: 'wt-1',
      status: 'idle',
      archived: false,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
  ];
  const dispatchedOk = await withMockTauriInvoke(
    async (cmd, args) => {
      sentCmds.push(`${cmd}:${String((args?.input as { text?: string } | undefined)?.text ?? '')}`);
      return {
        thread_id: 'thr_a',
        turn_id: 'turn_manual',
        user_node_id: 'node_manual',
        turn_seq: 1,
        event: {
          type: 'turn_started',
          thread_id: 'thr_a',
          turn_id: 'turn_manual',
          parent_node_id: null,
          track: threads[0]!.track,
        },
      };
    },
    () =>
      dispatchStudioTurnAction(
        {
          bridge: { kernelConnected: true, mode: 'tauri' },
          endpoints: [],
          roleRoutes: [],
          comboHubs: [],
          threads,
          threadNodes: [],
          tauriWorkspaces: [
            {
              id: 'ws_1',
              studio_id: 'code',
              root_path: 'D:\\Repo',
              display_name: 'Repo',
              fingerprint: null,
              created_at_ms: 1,
              last_opened_ms: 1,
            },
          ],
          tauriThreadsRef: { current: threads },
          activeThreadIdRef: { current: 'thr_a' },
          activeVideoProjectId: '',
          activeVideoProjectIdRef: { current: '' },
          model: 'gpt-5.4',
          effort: 'high',
          worktree: 'wt-1',
          setActiveThreadId: () => {},
          setThreads: (u) => {
            threads = u(threads);
          },
          setThreadNodes: () => {},
          setMessagesByThread: () => {},
          setTauriThreads: () => {},
          setTauriTelemetry: () => {},
          pushMessage: () => {},
        },
        {
          target: 'code',
          studioId: 'code',
          roleId: 'rust_architect',
          title: 'Thread A',
          text: 'manual typed message',
          focusJson: {},
          workspaceId: 'ws_1',
          isolationRef: 'wt-1',
        },
      ),
  );

  assert.equal(dispatchedOk, true);
  assert.deepEqual(
    sentCmds.filter((c) => c.startsWith('send_turn:')),
    ['send_turn:manual typed message'],
  );
  // Manual send must leave thr_a FIFO queue untouched!
  assert.deepEqual(
    queues.thr_a?.map((q) => q.text),
    ['queued A1', 'queued A2'],
  );

  // While running, auto-dispatch returns null; once idle, returns head
  assert.equal(getNextAutoDispatchItem(queues.thr_a, true), null);
  const head = getNextAutoDispatchItem(queues.thr_a, false);
  assert.equal(head?.id, 'q_a1');

  // Dispatch failure keeps head at index 0 with error
  queues = markQueueHeadDispatching(queues, 'thr_a', 'q_a1');
  queues = failQueueHeadDispatch(queues, 'thr_a', 'q_a1', 'kernel timeout');
  assert.equal(queues.thr_a?.[0]?.id, 'q_a1');
  assert.equal(queues.thr_a?.[0]?.status, 'failed');
  assert.equal(queues.thr_a?.[0]?.error, 'kernel timeout');
  assert.equal(getNextAutoDispatchItem(queues.thr_a, false), null);

  // Retry succeeds -> ACK dequeues only head and leaves q_a2
  queues = ackQueueHeadDispatch(queues, 'thr_a', 'q_a1');
  assert.deepEqual(
    queues.thr_a?.map((q) => q.id),
    ['q_a2'],
  );

  // Pre-thread scope migrates cleanly onto newly created threadId
  queues = enqueueThreadQueueItem(queues, 'code:wt-new', 'follow up', 'q_pre');
  queues = migrateThreadQueueScope(queues, 'code:wt-new', 'thr_new');
  assert.equal(queues['code:wt-new'], undefined);
  assert.equal(queues.thr_new?.[0]?.id, 'q_pre');
});

test('C-P0-02: steerTurnAction returns { ok: false, error } on failure and preserves transcript', async () => {
  const logs: string[] = [];
  let messages: Record<string, Array<{ id: string; text: string }>> = { thr_1: [] };
  const threads: ThreadRecord[] = [
    {
      id: 'thr_1',
      workspace_id: 'ws_1',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      title: 'T1',
      active_leaf_id: null,
      track: { track: 'adaptive', pool_chain: ['p1'], model: null, reasoning_effort: null },
      ext_session_id: null,
      isolation_ref: 'wt-1',
      status: 'running',
      archived: false,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
  ];

  const failed = await withMockTauriInvoke(
    async () => {
      throw { code: 'TURN_NOT_RUNNING', message: 'turn already finished' };
    },
    () =>
      steerTurnAction(
        {
          threads,
          setMessagesByThread: (u) => {
            messages = u(messages as never) as unknown as typeof messages;
          },
          pushMessage: (_target, text) => logs.push(text),
        },
        'thr_1',
        'please add regression tests',
      ),
  );

  assert.equal(failed.ok, false);
  assert.match(failed.error ?? '', /TURN_NOT_RUNNING|turn already finished/);
  assert.equal(messages.thr_1.length, 0);
  assert.ok(logs.some((entry) => entry.includes('实时引导失败')));

  const succeeded = await withMockTauriInvoke(
    async () => undefined,
    () =>
      steerTurnAction(
        {
          threads,
          setMessagesByThread: (u) => {
            messages = u(messages as never) as unknown as typeof messages;
          },
          pushMessage: (_target, text) => logs.push(text),
        },
        'thr_1',
        'please add regression tests',
      ),
  );
  assert.deepEqual(succeeded, { ok: true });
  assert.equal(messages.thr_1.length, 1);
});

test('C-P0-04: scoped conflict reload resets ONLY the conflicted document and preserves other dirty docs', async () => {
  const dirtyCanvas: VideoCanvasDocument = {
    version: 1,
    projectId: 'p1',
    title: 'Dirty Canvas',
    rootComposition: 'main.composition.json',
    viewport: { x: 0, y: 0, k: 1 },
    nodes: [
      { id: 'n_dirty', kind: 'text', asset: 'notes.txt', label: 'Unsaved Node', x: 10, y: 20, w: 200, h: 120 },
    ],
    edges: [],
    groups: [],
    comments: [],
    references: [],
    productSources: {},
    updatedAt: '2026-12-07T00:00:00Z',
  };
  const dirtyCompA = { ...createEmptyComposition('Comp A'), duration: 42 };
  const dirtyCompB = { ...createEmptyComposition('Comp B'), duration: 99 };
  const freshCompA = { ...createEmptyComposition('Comp A Server'), duration: 15 };

  const saves: WorkspaceSaves = {
    canvas: {
      hash: 'canvas_h1',
      pending: { doc: dirtyCanvas, write: async () => ({ hash: 'canvas_h2' }) },
    },
    compositions: new Map(),
  };
  const slotA = compositionSaveSlot(saves, 'main.composition.json');
  slotA.hash = 'comp_a_old';
  slotA.pending = { doc: dirtyCompA, write: async () => ({ hash: 'comp_a_new' }) };
  const slotB = compositionSaveSlot(saves, 'sub.composition.json');
  slotB.hash = 'comp_b_h1';
  slotB.pending = { doc: dirtyCompB, write: async () => ({ hash: 'comp_b_h2' }) };

  let readCanvasCalls = 0;
  const readCompCalls: string[] = [];

  const reloaded = await reloadSingleConflictedSlot({
    conflict: { target: 'composition', path: 'main.composition.json' },
    saves,
    ctx: {
      studio_id: 'video',
      workspace_id: 'ws_v1',
      root_path: 'D:\\Video',
      thread_id: '',
      role_id: 'video_director',
    },
    port: {
      readCanvas: async () => {
        readCanvasCalls += 1;
        return dirtyCanvas;
      },
      readComposition: async (_ctx, path) => {
        readCompCalls.push(path);
        return { doc: freshCompA, hash: 'comp_a_server', persistedWritable: true };
      },
    },
  });

  assert.equal(readCanvasCalls, 0);
  assert.deepEqual(readCompCalls, ['main.composition.json']);
  assert.equal(reloaded.composition?.doc.duration, 15);
  assert.equal(slotA.pending, undefined);
  assert.equal(slotA.hash, 'comp_a_server');
  // Unconflicted dirty canvas and sub-composition edits MUST remain intact!
  assert.equal(saves.canvas.pending?.doc.nodes[0]?.id, 'n_dirty');
  assert.equal(slotB.pending?.doc.duration, 99);
});

test('DirectorAssistantPane explicitNone focusMode prevents attaching stale selection', () => {
  const staleSelection: VideoFocusSelection = {
    kind: 'node',
    id: 'n_stale',
    label: 'Old Shot',
    nodeKind: 'media',
    summary: 'stale clip',
    params: {},
  };

  assert.equal(resolveAssistantFocus(null, staleSelection, 'explicitNone'), null);
  assert.equal(resolveAssistantFocus(staleSelection, staleSelection, 'explicitNone'), null);
  assert.equal(resolveAssistantFocus(undefined, staleSelection, 'inherit'), staleSelection);
  assert.equal(resolveAssistantFocus(null, staleSelection, 'inherit'), null);
});

test('SettingsStage aspect and fps preferences hydrate video creation defaults and empty compositions', () => {
  const store = new Map<string, string>([
    [DEFAULT_ASPECT_STORAGE_KEY, '9:16'],
    [DEFAULT_FPS_STORAGE_KEY, '60'],
  ]);
  const storageShim = { getItem: (key: string) => store.get(key) ?? null };

  const defaults = readVideoCreationDefaults(storageShim);
  assert.equal(defaults.aspect, '9:16');
  assert.equal(defaults.width, 1080);
  assert.equal(defaults.height, 1920);
  assert.equal(defaults.fps, 60);
  assert.equal(defaults.resolutionLabel, '1080 × 1920');
  assert.equal(defaults.fpsLabel, '60 fps');

  assert.deepEqual(resolveVideoAspectDimensions('2.39:1'), { width: 2560, height: 1072 });
  assert.deepEqual(resolveVideoAspectDimensions('16:9'), { width: 1920, height: 1080 });

  const prevWindow = (globalThis as { window?: unknown }).window;
  (globalThis as { window?: unknown }).window = { localStorage: storageShim };
  try {
    const comp = createEmptyComposition('竖屏成片');
    assert.equal(comp.width, 1080);
    assert.equal(comp.height, 1920);
    assert.equal(comp.fps, 60);
  } finally {
    if (prevWindow === undefined) {
      delete (globalThis as { window?: unknown }).window;
    } else {
      (globalThis as { window?: unknown }).window = prevWindow;
    }
  }
});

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

test('Background queue pins target identity at enqueue time and retry preserves steer intent even after turn completes', async () => {
  let queues: TurnQueueMap = {};
  queues = enqueueThreadQueueItem(queues, 'thr_bg', 'follow up bg', 'q_bg', {
    threadId: 'thr_bg',
    workspaceId: 'ws_code_bg',
    employeeId: 'emp_bg',
    studioId: 'code',
    roleId: 'rust_architect',
    isolationRef: 'wt-bg',
  });
  const queued = queues.thr_bg?.[0];
  assert.equal(queued?.threadId, 'thr_bg');
  assert.equal(queued?.workspaceId, 'ws_code_bg');
  assert.equal(queued?.employeeId, 'emp_bg');
  assert.equal(queued?.isolationRef, 'wt-bg');

  let preservedActiveEmp = 'emp_fg';
  const dispatches: string[] = [];
  const bgThreads: ThreadRecord[] = [
    {
      id: 'thr_bg',
      workspace_id: 'ws_code_bg',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      employee_id: 'emp_bg',
      title: 'BG Thread',
      active_leaf_id: null,
      track: { track: 'adaptive', pool_chain: ['p1'], model: null, reasoning_effort: null },
      ext_session_id: null,
      status: 'idle',
      isolation_ref: 'wt-bg',
      archived: false,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
  ];
  const ok = await withMockTauriInvoke(
    async (cmd, args) => {
      if (cmd === 'send_turn') {
        const input = args?.input as { text?: string } | undefined;
        const tid = String(args?.threadId ?? args?.thread_id ?? '');
        dispatches.push(`${tid}:${input?.text ?? ''}`);
        return {
          thread_id: tid,
          turn_id: 'turn_bg_1',
          user_node_id: 'node_bg_1',
          turn_seq: 1,
          event: {
            type: 'turn_started',
            thread_id: tid,
            turn_id: 'turn_bg_1',
            parent_node_id: null,
            track: bgThreads[0]!.track,
          },
        };
      }
      return {};
    },
    () =>
      dispatchStudioTurnAction(
        {
          bridge: { kernelConnected: true, mode: 'tauri' },
          activeEmployee: {
            id: 'emp_fg',
            department_id: 'dept_1',
            name: 'Foreground Emp',
            persona_prompt: '',
            avatar_kind: 'orb',
            role_id: 'rust_architect',
            method_id: null,
            combo_hub_id: null,
            model_hub: { primary_track: null, step_assignments: [], param_priority: 'role', usage_priority: { mode: 'matrix' } },
            workspace_id: 'ws_code_fg',
            view_kind: 'code',
            status: 'idle',
            sort_order: 0,
            created_at_ms: 1,
            updated_at_ms: 1,
          },
          employees: [
            {
              id: 'emp_bg',
              department_id: 'dept_1',
              name: 'Background Emp',
              persona_prompt: '',
              avatar_kind: 'orb',
              role_id: 'rust_architect',
              method_id: null,
              combo_hub_id: null,
              model_hub: { primary_track: null, step_assignments: [], param_priority: 'role', usage_priority: { mode: 'matrix' } },
              workspace_id: 'ws_code_bg',
              view_kind: 'code',
              status: 'idle',
              sort_order: 1,
              created_at_ms: 1,
              updated_at_ms: 1,
            },
          ],
          endpoints: [],
          roleRoutes: [],
          comboHubs: [],
          methodComboBindings: [],
          projectMethodId: null,
          preferredTrackMode: null,
          pendingComboHubId: null,
          pendingUsagePriority: null,
          model: 'gpt-4o',
          effort: 'high',
          worktree: 'wt-fg',
          activeVideoProjectId: 'p1',
          threads: bgThreads,
          threadNodes: [],
          tauriWorkspaces: [
            {
              id: 'ws_code_bg',
              studio_id: 'code',
              root_path: '/repo/bg',
              display_name: 'BG',
              fingerprint: null,
              created_at_ms: 1,
              last_opened_ms: 1,
            },
          ],
          tauriThreadsRef: { current: bgThreads },
          activeThreadIdRef: { current: 'thr_fg' },
          activeVideoProjectIdRef: { current: 'p1' },
          setActiveThreadId: (v) => {
            if (typeof v === 'string') preservedActiveEmp = `changed:${v}`;
          },
          setThreads: () => {},
          setThreadNodes: () => {},
          setMessagesByThread: () => {},
          setTauriThreads: () => {},
          setTauriTelemetry: () => {},
          pushMessage: () => {},
        },
        {
          target: 'code',
          studioId: 'code',
          roleId: 'rust_architect',
          title: 'BG',
          text: 'queued cmd',
          focusJson: { source: 'turn_queue' },
          preferredThreadId: 'thr_bg',
          workspaceId: 'ws_code_bg',
          pinnedEmployeeId: 'emp_bg',
          preserveForeground: true,
        },
      ),
  );
  assert.equal(ok, true);
  assert.deepEqual(dispatches, ['thr_bg:queued cmd']);
  assert.equal(preservedActiveEmp, 'emp_fg');

  // Retry dispatch preserves original steer intent & runner even when fallback changes to idle send
  const originalSteer = async (msg: string) => ({ ok: true, mode: 'steer', msg });
  const idleSend = async (msg: string) => ({ ok: true, mode: 'send', msg });
  const retryTarget = resolveRetryDispatch(
    {
      text: 'steer mid-turn',
      intent: 'steer',
      threadId: 'thr_1',
      run: originalSteer,
    },
    'edited draft',
    'send',
    idleSend,
  );
  assert.equal(retryTarget.intent, 'steer');
  assert.equal(retryTarget.text, 'steer mid-turn');
  assert.deepEqual(await retryTarget.run(retryTarget.text), {
    ok: true,
    mode: 'steer',
    msg: 'steer mid-turn',
  });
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

test('Lossless document reload retains pending draft and CAS hash on read failure and enforces preview CAS checks', async () => {
  const saves: WorkspaceSaves = {
    canvas: {
      pending: {
        doc: {
          version: 1,
          projectId: 'p1',
          title: 'Local Unsaved Draft',
          rootComposition: 'main.composition.json',
          viewport: { x: 0, y: 0, k: 1 },
          nodes: [],
          edges: [],
          groups: [],
          comments: [],
          references: [],
          productSources: {},
          updatedAt: '2026-12-07T00:00:00Z',
        },
        write: async () => ({ hash: 'h_new' }),
      },
      hash: 'h_canvas_orig',
    },
    compositions: new Map(),
  };

  await assert.rejects(
    () =>
      reloadSingleConflictedSlot({
        conflict: { target: 'canvas' },
        saves,
        port: {
          readCanvas: async () => {
            throw new Error('disk read timeout');
          },
          readCanvasWithHash: async () => {
            throw new Error('disk read timeout');
          },
          readComposition: async () => {
            throw new Error('not called');
          },
        },
        ctx: { studio_id: 'video', workspace_id: 'ws_v1', root_path: '', thread_id: '', role_id: 'reader' },
      }),
    /disk read timeout/,
  );

  // Pending draft and hash MUST remain intact after failed reload
  assert.equal(saves.canvas.pending?.doc.title, 'Local Unsaved Draft');
  assert.equal(saves.canvas.hash, 'h_canvas_orig');

  // Preview adapter CAS conflict rejection
  resetPreviewVideoPort();
  const adapter = new ExternalSeedVideoAdapter();
  const ctx = {
    studio_id: 'video' as const,
    workspace_id: 'ws_vid_spring',
    root_path: '/tmp/spring',
    thread_id: 'thr_1',
    role_id: 'video_director',
  };
  const { doc: initialCanvas, hash: initialHash } = await adapter.readCanvasWithHash(ctx);
  assert.ok(initialHash);
  await assert.rejects(
    () => adapter.saveCanvas(ctx, { ...initialCanvas, title: 'Stale' }, 'wrong_hash'),
    /CAS conflict/,
  );

  configurePreviewVideoPort({ rejectOps: { readCanvas: 'simulated read failure' } });
  await assert.rejects(() => adapter.readCanvasWithHash(ctx), /simulated read failure/);
  resetPreviewVideoPort();
});

test('Timeline undo/redo stack isolates per composition across delete, trim, and move', () => {
  const baseA = createEmptyComposition('a.composition.json');
  baseA.tracks = [{ id: 't1', label: 'V1', kind: 'video', order: 1 }];
  baseA.layers = [
    { id: 'l1', trackId: 't1', name: 'Clip 1', source: 'clip1.mp4', time: { start: 0, duration: 4 } },
    { id: 'l2', trackId: 't1', name: 'Clip 2', source: 'clip2.mp4', time: { start: 4, duration: 3 } },
  ];
  const movedA = {
    ...baseA,
    layers: baseA.layers.map((l) => (l.id === 'l1' ? { ...l, time: { start: 2, duration: 4 } } : l)),
  };
  const trimmedA = {
    ...movedA,
    layers: movedA.layers.map((l) => (l.id === 'l1' ? { ...l, time: { start: 2, duration: 2.5 } } : l)),
  };
  const deletedA = {
    ...trimmedA,
    layers: trimmedA.layers.filter((l) => l.id !== 'l2'),
  };

  let history: CompositionHistoryMap = {};
  history = pushCompositionHistory(history, 'a.composition.json', baseA, movedA);
  history = pushCompositionHistory(history, 'a.composition.json', movedA, trimmedA);
  history = pushCompositionHistory(history, 'a.composition.json', trimmedA, deletedA);

  let currentA = deletedA;
  const u1 = undoCompositionHistory(history, 'a.composition.json', currentA);
  history = u1.map;
  currentA = u1.nextDoc!;
  assert.equal(currentA.layers.length, 2);

  const u2 = undoCompositionHistory(history, 'a.composition.json', currentA);
  history = u2.map;
  currentA = u2.nextDoc!;
  assert.equal(currentA.layers[0]?.time.duration, 4);

  const r1 = redoCompositionHistory(history, 'a.composition.json', currentA);
  history = r1.map;
  currentA = r1.nextDoc!;
  assert.equal(currentA.layers[0]?.time.duration, 2.5);
});

test('Asset Hub locked batch empty-trash snapshots ids/count and retains only failed items on partial failure', async () => {
  const snapshot = createEmptyTrashSnapshot([
    { id: 'asset_1', title: 'Shot 1' },
    { id: 'asset_2', title: 'Shot 2' },
    { id: 'asset_3', title: 'Shot 3' },
  ]);
  assert.equal(snapshot.count, 3);
  assert.deepEqual(snapshot.ids, ['asset_1', 'asset_2', 'asset_3']);

  const outcome = await executeLockedBatchTrashDelete(snapshot, async (id) => {
    if (id === 'asset_2') throw new Error('disk locked');
  });

  assert.deepEqual(outcome.succeededIds, ['asset_1', 'asset_3']);
  assert.equal(outcome.failed.length, 1);
  assert.equal(outcome.failed[0]?.id, 'asset_2');
  assert.equal(outcome.remainingSnapshot?.count, 1);
  assert.deepEqual(outcome.remainingSnapshot?.ids, ['asset_2']);
  assert.match(outcome.summaryMessage, /Shot 2/);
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
