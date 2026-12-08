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
