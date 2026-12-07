import assert from 'node:assert/strict';
import test from 'node:test';
import { resolveHighlightedOptionIndex } from '../src/shell/darkroomSelectHighlight.ts';
import { restoreFocusIfScoped, syncInertState } from '../src/shell/popoverFocus.ts';
import { createUnifiedRafLoop } from '../src/studios/video/canvas/useCanvasGestures.ts';
import {
  computeClipDragPreview,
  computeClipTrimPreview,
  computePlayheadTransform,
  formatClipPreviewTransform,
} from '../src/studios/video/director/timelinePreview.ts';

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
