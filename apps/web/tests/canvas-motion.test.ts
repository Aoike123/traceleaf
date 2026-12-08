import assert from 'node:assert/strict';
import test from 'node:test';
import {
  clampZoom,
  cameraPresentation,
  createCameraMotion,
  computeEdgeAutoPan,
  computeFitViewport,
  computeNodeSnap,
  EDGE_PAN_MARGIN_PX,
  EDGE_PAN_MAX_PX_PER_FRAME,
  evaluateCubicBezier,
  FIT_DURATION_MS,
  MARQUEE_THRESHOLD_PX,
  SNAP_SCREEN_PX,
} from '../src/studios/video/canvas/useCanvasGestures.ts';

import { presentedViewport, screenToWorld } from '../src/studios/video/canvas/useCanvasCamera.ts';
import { beginNodeDrag } from '../src/studios/video/canvas/canvasNodeDrag.ts';
import { createEmptyCanvas } from '../src/studios/video/ports/videoPortShared.ts';
import type { CanvasNode } from '../src/contracts/video-studio.ts';

test('settled visual origin and hit coordinates use the same device-pixel translation', () => {
  const vp = { x: 14.6, y: -8.2, k: 0.25 };
  for (const dpr of [1.25, 1.5]) {
    const display = presentedViewport(vp, false, dpr);
    const x = Math.round(vp.x * dpr) / dpr;
    const y = Math.round(vp.y * dpr) / dpr;
    assert.equal(cameraPresentation(vp, false, dpr).transform, `translate(${x}px, ${y}px) scale(0.25)`);
    assert.deepEqual(screenToWorld(x, y, display), { x: 0, y: 0 });
    assert.deepEqual(screenToWorld(x - 5, y + 10, display), { x: -20, y: 40 });
    assert.equal(presentedViewport(vp, true, dpr), vp);
  }
});

test('pointerdown installs cancellation before the first node drag preview or pointerup commit', t => {
  const events = new EventTarget();
  const frames = new Map<number, FrameRequestCallback>();
  for (const [name, value] of Object.entries({
    window: events,
    requestAnimationFrame: (callback: FrameRequestCallback) => { frames.set(1, callback); return 1; },
    cancelAnimationFrame: (id: number) => frames.delete(id),
  })) {
    const original = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { configurable: true, value });
    t.after(() => {
      if (original) Object.defineProperty(globalThis, name, original);
      else Reflect.deleteProperty(globalThis, name);
    });
  }
  const doc = createEmptyCanvas('test', 'Test');
  const node: CanvasNode = { id: 'a', x: 10, y: 20, w: 200, h: 100, kind: 'image',
    asset: 'a.png', label: 'A', role: 'source', editable: false };
  doc.nodes = [node];
  const active = { current: null as (() => void) | null };
  let selection = ['b'];
  const down = { pointerId: 1, clientX: 5, clientY: 5, stopPropagation() {} };
  beginNodeDrag(down as Parameters<typeof beginNodeDrag>[0], node, {
    doc, stageRef: { current: null }, selectedNodeIds: selection, selectedEdgeId: null,
    onSelectNodes: ids => { selection = ids; }, onSelectEdge: () => {},
    activeGestureCleanupRef: active, latestVpRef: { current: doc.viewport },
    clientToWorld: (x, y) => ({ x, y }), commitViewportImmediate: () => assert.fail('unexpected pan'),
    onMoveNodes: () => assert.fail('unexpected history entry'), setActiveGesture: () => {}, setGuides: () => {},
  });
  const dispatch = (type: string) => events.dispatchEvent(Object.assign(new Event(type), {
    pointerId: 1, clientX: 85, clientY: 30, altKey: false,
  }));
  assert.deepEqual(selection, ['a']);
  dispatch('pointermove');
  assert.equal(frames.size, 1);
  assert.ok(active.current);
  active.current();
  dispatch('pointerup');
  assert.equal(active.current, null);
  assert.equal(frames.size, 0);
  assert.deepEqual(selection, ['b']);
  assert.deepEqual([node.x, node.y], [10, 20]);
});

test('camera releases its composited layer 120ms after the last zoom frame', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const vp = { x: 14.6, y: -8.2, k: 1.75 };
  let camera = cameraPresentation(vp, false);
  const motion = createCameraMotion(moving => { camera = cameraPresentation(vp, moving); });
  motion.begin();
  assert.equal(camera.transform, 'translate3d(14.6px, -8.2px, 0) scale(1.75)');
  motion.settle();
  t.mock.timers.tick(100);
  motion.settle();
  t.mock.timers.tick(119);
  assert.equal(camera.className, 'vw-cam is-camera-moving');
  t.mock.timers.tick(1);
  assert.deepEqual(camera, { className: 'vw-cam', transform: 'translate(15px, -8px) scale(1.75)' });
});

test('FEEL_SPEC canvas motion constants stay locked to frozen thresholds', () => {
  assert.equal(MARQUEE_THRESHOLD_PX, 3);
  assert.equal(EDGE_PAN_MARGIN_PX, 44);
  assert.equal(EDGE_PAN_MAX_PX_PER_FRAME, 14);
  assert.equal(SNAP_SCREEN_PX, 6);
  assert.equal(FIT_DURATION_MS, 220);
  assert.equal(clampZoom(0.1), 0.25);
  assert.equal(clampZoom(3), 2);
});

test('evaluateCubicBezier(0.16, 1, 0.3, 1) produces responsive ease-out curve', () => {
  assert.equal(evaluateCubicBezier(0), 0);
  assert.equal(evaluateCubicBezier(1), 1);
  const early = evaluateCubicBezier(0.2);
  const mid = evaluateCubicBezier(0.5);
  assert.ok(early > 0.5, `expected fast start at u=0.2, got ${early}`);
  assert.ok(mid > early && mid < 1, `expected monotonic ease-out, got ${mid}`);
});

test('computeFitViewport fits node bounds inside visible stage area', () => {
  const vp = computeFitViewport(
    [
      { x: 100, y: 100, w: 300, h: 200 },
      { x: 600, y: 400, w: 200, h: 150 },
    ],
    1000,
    700,
  );
  assert.ok(vp.k >= 0.25 && vp.k <= 1.15);
  const screenLeft = 100 * vp.k + vp.x;
  const screenRight = 800 * vp.k + vp.x;
  assert.ok(screenLeft >= 0 && screenRight <= 1000);
});

test('computeEdgeAutoPan triggers inside 44px margin and caps at 14px/frame', () => {
  const rect = { left: 100, top: 50, right: 900, bottom: 650 };
  assert.deepEqual(computeEdgeAutoPan(500, 350, rect), { panX: 0, panY: 0 });

  const nearTopLeft = computeEdgeAutoPan(110, 60, rect);
  assert.ok(nearTopLeft.panX > 0 && nearTopLeft.panX <= 14);
  assert.ok(nearTopLeft.panY > 0 && nearTopLeft.panY <= 14);

  const pastBottomRight = computeEdgeAutoPan(920, 680, rect);
  assert.deepEqual(pastBottomRight, { panX: -14, panY: -14 });
});

test('computeNodeSnap snaps edges and centerlines within 6/k screen-px and disables on Alt', () => {
  const others = [{ x: 400, y: 200, w: 200, h: 100 }];

  // Right edge of primary (297 + 100 = 397) within 6/1=6 of other.left (400) -> +3
  // CenterY of primary (203 + 45 = 248) within 6 of other.centerY (250) -> +2 (closest Y match)
  const snapped = computeNodeSnap({ x: 297, y: 203, w: 100, h: 90 }, others, 1, false);
  assert.equal(snapped.dx, 3);
  assert.equal(snapped.dy, 2);
  assert.deepEqual(snapped.vGuides, [400]);
  assert.deepEqual(snapped.hGuides, [250]);

  // At zoom k=2, threshold is 6/2=3px; delta=4px on X and 4px on Y must NOT snap
  const zoomedOutOfThreshold = computeNodeSnap({ x: 296, y: 204, w: 100, h: 84 }, others, 2, false);
  assert.deepEqual(zoomedOutOfThreshold, { dx: 0, dy: 0, vGuides: [], hGuides: [] });

  // Alt key bypasses snapping completely
  const altBypass = computeNodeSnap({ x: 297, y: 203, w: 100, h: 90 }, others, 1, true);
  assert.deepEqual(altBypass, { dx: 0, dy: 0, vGuides: [], hGuides: [] });
});
