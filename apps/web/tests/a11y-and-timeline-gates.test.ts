import assert from 'node:assert/strict';
import test from 'node:test';
import { lintUiFeelContent } from '../scripts/check-ui-feel.mjs';
import {
  REQUIRED_PLAYWRIGHT_PROJECTS,
  verifyPlaywrightManifest,
} from '../scripts/run-playwright-zero-skip.mjs';
import { isImeComposingEvent } from '../src/app/contexts/shellLayoutState.ts';
import {
  computeDynamicMaxTimelineHeight,
  normalizeLayerTimePatch,
  normalizeLayerTransformPatch,
} from '../src/studios/video/director/timelinePreview.ts';

test('check-ui-feel AST catches CSS transition shorthand, gap, grid-template-*, transition-property, CSS escapes, and @keyframes layout animations', () => {
  const bypassCases: Array<{ name: string; relPath: string; content: string; expectMatch: RegExp }> = [
    {
      name: 'shorthand transition without property defaults to all',
      relPath: 'design/sample.css',
      content: '.box { transition: 150ms; }',
      expectMatch: /defaults to 'all'/,
    },
    {
      name: 'shorthand transition with timing function only defaults to all',
      relPath: 'design/sample.css',
      content: '.box { transition: 150ms cubic-bezier(0.16, 1, 0.3, 1); }',
      expectMatch: /defaults to 'all'/,
    },
    {
      name: 'multi-layer transition sneaking in gap',
      relPath: 'design/sample.css',
      content: '.box {\n  transition:\n    opacity 150ms ease,\n    gap 150ms ease;\n}',
      expectMatch: /forbidden layout transition 'gap'/,
    },
    {
      name: 'transition on grid-template-columns',
      relPath: 'design/sample.css',
      content: '.grid { transition: grid-template-columns 200ms ease; }',
      expectMatch: /forbidden layout transition 'grid-template-columns'/,
    },
    {
      name: 'longhand transition-property with height and width',
      relPath: 'design/sample.css',
      content: '.panel { transition-property: opacity, width; }',
      expectMatch: /forbidden transition-property 'width'/,
    },
    {
      name: 'CSS escape bypass attempt on transition width',
      relPath: 'design/sample.css',
      content: '.panel { transition: w\\69 dth 150ms ease; }',
      expectMatch: /forbidden layout transition 'width'/,
    },
    {
      name: '@keyframes animating width/left/top/height',
      relPath: 'design/sample.css',
      content: '@keyframes slide-bad {\n  from { width: 0; left: 0px; }\n  to { width: 120px; top: 10px; }\n}',
      expectMatch: /forbidden layout property '(width|left|top)' in @keyframes/,
    },
    {
      name: 'inline TSX transition shorthand without property',
      relPath: 'shell/Bad.tsx',
      content: `<div style={{ transition: '150ms ease' }} />`,
      expectMatch: /defaults to 'all'/,
    },
    {
      name: 'inline TSX transitionProperty gap',
      relPath: 'shell/Bad.tsx',
      content: `<div style={{ transitionProperty: 'opacity, gap' }} />`,
      expectMatch: /forbidden inline transitionProperty \(gap\)/,
    },
    {
      name: 'inline TSX ternary transition smuggling layout left',
      relPath: 'shell/BadTernary.tsx',
      content: `<div style={{ transition: cond ? 'left 150ms ease' : 'none' }} />`,
      expectMatch: /forbidden layout transition 'left'/,
    },
    {
      name: 'inline TSX multiline ternary transition defaulting to all',
      relPath: 'shell/BadMultiline.tsx',
      content: `<div\n  style={{\n    transition: active\n      ? '150ms ease'\n      : 'none',\n  }}\n/>`,
      expectMatch: /defaults to 'all'/,
    },
    {
      name: 'inline TSX ternary transitionProperty smuggling width',
      relPath: 'shell/BadTernaryProp.tsx',
      content: `<div style={{ transitionProperty: cond ? 'opacity, width' : 'opacity' }} />`,
      expectMatch: /forbidden inline transitionProperty \(width\)/,
    },
    {
      name: 'inline TSX template literal transition smuggling top',
      relPath: 'shell/BadTemplate.tsx',
      content: `<div style={{ transition: \`top \${dur}ms ease\` }} />`,
      expectMatch: /forbidden layout transition 'top'/,
    },
  ];

  for (const c of bypassCases) {
    const violations = lintUiFeelContent({ relPath: c.relPath, content: c.content });
    assert.ok(violations.length > 0, `Expected violation for case "${c.name}", got 0`);
    assert.ok(
      violations.some((v) => c.expectMatch.test(v)),
      `Expected violation matching ${c.expectMatch} for "${c.name}", got: ${JSON.stringify(violations)}`,
    );
  }
});

test('check-ui-feel AST allows GPU-composited opacity/transform transitions and transform/opacity @keyframes', () => {
  const cleanCss = `
    .card {
      transition:
        opacity var(--dur-out) var(--ease),
        transform var(--dur-in) var(--ease);
    }
    .reset {
      transition: none;
    }
    @keyframes fade-slide {
      from { opacity: 0; transform: translateY(4px); }
      to { opacity: 1; transform: none; }
    }
  `;
  const cssViolations = lintUiFeelContent({ relPath: 'design/clean.css', content: cleanCss });
  assert.deepEqual(cssViolations, []);

  const cleanTsx = `<div style={{ transition: 'opacity 150ms ease, transform 150ms ease' }} />`;
  const tsxViolations = lintUiFeelContent({ relPath: 'shell/Clean.tsx', content: cleanTsx });
  assert.deepEqual(tsxViolations, []);

  const cleanTernaryTsx = `<div style={{ transition: cond ? 'opacity 150ms ease' : 'none' }} />`;
  const ternaryViolations = lintUiFeelContent({ relPath: 'shell/CleanTernary.tsx', content: cleanTernaryTsx });
  assert.deepEqual(ternaryViolations, []);
});

test('verifyPlaywrightManifest enforces all 4 projects, matches planned counts, and fails on any skipped or failed test', () => {
  const mkSuite = (projectName: string, statuses: string[]) => ({
    title: 'a11y-keyboard.spec.ts',
    specs: statuses.map((status, idx) => ({
      id: `id-${idx}`, title: `spec-${idx}`,
      tests: [
        {
          projectName,
          expectedStatus: 'passed',
          status: status === 'passed' ? 'expected' : status === 'skipped' ? 'skipped' : 'unexpected',
          results: [{ status }],
        },
      ],
    })),
  });

  const healthyReport = {
    suites: REQUIRED_PLAYWRIGHT_PROJECTS.map((projectName) =>
      mkSuite(projectName, ['passed', 'passed', 'passed', 'passed', 'passed']),
    ),
  };
  const healthyResult = verifyPlaywrightManifest(healthyReport, { plan: healthyReport });
  assert.equal(healthyResult.ok, true);
  assert.deepEqual(healthyResult.errors, []);
  for (const proj of REQUIRED_PLAYWRIGHT_PROJECTS) {
    assert.equal(healthyResult.projects[proj].planned, 5);
    assert.equal(healthyResult.projects[proj].passed, 5);
    assert.equal(healthyResult.projects[proj].skipped, 0);
  }

  for (const mutation of ['substitute', 'duplicate', 'flaky', 'missing'] as const) {
    const altered = structuredClone(healthyReport);
    for (const suite of altered.suites) {
      const spec = suite.specs[0]!;
      if (mutation === 'substitute') spec.id = 'unplanned';
      if (mutation === 'duplicate') spec.id = suite.specs[1]!.id;
      if (mutation === 'flaky') {
        spec.tests[0]!.status = 'flaky';
        spec.tests[0]!.results.unshift({ status: 'failed' });
      }
      if (mutation === 'missing') suite.specs.pop();
    }
    assert.equal(verifyPlaywrightManifest(altered, { plan: healthyReport }).ok, false, mutation);
  }

  const skippedReport = {
    suites: [
      mkSuite('desktop-1440', ['passed', 'skipped']),
      mkSuite('desktop-1280', ['passed', 'passed']),
      mkSuite('mobile-390', ['passed', 'passed']),
      mkSuite('narrow-320', ['passed', 'passed']),
    ],
  };
  const skippedResult = verifyPlaywrightManifest(skippedReport, { plan: healthyReport });
  assert.equal(skippedResult.ok, false);
  assert.ok(skippedResult.errors.some((e) => e.includes('1 skipped test')));

  const missingProjReport = {
    suites: [
      mkSuite('desktop-1440', ['passed']),
      mkSuite('desktop-1280', ['passed']),
      mkSuite('mobile-390', ['passed']),
    ],
  };
  const missingResult = verifyPlaywrightManifest(missingProjReport, { plan: healthyReport });
  assert.equal(missingResult.ok, false);
  assert.ok(missingResult.errors.some((e) => e.includes('narrow-320')));

  const mismatchPlannedReport = {
    suites: [
      mkSuite('desktop-1440', ['passed', 'passed']),
      mkSuite('desktop-1280', ['passed']),
      mkSuite('mobile-390', ['passed', 'passed']),
      mkSuite('narrow-320', ['passed', 'passed']),
    ],
  };
  const incomplete = verifyPlaywrightManifest(mismatchPlannedReport, { plan: healthyReport });
  assert.equal(incomplete.ok, false);
  assert.ok(incomplete.errors.some(e => e.includes('Missing planned test: desktop-1280/')));
  const mismatchResult = verifyPlaywrightManifest(mismatchPlannedReport, { plan: mismatchPlannedReport });
  assert.equal(mismatchResult.ok, false);
  assert.ok(mismatchResult.errors.some((e) => /planned test count mismatch/i.test(e)));
});

test('isImeComposingEvent detects native composition AND internal data-ime-composing attribute without global Document crash', () => {
  class FakeElement {
    private readonly composing: boolean;
    constructor(composing: boolean) {
      this.composing = composing;
    }
    closest(selector: string) {
      return selector === '[data-ime-composing="true"]' && this.composing ? this : null;
    }
  }
  const origElement = globalThis.Element;
  (globalThis as unknown as { Element: unknown }).Element = FakeElement;
  try {
    assert.equal(
      isImeComposingEvent({
        isComposing: false,
        keyCode: 27,
        target: new FakeElement(true) as unknown as EventTarget,
      }),
      true,
    );
    assert.equal(
      isImeComposingEvent({
        isComposing: false,
        keyCode: 27,
        target: new FakeElement(false) as unknown as EventTarget,
      }),
      false,
    );
  } finally {
    (globalThis as unknown as { Element: unknown }).Element = origElement;
  }
  assert.equal(isImeComposingEvent({ isComposing: false, keyCode: 27, target: null }, true), true);
  assert.equal(isImeComposingEvent({ isComposing: true, keyCode: 27, target: null }), true);
});

test('Director timeline clamp & Inspector/Monitor normalization share identical validation bounds', () => {
  assert.equal(computeDynamicMaxTimelineHeight(720, 420, 112), 300);
  assert.equal(computeDynamicMaxTimelineHeight(340, 260, 112), 112);

  const clampedTime = normalizeLayerTimePatch(
    { start: 2, duration: 3, in: 0.5 },
    { start: -1, duration: 0.05, in: -2 },
  );
  assert.equal(clampedTime.start, 0);
  assert.equal(clampedTime.duration, 0.3);
  assert.equal(clampedTime.in, 0);

  const resizedByWh = normalizeLayerTransformPatch(
    { x: 10, y: 20, scaleX: 1, scaleY: 1, rotation: 0, opacity: 1 },
    { width: 1920, height: 1080 },
    { w: 960, h: 10800 },
  );
  assert.equal(resizedByWh.scaleX, 0.5);
  assert.equal(resizedByWh.scaleY, 3);
});
