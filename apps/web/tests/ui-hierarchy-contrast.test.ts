import { t } from '../src/lib/i18n.ts';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { createEmptyTrashSnapshot } from '../src/stages/assets/assetTrashBatch.ts';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(TESTS_DIR, '..');
const SRC_ROOT = path.join(WEB_ROOT, 'src');

import { readWorkbenchSource as readSrc } from './readWorkbenchSource.ts';

type Rgb = readonly [number, number, number];

function parseHexRgb(hex: string): Rgb {
  const clean = hex.replace('#', '').trim();
  assert.equal(clean.length, 6, `Expected 6-digit hex color, got ${hex}`);
  return [
    Number.parseInt(clean.slice(0, 2), 16),
    Number.parseInt(clean.slice(2, 4), 16),
    Number.parseInt(clean.slice(4, 6), 16),
  ];
}

function blendRgbaOver(fg: Rgb, alpha: number, bg: Rgb): Rgb {
  return [
    Math.round(fg[0] * alpha + bg[0] * (1 - alpha)),
    Math.round(fg[1] * alpha + bg[1] * (1 - alpha)),
    Math.round(fg[2] * alpha + bg[2] * (1 - alpha)),
  ];
}

function relativeLuminance(rgb: Rgb): number {
  const [r, g, b] = rgb.map((ch) => {
    const s = ch / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
}

function wcagContrast(colorA: Rgb, colorB: Rgb): number {
  const la = relativeLuminance(colorA);
  const lb = relativeLuminance(colorB);
  const lighter = Math.max(la, lb);
  const darker = Math.min(la, lb);
  return (lighter + 0.05) / (darker + 0.05);
}

function parseTokenMap(tokensCss: string): Map<string, string> {
  const map = new Map<string, string>();
  for (const match of tokensCss.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/gi)) {
    map.set(match[1]!, match[2]!.trim());
  }
  return map;
}

function resolveColorToRgb(expr: string, tokens: Map<string, string>, backdrop: Rgb): Rgb {
  let current = expr.trim();
  for (let depth = 0; depth < 8; depth += 1) {
    const varMatch = current.match(/^var\(\s*(--[a-z0-9-]+)\s*(?:,[^)]+)?\)$/i);
    if (!varMatch) break;
    const next = tokens.get(varMatch[1]!);
    assert.ok(next, `Missing CSS token ${varMatch[1]}`);
    current = next;
  }
  if (/^#[0-9a-f]{6}$/i.test(current)) {
    return parseHexRgb(current);
  }
  const rgbaMatch = current.match(
    /^rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*(?:,\s*([0-9.]+)\s*)?\)$/i,
  );
  if (rgbaMatch) {
    const fg: Rgb = [
      Number.parseInt(rgbaMatch[1]!, 10),
      Number.parseInt(rgbaMatch[2]!, 10),
      Number.parseInt(rgbaMatch[3]!, 10),
    ];
    const alpha = rgbaMatch[4] !== undefined ? Number.parseFloat(rgbaMatch[4]) : 1;
    return alpha < 1 ? blendRgbaOver(fg, alpha, backdrop) : fg;
  }
  assert.fail(`Unsupported color expression in contrast test: ${expr} -> ${current}`);
}

test('timeline clips, borders, and scrubber track achieve >= 3.0:1 WCAG non-text contrast across default, selected, muted, and short states', () => {
  const tokensCss = readSrc('design/tokens.css');
  const directorCss = readSrc('design/video-director.css');
  const canvasCss = readSrc('design/video-canvas.css');
  const timelineTsx = readSrc('studios/video/director/MultiTrackTimeline.tsx');

  const tokens = parseTokenMap(tokensCss);
  // Include alias tokens from video-canvas.css that point to tokens.css variables
  for (const [k, v] of parseTokenMap(canvasCss)) {
    if (!tokens.has(k)) tokens.set(k, v);
  }

  const stageBg = resolveColorToRgb('var(--surface)', tokens, [0, 0, 0]);
  const panelBg = resolveColorToRgb('var(--surface-panel)', tokens, [0, 0, 0]);
  const stripBg = resolveColorToRgb('var(--surface-strip)', tokens, [0, 0, 0]);
  const mutedStripeBg = blendRgbaOver([255, 255, 255], 0.03, stripBg);

  // 1. Scrubber track vs panel background
  const jogTrackMatch = directorCss.match(/\.vw-dir-jog-track\s*\{[^}]*background:\s*([^;]+);/s);
  assert.ok(jogTrackMatch, '.vw-dir-jog-track background must be defined');
  const jogTrackRgb = resolveColorToRgb(jogTrackMatch[1]!, tokens, panelBg);
  const jogContrast = wcagContrast(jogTrackRgb, panelBg);
  assert.ok(
    jogContrast >= 3.0,
    `Scrubber jog track contrast ${jogContrast.toFixed(2)}:1 must be >= 3.0:1 against panel`,
  );

  // 2. Unselected default clip border vs stage & muted track backgrounds
  const defaultBorderMatch = directorCss.match(
    /\.vw-dir-clip\s*\{[^}]*border:\s*1px solid\s*([^;]+);/s,
  );
  assert.ok(defaultBorderMatch, '.vw-dir-clip border must be defined');
  const defaultBorderRgb = resolveColorToRgb(defaultBorderMatch[1]!, tokens, stageBg);
  assert.ok(
    wcagContrast(defaultBorderRgb, stageBg) >= 3.0,
    `Default clip border contrast ${wcagContrast(defaultBorderRgb, stageBg).toFixed(2)}:1 < 3.0:1`,
  );

  // 3. Voice / Audio clip border
  const voiceBorderMatch = directorCss.match(
    /\.vw-dir-clip\.is-voice,\s*\.vw-dir-clip\.is-audio\s*\{[^}]*border-color:\s*([^;]+);/s,
  );
  assert.ok(voiceBorderMatch, 'Voice/audio clip border-color must be defined');
  const voiceBorderRgb = resolveColorToRgb(voiceBorderMatch[1]!, tokens, stageBg);
  assert.ok(
    wcagContrast(voiceBorderRgb, stageBg) >= 3.0,
    `Voice/audio clip border contrast ${wcagContrast(voiceBorderRgb, stageBg).toFixed(2)}:1 < 3.0:1`,
  );

  // 4. Sub-composition clip border
  const subcompBorderMatch = directorCss.match(
    /\.vw-dir-clip\.is-subcomp\s*\{[^}]*border-color:\s*([^;]+);/s,
  );
  assert.ok(subcompBorderMatch, 'Subcomp clip border-color must be defined');
  const subcompBorderRgb = resolveColorToRgb(subcompBorderMatch[1]!, tokens, stageBg);
  assert.ok(
    wcagContrast(subcompBorderRgb, stageBg) >= 3.0,
    `Subcomp clip border contrast ${wcagContrast(subcompBorderRgb, stageBg).toFixed(2)}:1 < 3.0:1`,
  );

  // 5. Muted track / muted clip border against both muted strip and stripe blend
  const mutedBorderMatch = directorCss.match(
    /\.vw-dir-clip\.is-muted,\s*\.vw-dir-track\.is-off\s+\.vw-dir-clip\s*\{[^}]*border-color:\s*([^;]+);/s,
  );
  assert.ok(mutedBorderMatch, 'Muted clip border-color must be defined');
  const mutedBorderRgb = resolveColorToRgb(mutedBorderMatch[1]!, tokens, stripBg);
  for (const bg of [stageBg, stripBg, mutedStripeBg]) {
    const ratio = wcagContrast(mutedBorderRgb, bg);
    assert.ok(ratio >= 3.0, `Muted clip border contrast ${ratio.toFixed(2)}:1 < 3.0:1`);
  }

  // 6. Selected clip border against both normal and muted track surfaces
  const selBorderMatch = directorCss.match(
    /\.vw-dir-clip\.is-sel[^{]*\{[^}]*border:\s*1\.5px solid\s*([^;]+);/s,
  );
  assert.ok(selBorderMatch, 'Selected clip border must be defined');
  const selBorderRgb = resolveColorToRgb(selBorderMatch[1]!, tokens, stageBg);
  for (const bg of [stageBg, stripBg, mutedStripeBg]) {
    const ratio = wcagContrast(selBorderRgb, bg);
    assert.ok(ratio >= 3.0, `Selected clip border contrast ${ratio.toFixed(2)}:1 < 3.0:1`);
  }

  // 7. Short clip state class & trim marker contrast against all clip fills
  assert.match(timelineTsx, /is-muted/);
  assert.match(timelineTsx, /is-short/);
  assert.match(directorCss, /\.vw-dir-clip\.is-short\s*\{[^}]*border-width:\s*1\.5px;/s);

  const trimMatch = directorCss.match(/\.vw-dir-clip-trim::after\s*\{[^}]*background:\s*([^;]+);/s);
  assert.ok(trimMatch, '.vw-dir-clip-trim::after background must be defined');
  const trimRgb = resolveColorToRgb(trimMatch[1]!, tokens, stageBg);
  for (const fillToken of [
    'var(--timeline-clip-bg)',
    'var(--timeline-clip-voice-bg)',
    'var(--timeline-clip-subcomp-bg)',
    'var(--timeline-clip-muted-bg)',
  ]) {
    const fillRgb = resolveColorToRgb(fillToken, tokens, stageBg);
    const ratio = wcagContrast(trimRgb, fillRgb);
    assert.ok(ratio >= 3.0, `Trim marker contrast against ${fillToken} (${ratio.toFixed(2)}:1) < 3.0:1`);
  }
});

test('Composer outer border meets >= 3.0:1 contrast and textarea + queue input have distinct :focus-visible outlines', () => {
  const tokens = parseTokenMap(readSrc('design/tokens.css'));
  const shellCss = readSrc('design/shell.css');
  const baseCss = readSrc('design/base.css');

  const stageBg = resolveColorToRgb('var(--surface)', tokens, [0, 0, 0]);
  const cardBg = resolveColorToRgb('var(--surface-card)', tokens, [0, 0, 0]);

  const composerBorderMatch = shellCss.match(/\.composer\s*\{[^}]*border:\s*1px solid\s*([^;]+);/s);
  assert.ok(composerBorderMatch, '.composer border must be defined');
  const composerBorderRgb = resolveColorToRgb(composerBorderMatch[1]!, tokens, stageBg);
  assert.ok(wcagContrast(composerBorderRgb, stageBg) >= 3.0);
  assert.ok(wcagContrast(composerBorderRgb, cardBg) >= 3.0);

  assert.match(shellCss, /\.composer-queue-add input:focus-visible\s*\{[^}]*outline:\s*1\.5px solid var\(--accent\)/s);
  assert.match(shellCss, /\.composer-input:focus-visible\s*\{[^}]*outline:\s*1\.5px solid var\(--accent\)/s);
  assert.match(baseCss, /\.dk-input:focus-visible,\s*\.dk-textarea:focus-visible\s*\{[^}]*outline:\s*1\.5px solid var\(--accent\)/s);
  assert.match(baseCss, /\.text-input:focus-visible\s*\{[^}]*outline:\s*1\.5px solid var\(--accent\)/s);
});

test('narrow TitleBar uses accessible overflow menu without horizontal scroll strip and Composer send CTA >= 36px', () => {
  const shellCss = readSrc('design/shell.css');
  const titleBarTsx = readSrc('shell/TitleBar.tsx');
  const composerTsx = readSrc('shell/Composer.tsx');

  // No horizontal scroll strip in narrow @media (max-width: 768px) .titlebar
  const mobileBlockMatch = shellCss.match(/@media\s*\(max-width:\s*768px\)\s*\{[\s\S]*?\.titlebar\s*\{([^}]*)\}/);
  assert.ok(mobileBlockMatch, 'expected @media (max-width: 768px) .titlebar rule');
  assert.doesNotMatch(mobileBlockMatch[1]!, /overflow-x:\s*auto/);
  assert.doesNotMatch(mobileBlockMatch[1]!, /scrollbar-width:\s*none/);

  // Accessible overflow menu roles & keyboard navigation
  assert.match(titleBarTsx, /aria-haspopup="menu"/);
  assert.match(titleBarTsx, /role="menu"/);
  assert.match(titleBarTsx, /role="menuitem"/);
  assert.match(titleBarTsx, /ArrowDown/);
  assert.match(titleBarTsx, /ArrowUp/);

  // Composer send CTA >= 36px height + expandable secondary config pills
  assert.match(shellCss, /\.composer-send\s*\{[^}]*height:\s*36px;/s);
  assert.match(composerTsx, /composer-config-toggle/);
  assert.match(composerTsx, /composer-secondary-pills/);
  assert.match(shellCss, /\.composer-secondary-pills\[data-expanded='false'\]/);
});

test('Org switch row focuses on employee -> workspace target and Strategy Hub shows assigned methods with searchable picker', () => {
  const orgTsx = readSrc('stages/org/OrgSwitchDrawer.tsx');
  const strategyTsx = readSrc('stages/strategy/StrategyStage.tsx');

  // Org switch row focuses on employee + workspace target and tucks destructive controls into secondary menu
  assert.match(orgTsx, /org-emp-menu-btn/);
  assert.match(orgTsx, /aria-haspopup="menu"/);
  assert.match(orgTsx, /org-emp-menu/);
  assert.match(orgTsx, /org-emp-target-label/);

  // Strategy Hub shows assigned methods and searchable add picker
  assert.match(strategyTsx, /已关联做法/);
  assert.match(strategyTsx, /添加关联做法/);
  assert.match(strategyTsx, /combo-hub-picker/);

  // Execute exported filterUnassignedMethodsForHub helper
  const compiled = ts.transpileModule(
    strategyTsx.slice(strategyTsx.indexOf('export function filterUnassignedMethodsForHub'), strategyTsx.indexOf('export interface StrategyStageProps')),
    { compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 } },
  );
  const modFactory = new Function(`${compiled.outputText.replace('export function', 'function')} return filterUnassignedMethodsForHub;`);
  const filterFn = modFactory() as <T extends { id: string; title: string; summary?: string; scope?: string }>(
    methods: ReadonlyArray<T>,
    assigned: ReadonlySet<string>,
    query: string,
  ) => T[];

  const methods = [
    { id: 'm1', title: '口播成片工作流', summary: '视频剪辑与配音', scope: 'video' },
    { id: 'm2', title: 'Rust 架构评审', summary: '代码重构与单测', scope: 'code' },
    { id: 'm3', title: '分镜脚本拆解', summary: '导演台前置准备', scope: 'video' },
  ];
  const assigned = new Set(['m1']);
  assert.deepEqual(
    filterFn(methods, assigned, '').map((m) => m.id),
    ['m2', 'm3'],
  );
  assert.deepEqual(
    filterFn(methods, assigned, '分镜').map((m) => m.id),
    ['m3'],
  );
  assert.deepEqual(
    filterFn(methods, assigned, '口播').map((m) => m.id),
    [],
  );
});

test('AssetHub narrow <= 640px renders single-column master/detail with Back navigation and filtered bulk delete lists item names', () => {
  const assetHubTsx = readSrc('stages/assets/AssetHubStage.tsx');
  const stagesCss = readSrc('design/stages.css');

  assert.match(stagesCss, /@media\s*\(max-width:\s*640px\)/);
  assert.match(stagesCss, /\.asset-hub-shell\.has-selection\s+\.asset-hub-grid-scroll\s*\{\s*display:\s*none;/);
  assert.match(stagesCss, /\.asset-hub-shell\.has-selection\s+\.asset-detail-drawer\s*\{[^}]*width:\s*100%;/s);
  assert.match(assetHubTsx, /asset-detail-back/);
  assert.match(assetHubTsx, /copy\('asset.BackToList'\)/);
  assert.equal(t('zh', 'asset.BackToList'), '返回列表');
  assert.match(assetHubTsx, /copy\('asset.DeleteFilteredItems0/);
  assert.match(t('zh', 'asset.DeleteFilteredItems0'), /永久删除筛选结果/);
  assert.match(t('en', 'asset.DeleteFilteredItems0'), /Delete filtered items/);
  assert.match(assetHubTsx, /asset-trash-confirm-list/);

  const filteredSnap = createEmptyTrashSnapshot(
    [
      { id: 'a1', title: '片头纹理 A' },
      { id: 'a2', title: '旁白配音 B' },
    ],
    { isFiltered: true },
  );
  assert.equal(filteredSnap.isFiltered, true);
  assert.equal(filteredSnap.count, 2);
  assert.deepEqual(
    filteredSnap.ids.map((id) => filteredSnap.titlesById[id]),
    ['片头纹理 A', '旁白配音 B'],
  );
});

test('active quota switch and floating editor grip meet 3:1 against their painted surfaces', () => {
  const tokens = parseTokenMap(readSrc('design/tokens.css') + readSrc('design/video-canvas.css'));
  const base = readSrc('design/base.css');
  const editor = readSrc('design/video-editors.css');
  function color(css: string, rule: RegExp) {
    const expression = css.match(rule)?.[1];
    assert.ok(expression);
    return resolveColorToRgb(expression, tokens, [0, 0, 0]);
  }
  const knob = color(base, /\.dk-switch-track\.is-on::after\s*\{[^}]*background: ([^;]+);/);
  const amber = color(base, /\.dk-switch-track\.is-on\s*\{[^}]*background: ([^;]+);/);
  assert.ok(wcagContrast(knob, amber) >= 3);
  const grip = color(editor, /\.vw-floating-editor-resize::after\s*\{[^}]*border-right: 2px solid ([^;]+);/);
  const footer = color(editor, /\.vw-portal-dialog-foot\s*\{[^}]*background: ([^;]+);/);
  const opacity = editor.match(/\.vw-floating-editor-resize\s*\{[^}]*opacity: ([^;]+);/)?.[1] ?? '1';
  assert.ok(wcagContrast(blendRgbaOver(grip, Number(opacity), footer), footer) >= 3);
});
