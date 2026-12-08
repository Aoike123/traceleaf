import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { lintUiFeelContent } from '../scripts/check-ui-feel.mjs';
import {
  derivePopoverPresenceState,
  shouldCommitExitCleanup,
  shouldRestoreFocusForInstance,
} from '../src/shell/popoverFocus.ts';
import { clampContextMenuPosition } from '../src/shell/shellTelemetryHelpers.ts';
import {
  computeNodeDragPreview,
  formatNodeDragTransform,
} from '../src/studios/video/canvas/useCanvasGestures.ts';
import { computeJogProgress } from '../src/studios/video/director/timelinePreview.ts';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(TESTS_DIR, '..', 'src');

function readSrc(relPath: string): string {
  return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

test('check-ui-feel rejects standalone transition-duration, var(--*) in property position, logical layout props, and JS el.style.transition', () => {
  const negativeCases: Array<{ name: string; relPath: string; content: string; expectMatch: RegExp }> = [
    {
      name: 'standalone transition-duration without explicit transition-property',
      relPath: 'design/bad-duration.css',
      content: '.chip { transition-duration: 150ms; }',
      expectMatch: /standalone transition-duration/,
    },
    {
      name: 'standalone inline TSX transitionDuration without transitionProperty',
      relPath: 'shell/BadDuration.tsx',
      content: `<div style={{ transitionDuration: '150ms' }} />`,
      expectMatch: /standalone inline transitionDuration/,
    },
    {
      name: 'bare transition: var(--*) without explicit safe property name',
      relPath: 'design/bad-var-bare.css',
      content: '.card { transition: var(--card-transition); }',
      expectMatch: /var\(--\*\) without an explicit safe property name/,
    },
    {
      name: 'var(--*) in transition property-name position before duration',
      relPath: 'design/bad-var-pos.css',
      content: '.card { transition: var(--anim-prop) 150ms var(--ease); }',
      expectMatch: /var\(--\*\) without an explicit safe property name/,
    },
    {
      name: 'var(--*) in transition property-name position preceding a valid property word',
      relPath: 'design/bad-var-order.css',
      content: '.card { transition: var(--anim-prop) transform 150ms; }',
      expectMatch: /var\(--\*\) in property-name position/,
    },
    {
      name: 'var(--*) inside transition-property declaration',
      relPath: 'design/bad-var-prop.css',
      content: '.card { transition-property: opacity, var(--prop-name); }',
      expectMatch: /dynamic var\(--\*\) in transition-property/,
    },
    {
      name: 'logical layout property inline-size in transition',
      relPath: 'design/bad-logical-transition.css',
      content: '.drawer { transition: inline-size 180ms ease; }',
      expectMatch: /forbidden layout transition 'inline-size'/,
    },
    {
      name: 'logical layout property block-size and inset-inline-start in transition-property',
      relPath: 'design/bad-logical-prop.css',
      content: '.drawer { transition-property: block-size, inset-inline-start; }',
      expectMatch: /forbidden transition-property 'block-size'/,
    },
    {
      name: 'logical layout properties in @keyframes',
      relPath: 'design/bad-logical-keyframes.css',
      content:
        '@keyframes expand-logical {\n  from { min-inline-size: 0; margin-block-start: 4px; padding-inline-end: 0; }\n  to { max-block-size: 240px; inset-block: 8px; }\n}',
      expectMatch: /forbidden layout property '(min-inline-size|margin-block-start|padding-inline-end|max-block-size|inset-block)' in @keyframes/,
    },
    {
      name: 'JS el.style.transition shorthand defaulting to all',
      relPath: 'shell/badStyleAssign.ts',
      content: `el.style.transition = '150ms ease';`,
      expectMatch: /defaults to 'all'/,
    },
    {
      name: 'JS el.style.transition animating layout width',
      relPath: 'shell/badStyleLayout.ts',
      content: `nodeRef.current.style.transition = 'width 200ms ease';`,
      expectMatch: /forbidden layout transition 'width'/,
    },
    {
      name: 'JS el.style.transition dynamic expression',
      relPath: 'shell/badStyleDynamic.ts',
      content: `el.style.transition = nextTransitionSpec;`,
      expectMatch: /dynamic inline transition assignment/,
    },
    {
      name: 'JS el.style.transitionProperty with logical layout property',
      relPath: 'shell/badStyleProp.ts',
      content: `el.style.transitionProperty = 'padding-inline';`,
      expectMatch: /forbidden inline transitionProperty \(padding-inline\)/,
    },
    {
      name: 'JSX style={{ transition }} with logical layout property',
      relPath: 'shell/BadJsxLogical.tsx',
      content: `<div style={{ transition: 'max-inline-size 160ms ease' }} />`,
      expectMatch: /forbidden layout transition 'max-inline-size'/,
    },
  ];

  for (const fixture of negativeCases) {
    const violations = lintUiFeelContent({ relPath: fixture.relPath, content: fixture.content });
    assert.ok(violations.length > 0, `Expected violation for "${fixture.name}", got 0`);
    assert.ok(
      violations.some((v) => fixture.expectMatch.test(v)),
      `Expected violation matching ${fixture.expectMatch} for "${fixture.name}", got: ${JSON.stringify(violations)}`,
    );
  }
});

test('check-ui-feel allows valid var(--dur-*) / var(--vw-*) timing tokens after explicit safe properties', () => {
  const validCss = `
    .panel {
      transition: transform var(--dur-fast) var(--ease);
    }
    .vw-pill {
      transition:
        opacity var(--vw-dur-out) var(--vw-ease),
        transform var(--vw-dur-in) var(--vw-ease);
    }
    .explicit-pair {
      transition-property: opacity, transform;
      transition-duration: 160ms;
    }
  `;
  assert.deepEqual(lintUiFeelContent({ relPath: 'design/valid.css', content: validCss }), []);
});

test('EnginesStage context menu clamping stays inside viewport bounds across edges and resizes', () => {
  const normal = clampContextMenuPosition({
    x: 240,
    y: 180,
    menuWidth: 200,
    menuHeight: 220,
    viewportWidth: 1280,
    viewportHeight: 800,
  });
  assert.deepEqual(normal, { x: 240, y: 180 });

  // Bottom-right corner overflow clamps inside margin (8px)
  const clampedRightBottom = clampContextMenuPosition({
    x: 1265,
    y: 785,
    menuWidth: 200,
    menuHeight: 220,
    viewportWidth: 1280,
    viewportHeight: 800,
  });
  assert.deepEqual(clampedRightBottom, { x: 1072, y: 572 });

  // Negative / top-left overflow clamps to margin
  const clampedTopLeft = clampContextMenuPosition({
    x: -20,
    y: 2,
    menuWidth: 200,
    menuHeight: 220,
    viewportWidth: 1280,
    viewportHeight: 800,
  });
  assert.deepEqual(clampedTopLeft, { x: 8, y: 8 });

  // Narrow viewport resize keeps menu bounded
  const narrow = clampContextMenuPosition({
    x: 500,
    y: 500,
    menuWidth: 200,
    menuHeight: 220,
    viewportWidth: 320,
    viewportHeight: 400,
  });
  assert.deepEqual(narrow, { x: 112, y: 172 });

  const enginesTsx = readSrc('stages/engines/EnginesStage.tsx');
  assert.match(enginesTsx, /createPortal\(/);
  assert.match(enginesTsx, /getOrCreateDarkroomPortalRoot\(/);
  assert.match(enginesTsx, /clampContextMenuPosition\(/);
});

test('Synchronous inert derivation, open-instance exit cleanup, and token-scoped focus return', () => {
  // Closing becomes inert synchronously on the same render frame (open=false, rendered=true)
  const closingState = derivePopoverPresenceState({
    open: false,
    rendered: true,
    reducedMotion: false,
  });
  assert.deepEqual(closingState, { rendered: true, state: 'closing', inert: true });

  // Reduced-motion unmounts immediately when closed
  const reducedClosed = derivePopoverPresenceState({
    open: false,
    rendered: true,
    reducedMotion: true,
  });
  assert.deepEqual(reducedClosed, { rendered: false, state: 'closing', inert: true });

  // Rapid close -> reopen increments token; stale timer from token 1 cannot clear token 2
  assert.equal(shouldCommitExitCleanup(1, 1, false), true);
  assert.equal(shouldCommitExitCleanup(2, 1, true), false);
  assert.equal(shouldCommitExitCleanup(2, 1, false), false);

  // Focus return verifies both instance token and that activeElement didn't intentionally move outside
  const innerEl = { tagName: 'BUTTON' };
  const outsideInput = { tagName: 'INPUT' };
  const openerEl = { tagName: 'BUTTON', isConnected: true };
  const containerEl = {
    contains(el: unknown) {
      return el === innerEl;
    },
  };

  assert.equal(
    shouldRestoreFocusForInstance({
      currentToken: 1,
      closingToken: 1,
      opener: openerEl as unknown as HTMLElement,
      container: containerEl as unknown as HTMLElement,
      activeElement: innerEl as unknown as Element,
    }),
    true,
  );

  // Rapid reopen bumps currentToken -> stale rAF from closingToken 1 must NOT restore focus
  assert.equal(
    shouldRestoreFocusForInstance({
      currentToken: 2,
      closingToken: 1,
      opener: openerEl as unknown as HTMLElement,
      container: containerEl as unknown as HTMLElement,
      activeElement: innerEl as unknown as Element,
    }),
    false,
  );

  // User intentionally focused an outside input -> must NOT steal focus back to opener
  assert.equal(
    shouldRestoreFocusForInstance({
      currentToken: 1,
      closingToken: 1,
      opener: openerEl as unknown as HTMLElement,
      container: containerEl as unknown as HTMLElement,
      activeElement: outsideInput as unknown as Element,
    }),
    false,
  );
});

test('GPU transform helpers and reduced-motion specificity guards stay intact', () => {
  const jogHalf = computeJogProgress(5, 10);
  assert.equal(jogHalf.fillTransform, 'scaleX(0.5)');
  assert.equal(jogHalf.headRailTransform, 'translate3d(50%, 0, 0)');

  const jogClamped = computeJogProgress(25, 10);
  assert.equal(jogClamped.fillTransform, 'scaleX(1)');
  assert.equal(jogClamped.headRailTransform, 'translate3d(100%, 0, 0)');

  const origins = new Map([['n1', { x: 100, y: 200 }]]);
  const drag = computeNodeDragPreview({
    origins,
    primaryId: 'n1',
    primarySize: { w: 180, h: 100 },
    otherNodes: [{ x: 400, y: 200, w: 180, h: 100 }],
    rawDx: 118,
    rawDy: 14,
    zoomK: 1,
    altKey: false,
  });
  assert.equal(drag.dx, 120);
  assert.equal(drag.dy, 14);
  assert.equal(formatNodeDragTransform(drag.dx, drag.dy), 'translate3d(120px, 14px, 0)');
  assert.deepEqual(drag.positions, { n1: { x: 220, y: 214 } });

  const telemetryCss = readSrc('design/telemetry.css');
  assert.match(
    telemetryCss,
    /@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{[^}]*\.cy-stage\.is-drill\s+\.cy-overview,\s*\.cy-stage\.is-drill\s+\.cy-drill[^}]*transition:\s*none;\s*animation:\s*none;\s*transform:\s*none;/s,
  );

  const videoCanvasCss = readSrc('design/video-canvas-nodes.css');
  assert.doesNotMatch(videoCanvasCss, /\.vw-node\s*\{[^}]*transition:\s*border-color/s);
  assert.match(videoCanvasCss, /\.vw-node\.is-dragging\s*\{[^}]*transition:\s*none;/s);
});
