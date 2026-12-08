import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import type { CanvasNode, VideoCanvasDocument } from '../src/contracts/video-studio.ts';
import { resolveHighlightedOptionIndex } from '../src/shell/darkroomSelectHighlight.ts';
import { restoreFocusIfScoped, syncInertState } from '../src/shell/popoverFocus.ts';
import {
  computeContextMenuViewportBounds,
  resolveSelectOpenMode,
} from '../src/shell/shellTelemetryHelpers.ts';
import {
  applyNodePreviewOffset,
  computeEdgePathPoints,
  computeMarqueeTransformPlan,
  createCanvasResizeSession,
  createMonitorTransformSession,
  createScrubGestureSession,
  createTimelineSplitSession,
  createUnifiedRafLoop,
  type LiveNodePreviewOffset,
} from '../src/studios/video/canvas/useCanvasGestures.ts';
import {
  computeClipDragPreview,
  computeClipTrimPreview,
  computePlayheadTransform,
  formatClipPreviewTransform,
} from '../src/studios/video/director/timelinePreview.ts';
import {
  canvasDocumentReducer,
  INITIAL_CANVAS_STATE,
} from '../src/studios/video/state/useCanvasDocumentActions.ts';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(TESTS_DIR, '..', 'src');

function readSrc(relPath: string): string {
  return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

test('DarkroomSelect initializes highlight on open and preserves active item across options array churn', () => {
  const initialOptions = [
    { value: 'a' },
    { value: 'b' },
    { value: 'c' },
    { value: 'd' },
  ];

  // Closed -> open initializes to selectedValue ('b' -> index 1)
  const opened = resolveHighlightedOptionIndex({
    wasOpen: false,
    isOpen: true,
    options: initialOptions,
    selectedValue: 'b',
    highlightedValue: null,
    prevIndex: 0,
  });
  assert.deepEqual(opened, { index: 1, highlightedValue: 'b' });

  // User navigates with ArrowDown to 'd' (index 3), then parent re-renders with new array identity
  const churnedOptions = [{ value: 'a' }, { value: 'b' }, { value: 'c' }, { value: 'd' }];
  const afterChurn = resolveHighlightedOptionIndex({
    wasOpen: true,
    isOpen: true,
    options: churnedOptions,
    selectedValue: 'b',
    highlightedValue: 'd',
    prevIndex: 3,
  });
  assert.deepEqual(afterChurn, { index: 3, highlightedValue: 'd' });

  // Even when a new option is prepended while open, highlight tracks 'd' by value (index 4)
  const prependedOptions = [{ value: 'x' }, ...churnedOptions];
  const afterPrepend = resolveHighlightedOptionIndex({
    wasOpen: true,
    isOpen: true,
    options: prependedOptions,
    selectedValue: 'b',
    highlightedValue: 'd',
    prevIndex: 3,
  });
  assert.deepEqual(afterPrepend, { index: 4, highlightedValue: 'd' });

  // If the highlighted item disappears, index clamps cleanly instead of jumping back to selectedValue
  const shrunkOptions = [{ value: 'a' }, { value: 'b' }, { value: 'c' }];
  const afterRemove = resolveHighlightedOptionIndex({
    wasOpen: true,
    isOpen: true,
    options: shrunkOptions,
    selectedValue: 'b',
    highlightedValue: 'd',
    prevIndex: 3,
  });
  assert.deepEqual(afterRemove, { index: 2, highlightedValue: 'c' });

  // Closing resets highlightedValue
  const closed = resolveHighlightedOptionIndex({
    wasOpen: true,
    isOpen: false,
    options: shrunkOptions,
    selectedValue: 'b',
    highlightedValue: 'c',
    prevIndex: 2,
  });
  assert.deepEqual(closed, { index: 0, highlightedValue: null });
});

test('MultiTrackTimeline GPU transform preview computes drag/trim transforms without mutating persistent state until commit', () => {
  assert.equal(computePlayheadTransform(2.5, 20, 12), 'translateX(62px)');

  // Drag clip starting at 2.0s by +49px (at 20px/s -> 4.45s, within 8px of 4.5s snap target)
  const dragPreview = computeClipDragPreview({
    origStart: 2.0,
    duration: 3.0,
    inTime: 0.5,
    deltaX: 49,
    pxPerSec: 20,
    snapTargets: [0, 4.5],
  });
  assert.equal(dragPreview.snapSec, 4.5);
  assert.equal(dragPreview.dxPx, 50); // (4.5 - 2.0) * 20
  assert.equal(dragPreview.scaleX, 1);
  assert.equal(formatClipPreviewTransform(dragPreview.dxPx, dragPreview.scaleX), 'translateX(50px)');
  assert.deepEqual(dragPreview.committedTime, { start: 4.5, duration: 3.0, in: 0.5 });

  // Right-edge trim: extends 4.0s clip by +40px (+2.0s at 20px/s) -> scaleX = 1.5, dxPx = 0
  const rightTrim = computeClipTrimPreview({
    side: 'right',
    origStart: 1.0,
    origDuration: 4.0,
    origIn: 0.2,
    deltaX: 40,
    pxPerSec: 20,
  });
  assert.equal(rightTrim.dxPx, 0);
  assert.equal(rightTrim.scaleX, 1.5);
  assert.equal(
    formatClipPreviewTransform(rightTrim.dxPx, rightTrim.scaleX),
    'translateX(0px) scaleX(1.5)',
  );
  assert.deepEqual(rightTrim.committedTime, { start: 1.0, duration: 6.0, in: 0.2 });

  // Left-edge trim: trims +20px (+1.0s at 20px/s) from 4.0s clip -> dxPx = 20, scaleX = 0.75, in advances by 1.0s
  const leftTrim = computeClipTrimPreview({
    side: 'left',
    origStart: 2.0,
    origDuration: 4.0,
    origIn: 0.5,
    deltaX: 20,
    pxPerSec: 20,
  });
  assert.equal(leftTrim.dxPx, 20);
  assert.equal(leftTrim.scaleX, 0.75);
  assert.equal(
    formatClipPreviewTransform(leftTrim.dxPx, leftTrim.scaleX),
    'translateX(20px) scaleX(0.75)',
  );
  assert.deepEqual(leftTrim.committedTime, { start: 3.0, duration: 3.0, in: 1.5 });
});

test('MultiTrackTimeline Esc-cancelled drag/trim keeps track-click suppression armed until pointerup', () => {
  // Esc can cancel while the pointer is still down: the click guard must survive until
  // the trailing pointerup, not reset from a setTimeout(0) scheduled during the cancel.
  const timelineSrc = readSrc('studios/video/director/MultiTrackTimeline.tsx');
  assert.match(timelineSrc, /const suppressTrackClickUntilPointerUp = \(\) => \{/);
  assert.equal(
    (timelineSrc.match(/suppressTrackClickUntilPointerUp\(\);/g) ?? []).length,
    2,
    'clip move and trim cancellation must both arm pointerup-aware click suppression',
  );
  assert.match(timelineSrc, /addEventListener\('pointerup', onRelease, \{ once: true \}\)/);
  assert.match(timelineSrc, /trackClickSuppressionCleanupRef\.current\?\.\(\);/);
});

test('Canvas unified drag + auto-pan loop schedules a single rAF per frame and cancels cleanly', () => {
  const queue = new Map<number, () => void>();
  let nextId = 1;
  const cancelled: number[] = [];
  let framesRun = 0;
  let continueAutoPan = true;

  const loop = createUnifiedRafLoop(
    () => {
      framesRun += 1;
      return continueAutoPan;
    },
    (cb) => {
      const id = nextId++;
      queue.set(id, cb);
      return id;
    },
    (id) => {
      cancelled.push(id);
      queue.delete(id);
    },
  );

  // Coalesces multiple pointermove schedules into one pending rAF
  loop.schedule();
  loop.schedule();
  loop.schedule();
  assert.equal(queue.size, 1);

  // Frame 1 runs and requests continuation (auto-pan active)
  const firstCb = queue.get(1);
  queue.delete(1);
  firstCb?.();
  assert.equal(framesRun, 1);
  assert.equal(queue.size, 1);

  // Teardown (pointercancel / blur / unmount) cancels active rAF and blocks future scheduling
  loop.cancel();
  assert.deepEqual(cancelled, [2]);
  assert.equal(queue.size, 0);
  loop.schedule();
  assert.equal(queue.size, 0);

  // When onFrame returns false, loop stops naturally
  continueAutoPan = false;
  const oneShot = createUnifiedRafLoop(
    () => false,
    (cb) => {
      const id = nextId++;
      queue.set(id, cb);
      return id;
    },
    (id) => {
      queue.delete(id);
    },
  );
  oneShot.schedule();
  assert.equal(queue.size, 1);
  const shotId = Array.from(queue.keys())[0]!;
  const shotCb = queue.get(shotId);
  queue.delete(shotId);
  shotCb?.();
  assert.equal(queue.size, 0);
});

test('Exiting popover inert sync and scoped focus restoration prevent focus theft', () => {
  const attrs = new Map<string, string>();
  const mockPopoverEl = {
    inert: false,
    setAttribute(name: string, val: string) {
      attrs.set(name, val);
    },
    removeAttribute(name: string) {
      attrs.delete(name);
    },
    contains(node: unknown) {
      return node === insideBtn;
    },
  };
  const insideBtn = { tagName: 'BUTTON' };
  const otherInput = { tagName: 'TEXTAREA' };

  let triggerFocusCount = 0;
  const triggerEl = {
    tagName: 'BUTTON',
    isConnected: true,
    focus() {
      triggerFocusCount += 1;
    },
  };

  syncInertState(mockPopoverEl as unknown as HTMLElement, true);
  assert.equal(mockPopoverEl.inert, true);
  assert.equal(attrs.get('inert'), '');

  syncInertState(mockPopoverEl as unknown as HTMLElement, false);
  assert.equal(mockPopoverEl.inert, false);
  assert.equal(attrs.has('inert'), false);

  // Restores when focus is inside the closing popover
  const restored = restoreFocusIfScoped({
    trigger: triggerEl as unknown as HTMLElement,
    popover: mockPopoverEl as unknown as HTMLElement,
    activeElement: insideBtn as unknown as Element,
  });
  assert.equal(restored, true);
  assert.equal(triggerFocusCount, 1);

  // Does NOT steal focus when user deliberately focused another input
  const skippedOther = restoreFocusIfScoped({
    trigger: triggerEl as unknown as HTMLElement,
    popover: mockPopoverEl as unknown as HTMLElement,
    activeElement: otherInput as unknown as Element,
  });
  assert.equal(skippedOther, false);
  assert.equal(triggerFocusCount, 1);

  // Does NOT restore focus when a competing overlay (e.g. CommandPalette) is opening
  const skippedCompeting = restoreFocusIfScoped({
    trigger: triggerEl as unknown as HTMLElement,
    popover: mockPopoverEl as unknown as HTMLElement,
    activeElement: insideBtn as unknown as Element,
    competingUiOpen: true,
  });
  assert.equal(skippedCompeting, false);
  assert.equal(triggerFocusCount, 1);
});

function createMockRaf() {
  const queue = new Map<number, () => void>();
  const cancelled: number[] = [];
  let nextId = 1;
  return {
    raf: (cb: () => void) => {
      const id = nextId++;
      queue.set(id, cb);
      return id;
    },
    cancelRaf: (id: number) => {
      cancelled.push(id);
      queue.delete(id);
    },
    flushOne() {
      const first = queue.entries().next();
      if (first.done) return false;
      const [id, cb] = first.value;
      queue.delete(id);
      cb();
      return true;
    },
    pendingCount: () => queue.size,
    cancelledIds: () => cancelled,
  };
}

function createMockElement() {
  const classes = new Set<string>();
  return {
    style: {
      transform: '',
      transformOrigin: '',
    },
    classList: {
      add: (c: string) => classes.add(c),
      remove: (c: string) => classes.delete(c),
      contains: (c: string) => classes.has(c),
    },
  };
}

test('Canvas resize keeps preview in DOM/gesture transform state and Esc restores with undo=1, redo=1, saveCount=0', () => {
  const baseDoc: VideoCanvasDocument = {
    version: 1,
    projectId: 'proj-test',
    title: 'Test Canvas',
    rootComposition: 'comp/main.json',
    viewport: { x: 0, y: 0, k: 1 },
    nodes: [
      {
        id: 'n1',
        kind: 'image',
        asset: 'shot-1.png',
        label: '镜头 1',
        x: 100,
        y: 80,
        w: 160,
        h: 90,
        role: 'source',
        editable: false,
      },
    ],
    edges: [],
    groups: [],
    comments: [],
    references: [],
    productSources: {},
    updatedAt: '2026-12-08T00:00:00Z',
  };

  let state = canvasDocumentReducer(INITIAL_CANVAS_STATE, { type: 'HYDRATE', doc: baseDoc });
  // Edit 1 (undoCount=1)
  state = canvasDocumentReducer(state, {
    type: 'COMMIT',
    updater: (prev) => ({
      ...prev,
      nodes: prev.nodes.map((n) => (n.id === 'n1' ? { ...n, w: 200 } : n)),
    }),
    recordUndo: true,
    persist: true,
  });
  // Edit 2 (undoCount=2)
  state = canvasDocumentReducer(state, {
    type: 'COMMIT',
    updater: (prev) => ({
      ...prev,
      nodes: prev.nodes.map((n) => (n.id === 'n1' ? { ...n, w: 240 } : n)),
    }),
    recordUndo: true,
    persist: true,
  });
  // Undo once -> establish 1 undo item and 1 redo item
  state = canvasDocumentReducer(state, { type: 'UNDO' });
  assert.equal(state.undoStack.length, 1);
  assert.equal(state.redoStack.length, 1);
  assert.equal(state.doc?.nodes[0]?.w, 200);

  const baselinePersistSeq = state.persistSeq;
  let saveCount = 0;
  let cleanupCalls = 0;
  const mockRaf = createMockRaf();
  const nodeEl = createMockElement();
  const liveOffsetUpdates: Array<ReadonlyMap<string, LiveNodePreviewOffset>> = [];

  const session = createCanvasResizeSession({
    nodeId: 'n1',
    orig: { x: 100, y: 80, w: 200, h: 90 },
    dir: 'se',
    pointerId: 1,
    startWorld: { x: 300, y: 170 },
    clientToWorld: (cx, cy) => ({ x: cx, y: cy }),
    nodeEl: nodeEl as unknown as HTMLElement,
    onLiveNodeOffsets: (offsets) => liveOffsetUpdates.push(new Map(offsets)),
    onCommit: (id, rect) => {
      const prevSeq = state.persistSeq;
      state = canvasDocumentReducer(state, {
        type: 'COMMIT',
        updater: (prev) => ({
          ...prev,
          nodes: prev.nodes.map((n) => (n.id === id ? { ...n, ...rect } : n)),
        }),
        recordUndo: true,
        persist: true,
      });
      if (state.persistSeq > prevSeq) saveCount += 1;
    },
    onCleanup: () => {
      cleanupCalls += 1;
    },
    raf: mockRaf.raf,
    cancelRaf: mockRaf.cancelRaf,
  });

  // Drag SE handle -> preview updates in DOM transform only, zero state commits
  session.onMove({ pointerId: 1, clientX: 360, clientY: 200 });
  assert.equal(mockRaf.flushOne(), true);
  assert.match(nodeEl.style.transform, /scale\(/);
  assert.equal(nodeEl.classList.contains('is-dragging'), true);
  assert.equal(saveCount, 0);
  assert.equal(state.undoStack.length, 1);
  assert.equal(state.redoStack.length, 1);
  assert.equal(state.doc?.nodes[0]?.w, 200);

  // Queue another frame, then cancel via Esc and send a trailing pointerup
  session.onMove({ pointerId: 1, clientX: 410, clientY: 230 });
  assert.equal(mockRaf.pendingCount(), 1);
  session.onCancel();
  session.onUp({ pointerId: 1, clientX: 410, clientY: 230 });

  assert.equal(session.isCancelled(), true);
  assert.equal(mockRaf.pendingCount(), 0);
  assert.equal(mockRaf.cancelledIds().length, 1);
  assert.equal(cleanupCalls, 1);
  assert.equal(nodeEl.style.transform, '');
  assert.equal(nodeEl.style.transformOrigin, '');
  assert.equal(nodeEl.classList.contains('is-dragging'), false);
  assert.equal(liveOffsetUpdates[liveOffsetUpdates.length - 1]?.size, 0);
  assert.equal(state.doc?.nodes[0]?.w, 200);
  assert.equal(state.doc?.nodes[0]?.h, 90);
  assert.equal(state.undoStack.length, 1);
  assert.equal(state.redoStack.length, 1);
  assert.equal(saveCount, 0);
  assert.equal(state.persistSeq, baselinePersistSeq);

  // Now run a valid resize + pointerup -> commits ONCE
  const nodeEl2 = createMockElement();
  const validSession = createCanvasResizeSession({
    nodeId: 'n1',
    orig: { x: 100, y: 80, w: 200, h: 90 },
    dir: 'se',
    pointerId: 2,
    startWorld: { x: 300, y: 170 },
    clientToWorld: (cx, cy) => ({ x: cx, y: cy }),
    nodeEl: nodeEl2 as unknown as HTMLElement,
    onCommit: (id, rect) => {
      const prevSeq = state.persistSeq;
      state = canvasDocumentReducer(state, {
        type: 'COMMIT',
        updater: (prev) => ({
          ...prev,
          nodes: prev.nodes.map((n) => (n.id === id ? { ...n, ...rect } : n)),
        }),
        recordUndo: true,
        persist: true,
      });
      if (state.persistSeq > prevSeq) saveCount += 1;
    },
    raf: mockRaf.raf,
    cancelRaf: mockRaf.cancelRaf,
  });
  validSession.onMove({ pointerId: 2, clientX: 350, clientY: 210 });
  assert.equal(mockRaf.flushOne(), true);
  validSession.onUp({ pointerId: 2, clientX: 350, clientY: 210 });
  assert.equal(saveCount, 1);
  assert.equal(state.doc?.nodes[0]?.w, 250);
  assert.equal(state.doc?.nodes[0]?.h, 130);
  assert.equal(state.undoStack.length, 2);
  assert.equal(state.redoStack.length, 0);
});

test('Monitor drag/jog and Timeline ruler scrub Esc cancellation restore start values, cancel rAF, and suppress trailing pointerup', () => {
  // 1. Mid-Monitor-drag Esc cancellation + trailing pointerup suppression
  const monitorRaf = createMockRaf();
  const selBoxEl = createMockElement();
  const layerEl = createMockElement();
  const origSel = 'translate3d(3.5px, 7px, 0) scale(1, 1)';
  const origLayer = 'translate3d(10px, 20px, 0) rotate(0deg) scale(1, 1)';
  selBoxEl.style.transform = origSel;
  layerEl.style.transform = origLayer;
  const committedTransforms: Array<{ x: number; y: number }> = [];

  const dragSession = createMonitorTransformSession<{ x: number; y: number }>({
    pointerId: 7,
    startX: 100,
    startY: 100,
    origSelTransform: origSel,
    origLayerTransform: origLayer,
    selBoxEl: selBoxEl as unknown as HTMLElement,
    layerEl: layerEl as unknown as HTMLElement,
    computePreview: (cx, cy) => {
      const nx = 10 + (cx - 100);
      const ny = 20 + (cy - 100);
      return {
        selTransform: `translate3d(${nx * 0.35}px, ${ny * 0.35}px, 0) scale(1, 1)`,
        layerTransform: `translate3d(${nx}px, ${ny}px, 0) rotate(0deg) scale(1, 1)`,
        patch: { x: nx, y: ny },
      };
    },
    onCommit: (patch) => committedTransforms.push(patch),
    raf: monitorRaf.raf,
    cancelRaf: monitorRaf.cancelRaf,
  });

  dragSession.onMove({ pointerId: 7, clientX: 145, clientY: 130 });
  assert.equal(monitorRaf.flushOne(), true);
  assert.notEqual(selBoxEl.style.transform, origSel);
  assert.notEqual(layerEl.style.transform, origLayer);
  assert.equal(committedTransforms.length, 0);

  // Queue another move, cancel via Esc, then send trailing pointerup
  dragSession.onMove({ pointerId: 7, clientX: 180, clientY: 160 });
  assert.equal(monitorRaf.pendingCount(), 1);
  dragSession.onCancel();
  dragSession.onUp({ pointerId: 7, clientX: 180, clientY: 160 });

  assert.equal(dragSession.isCancelled(), true);
  assert.equal(monitorRaf.pendingCount(), 0);
  assert.equal(selBoxEl.style.transform, origSel);
  assert.equal(layerEl.style.transform, origLayer);
  assert.equal(committedTransforms.length, 0);

  // 2. Mid-Timeline-ruler-scrub Esc cancellation + trailing pointerup suppression
  const scrubRaf = createMockRaf();
  const playheadEl = createMockElement();
  const seeks: number[] = [];
  const rulerSession = createScrubGestureSession({
    pointerId: 9,
    origSec: 3.0,
    initialClientX: 100,
    computeSec: (cx) => (cx - 16) / 20,
    onPreviewSec: (sec) => {
      playheadEl.style.transform = computePlayheadTransform(sec, 20, 16);
    },
    onSeek: (sec) => seeks.push(sec),
    raf: scrubRaf.raf,
    cancelRaf: scrubRaf.cancelRaf,
  });

  // Move pointer (coalesced in rAF, does not run until rAF fires), then cancel via Esc mid-scrub
  rulerSession.onMove({ pointerId: 9, clientX: 216 });
  assert.equal(scrubRaf.pendingCount(), 1);
  rulerSession.onCancel();
  // Trailing pointerup must be completely ignored
  rulerSession.onUp({ pointerId: 9, clientX: 316 });

  assert.equal(rulerSession.isCancelled(), true);
  assert.equal(scrubRaf.pendingCount(), 0);
  assert.equal(seeks[seeks.length - 1], 3.0);
  assert.equal(playheadEl.style.transform, computePlayheadTransform(3.0, 20, 16));
});

test('Canvas marquee, Timeline splitter, and CanvasEdges use GPU transforms and live node preview offsets', () => {
  // 1. Marquee GPU transform plan (zero left/top/width/height)
  const plan = computeMarqueeTransformPlan({ x: 42, y: 18, w: 120, h: 64 });
  assert.equal(plan.containerTransform, 'translate3d(42px, 18px, 0)');
  assert.equal(plan.fillTransform, 'scale3d(120, 64, 1)');
  assert.equal(plan.bottomTransform, 'translate3d(0, 63px, 0) scale3d(120, 1, 1)');
  assert.equal(plan.rightTransform, 'translate3d(119px, 0, 0) scale3d(1, 64, 1)');

  // 2. Timeline splitter GPU transform preview (zero onCommitHeight during drag)
  const splitRaf = createMockRaf();
  const splitHandleEl = createMockElement();
  const committedHeights: number[] = [];
  const splitSession = createTimelineSplitSession({
    pointerId: 3,
    startY: 500,
    origHeightPx: 240,
    handleEl: splitHandleEl as unknown as HTMLElement,
    onCommitHeight: (h) => committedHeights.push(h),
    raf: splitRaf.raf,
    cancelRaf: splitRaf.cancelRaf,
  });
  splitSession.onMove({ pointerId: 3, clientY: 440 });
  assert.equal(splitRaf.flushOne(), true);
  assert.equal(splitHandleEl.style.transform, 'translate3d(0, -60px, 0)');
  assert.equal(committedHeights.length, 0);
  splitSession.onUp({ pointerId: 3, clientY: 440 });
  assert.equal(splitHandleEl.style.transform, '');
  assert.deepEqual(committedHeights, [300]);

  // 3. CanvasEdges tracks live node preview offsets without waiting for commit
  const fromNode: CanvasNode = {
    id: 'a',
    kind: 'image',
    asset: 'a.png',
    label: 'A',
    x: 100,
    y: 100,
    w: 160,
    h: 80,
    role: 'source',
    editable: false,
  };
  const toNode: CanvasNode = {
    id: 'b',
    kind: 'composition',
    asset: 'b.comp',
    label: 'B',
    x: 400,
    y: 100,
    w: 180,
    h: 80,
    role: 'product',
    editable: true,
  };
  const basePts = computeEdgePathPoints(fromNode, toNode);
  const movedTo = applyNodePreviewOffset(toNode, { dx: 50, dy: 40 });
  const livePts = computeEdgePathPoints(fromNode, movedTo);
  assert.notEqual(livePts.d, basePts.d);
  assert.match(livePts.d, /450 180$/);
  assert.equal(livePts.midX, basePts.midX + 25);
  assert.equal(livePts.midY, basePts.midY + 20);
});

test('DarkroomSelect keyboard open, QuotaPane instance-token drill, TitleBar & Engines layout stability invariants', () => {
  assert.equal(resolveSelectOpenMode({ isKeyboardKey: true }), 'keyboard');
  assert.equal(resolveSelectOpenMode({ detail: 0 }), 'keyboard');
  assert.equal(resolveSelectOpenMode({ detail: 1 }), 'pointer');

  const stagesCss = readSrc('design/stages.css');
  assert.match(stagesCss, /\.dk-select-menu\[data-open-mode='keyboard'\]/);
  assert.doesNotMatch(stagesCss, /\.dk-select-btn\s*\{[^}]*transition:\s*[^}]*(?:border-color|background-color)/s);

  const baseCss = readSrc('design/base.css');
  assert.doesNotMatch(baseCss, /\.dk-switch-track\s*\{[^}]*transition:\s*background-color/s);

  const telemetryCss = readSrc('design/telemetry.css');
  assert.doesNotMatch(telemetryCss, /scaleX\(0\.18\)/);

  const quotaTsx = readSrc('shell/right-rail/QuotaPane.tsx');
  assert.match(quotaTsx, /shouldRestoreFocusForInstance\(/);
  assert.match(quotaTsx, /shouldCommitExitCleanup\(/);
  assert.match(quotaTsx, /syncInertState\(/);

  const titleBarTsx = readSrc('shell/TitleBarPopovers.tsx');
  assert.match(titleBarTsx, /tb-overview-status-slot/);

  const poolListTsx = readSrc('stages/engines/PoolEndpointsList.tsx');
  const actionRowIdx = poolListTsx.indexOf('<div className="action-row">');
  const probeSlotIdx = poolListTsx.indexOf('className="endpoint-probe-slot"');
  assert.ok(actionRowIdx > 0 && probeSlotIdx > actionRowIdx, 'Probe slot must sit below action-row');

  const smallBounds = computeContextMenuViewportBounds({
    x: 190,
    y: 150,
    menuWidth: 200,
    menuHeight: 260,
    viewportWidth: 320,
    viewportHeight: 180,
  });
  assert.equal(smallBounds.maxHeight, 164);
  assert.equal(smallBounds.y, 8);
  assert.equal(smallBounds.x, 112);

  const videoCanvasCss = readSrc('design/video-canvas.css');
  assert.match(videoCanvasCss, /\.vw-context-menu\s*\{[^}]*max-height:\s*calc\(100vh - 16px\);[^}]*overflow-y:\s*auto;/s);
});
