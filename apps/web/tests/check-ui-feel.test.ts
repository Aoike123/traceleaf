import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { lintUiFeelContent, runCheckUiFeel } from '../scripts/check-ui-feel.mjs';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(TESTS_DIR, '..');
const SCRIPT_PATH = path.join(WEB_ROOT, 'scripts', 'check-ui-feel.mjs');
const SRC_ROOT = path.join(WEB_ROOT, 'src');

interface NegativeFixture {
  name: string;
  relPath: string;
  content: string;
  expectMatch: RegExp;
}

const NEGATIVE_BYPASS_FIXTURES: NegativeFixture[] = [
  {
    name: 'telemetry blue outside the telemetry sheet',
    relPath: 'design/tokens.css',
    content: ':root { --misplaced: #4c8df6; }',
    expectMatch: /hardcoded hex.*outside design\/telemetry.css/,
  },
  {
    name: 'non-composited border color',
    relPath: 'design/border.css',
    content: '.card { transition: border-color 100ms ease; }',
    expectMatch: /non-composited transition 'border-color'/,
  },
  {
    name: 'layout write in a named animation frame helper',
    relPath: 'stage/resize.ts',
    content: "function resize() { el.style['width'] = '40px'; } window.requestAnimationFrame(() => resize());",
    expectMatch: /animation frame layout write \(width\)/,
  },
  {
    name: 'animation frame React state feeds JSX dimensions',
    relPath: 'stage/panel.tsx',
    content: `function Panel() {
      const [frame, update] = useState(null);
      requestAnimationFrame(() => update(pending.current));
      return <section style={{ height: frame?.height, width: frame?.width }} />;
    }`,
    expectMatch: /animation frame layout write/,
  },
  {
    name: 'removed stack mentioned in a source comment',
    relPath: 'app/comment.ts',
    content: '// external-seeds',
    expectMatch: /forbidden preview stack/,
  },
  {
    name: 'removed path with a non-code extension',
    relPath: 'lib/seeds/catalog.json',
    content: '{}',
    expectMatch: /forbidden preview stack/,
  },
  {
    name: 'shorthand border transition bypass',
    relPath: 'design/bad-border-shorthand.css',
    content: '.card { transition: border 150ms ease; }',
    expectMatch: /forbidden non-composited transition 'border'|forbidden layout transition 'border'/,
  },
  {
    name: 'non-composited background-color transition',
    relPath: 'design/bad-bg-color.css',
    content: '.track { transition: background-color 150ms ease; }',
    expectMatch: /forbidden non-composited transition 'background-color'/,
  },
  {
    name: 'non-composited box-shadow transition',
    relPath: 'design/bad-box-shadow.css',
    content: '.panel { transition: box-shadow 180ms ease; }',
    expectMatch: /forbidden non-composited transition 'box-shadow'/,
  },
  {
    name: 'multi-value CSS variable expanding transition list with block-size',
    relPath: 'design/bad-multival-var.css',
    content: `
      :root { --panel-tr: opacity 150ms ease, block-size 150ms ease; }
      .panel { transition: var(--panel-tr); }
    `,
    expectMatch: /multi-value CSS variable expansion|forbidden layout transition 'block-size'/,
  },
  {
    name: 'multi-value CSS variable placed in timing position smuggles block-size',
    relPath: 'design/bad-timing-var-smuggle.css',
    content: `
      :root { --sneaky-timing: 150ms ease, block-size 150ms ease; }
      .panel { transition: opacity var(--sneaky-timing); }
    `,
    expectMatch: /multi-value CSS variable expansion|forbidden layout transition 'block-size'/,
  },
  {
    name: 'registered @property animated variable in @keyframes driving width',
    relPath: 'design/bad-at-property-kf.css',
    content: `
      @property --card-w {
        syntax: '<length>';
        inherits: false;
        initial-value: 100px;
      }
      @keyframes expand-card {
        from { --card-w: 100px; }
        to { --card-w: 240px; }
      }
      .card { width: var(--card-w); animation: expand-card 200ms ease; }
    `,
    expectMatch: /forbidden animated @property variable '--card-w' in @keyframes/,
  },
  {
    name: 'registered @property animated variable in transition',
    relPath: 'design/bad-at-property-tr.css',
    content: `
      @property --panel-h {
        syntax: '<length>';
        inherits: false;
        initial-value: 0px;
      }
      .panel { height: var(--panel-h); transition: --panel-h 180ms ease; }
    `,
    expectMatch: /registered @property variable '--panel-h'/,
  },
  {
    name: 'quoted TSX style key transition smuggling width',
    relPath: 'shell/BadQuotedTransition.tsx',
    content: `export const Bad = () => <div style={{ 'transition': 'width 150ms ease' }} />;`,
    expectMatch: /forbidden layout transition 'width'/,
  },
  {
    name: 'quoted TSX style key transition-property smuggling block-size',
    relPath: 'shell/BadQuotedProp.tsx',
    content: `export const Bad = () => <div style={{ 'transition-property': 'block-size' }} />;`,
    expectMatch: /forbidden inline transitionProperty \(block-size\)/,
  },
  {
    name: 'quoted TSX style key width paired with transition',
    relPath: 'shell/BadQuotedWidthKey.tsx',
    content: `export const Bad = ({ w }: { w: string }) => <div style={{ 'width': w, transition: 'opacity 150ms ease' }} />;`,
    expectMatch: /quoted layout style key 'width'/,
  },
  {
    name: 'element.style.setProperty with transition layout width',
    relPath: 'shell/badSetPropertyTransition.ts',
    content: `export function apply(el: HTMLElement) { el.style.setProperty('transition', 'width 180ms ease'); }`,
    expectMatch: /forbidden layout transition 'width'/,
  },
  {
    name: 'element.style.setProperty with layout property width',
    relPath: 'shell/badSetPropertyWidth.ts',
    content: `export function apply(el: HTMLElement) { el.style.setProperty('width', '220px'); }`,
    expectMatch: /forbidden non-composited style\.setProperty\('width'\)/,
  },
  {
    name: 'element.style.setProperty with custom property style recalc',
    relPath: 'shell/badSetPropertyVar.ts',
    content: `export function apply(el: HTMLElement, d: number) { el.style.setProperty('--swipe-amount', \`\${d}px\`); }`,
    expectMatch: /forbidden style\.setProperty\('--swipe-amount'\)/,
  },
  {
    name: 'WAAPI array keyframes animating width',
    relPath: 'shell/badWaapiArray.ts',
    content: `export function run(el: HTMLElement) { el.animate([{ width: '0px' }, { width: '160px' }], { duration: 180 }); }`,
    expectMatch: /forbidden non-composited WAAPI keyframe property 'width'/,
  },
  {
    name: 'WAAPI quoted keyframe animating min-inline-size',
    relPath: 'shell/badWaapiQuoted.ts',
    content: `export function run(el: HTMLElement) { el.animate([{ 'min-inline-size': '0px' }, { 'min-inline-size': '120px' }], 180); }`,
    expectMatch: /forbidden non-composited WAAPI keyframe property 'min-inline-size'/,
  },
  {
    name: 'WAAPI property-indexed keyframes animating height',
    relPath: 'shell/badWaapiIndexed.ts',
    content: `export function run(el: HTMLElement) { el.animate({ height: ['0px', '120px'], opacity: [0, 1] }, 180); }`,
    expectMatch: /forbidden non-composited WAAPI keyframe property 'height'/,
  },
  {
    name: 'WAAPI KeyframeEffect animating left',
    relPath: 'shell/badKeyframeEffect.ts',
    content: `export function run(el: HTMLElement) { return new KeyframeEffect(el, [{ left: '0px' }, { left: '40px' }], 180); }`,
    expectMatch: /forbidden non-composited WAAPI keyframe property 'left'/,
  },
];

test('check-ui-feel negative fixture suite rejects every bypass snippet via lintUiFeelContent and CLI exit code', () => {
  const tempBase = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-ui-feel-neg-'));
  try {
    for (let idx = 0; idx < NEGATIVE_BYPASS_FIXTURES.length; idx += 1) {
      const fixture = NEGATIVE_BYPASS_FIXTURES[idx]!;
      const directViolations = lintUiFeelContent({
        relPath: fixture.relPath,
        content: fixture.content,
      });
      assert.ok(
        directViolations.length > 0,
        `Expected direct lint violation for "${fixture.name}", got 0`,
      );
      assert.ok(
        directViolations.some((v) => fixture.expectMatch.test(v)),
        `Expected violation matching ${fixture.expectMatch} for "${fixture.name}", got: ${JSON.stringify(directViolations)}`,
      );

      const caseDir = path.join(tempBase, `case-${idx}`);
      const targetFile = path.join(caseDir, fixture.relPath);
      fs.mkdirSync(path.dirname(targetFile), { recursive: true });
      fs.writeFileSync(targetFile, fixture.content, 'utf8');

      const proc = spawnSync(process.execPath, [SCRIPT_PATH, caseDir], {
        cwd: WEB_ROOT,
        encoding: 'utf8',
      });
      assert.notEqual(
        proc.status,
        0,
        `Expected check-ui-feel CLI to exit non-zero for "${fixture.name}", stdout=${proc.stdout} stderr=${proc.stderr}`,
      );
      assert.match(
        proc.stderr,
        fixture.expectMatch,
        `Expected CLI stderr matching ${fixture.expectMatch} for "${fixture.name}", got: ${proc.stderr}`,
      );
    }

    // Positive control fixture must pass CLI with exit 0
    const cleanDir = path.join(tempBase, 'case-clean');
    fs.mkdirSync(path.join(cleanDir, 'design'), { recursive: true });
    fs.mkdirSync(path.join(cleanDir, 'shell'), { recursive: true });
    fs.writeFileSync(
      path.join(cleanDir, 'design', 'ok.css'),
      `
        .card { transition: opacity 150ms ease, transform 150ms ease; }
        @keyframes fade-in { from { opacity: 0; transform: translateY(4px); } to { opacity: 1; transform: none; } }
      `,
      'utf8',
    );
    fs.writeFileSync(
      path.join(cleanDir, 'shell', 'Ok.tsx'),
      `
        export function Ok({ el }: { el: HTMLElement }) {
          el.animate([{ opacity: 0, transform: 'scale(0.96)' }, { opacity: 1, transform: 'none' }], 160);
          return <div style={{ 'transition': 'opacity 150ms ease, transform 150ms ease' }} />;
        }
      `,
      'utf8',
    );
    const cleanProc = spawnSync(process.execPath, [SCRIPT_PATH, cleanDir], {
      cwd: WEB_ROOT,
      encoding: 'utf8',
    });
    assert.equal(
      cleanProc.status,
      0,
      `Expected clean fixture to exit 0, got ${cleanProc.status}: ${cleanProc.stderr}`,
    );
  } finally {
    fs.rmSync(tempBase, { recursive: true, force: true });
  }
});

test('check-ui-feel passes on real apps/web/src with exit code 0', () => {
  assert.deepEqual(runCheckUiFeel(SRC_ROOT), []);
  const proc = spawnSync(process.execPath, [SCRIPT_PATH], {
    cwd: WEB_ROOT,
    encoding: 'utf8',
  });
  assert.equal(proc.status, 0, `Expected real repo check-ui-feel exit 0, got ${proc.status}: ${proc.stderr}`);
});
