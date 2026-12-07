import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ackQueueHeadDispatch,
  dispatchStudioTurnAction,
  enqueueThreadQueueItem,
  failQueueHeadDispatch,
  getNextAutoDispatchItem,
  markQueueHeadDispatching,
  migrateThreadQueueScope,
  resolveAssistantFocus,
  steerTurnAction,
  type TurnQueueMap,
} from '../src/app/hooks/threadStreamingReducer.ts';
import type { ThreadRecord } from '../src/contracts/os.ts';
import type { VideoCanvasDocument, VideoFocusSelection } from '../src/contracts/video-studio.ts';
import {
  buildAmbiguousResolutionPayload,
  filterScopedPendingAttentions,
} from '../src/lib/bridge/attention-cards.ts';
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
