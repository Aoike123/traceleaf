import assert from 'node:assert/strict';
import test from 'node:test';
import { lintUiFeelContent } from '../scripts/check-ui-feel.mjs';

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

test('check-ui-feel AST allows GPU-composited opacity/transform/border-color transitions and transform/opacity @keyframes', () => {
  const cleanCss = `
    .card {
      transition:
        opacity var(--dur-out) var(--ease),
        transform var(--dur-in) var(--ease),
        border-color 130ms ease;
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
