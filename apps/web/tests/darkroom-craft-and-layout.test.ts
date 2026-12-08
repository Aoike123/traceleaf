import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { resolveViewportSidebarYield } from '../src/app/spaces.ts';
import { summarizeComposerQueue } from '../src/shell/composerMeta.ts';
import {
  DARKROOM_PORTAL_ROOT_ID,
  deduplicateWorkspaceActivity,
  getOrCreateDarkroomPortalRoot,
} from '../src/shell/shellTelemetryHelpers.ts';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(TESTS_DIR, '..');
const SRC_ROOT = path.join(WEB_ROOT, 'src');

function readSrc(relPath: string): string {
  return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

function relativeLuminance(hex: string): number {
  const clean = hex.replace('#', '');
  const [r, g, b] = [0, 2, 4].map((offset) => {
    const srgb = Number.parseInt(clean.slice(offset, offset + 2), 16) / 255;
    return srgb <= 0.03928 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function wcagContrast(hexA: string, hexB: string): number {
  const la = relativeLuminance(hexA);
  const lb = relativeLuminance(hexB);
  const lighter = Math.max(la, lb);
  const darker = Math.min(la, lb);
  return (lighter + 0.05) / (darker + 0.05);
}

test('control border token achieves >= 3.0:1 WCAG contrast on darkroom surfaces and wires into form controls', () => {
  const tokensCss = readSrc('design/tokens.css');
  const borderMatch = tokensCss.match(/--border-control:\s*(#[0-9a-fA-F]{6})\s*;/);
  assert.ok(borderMatch, '--border-control hex token must be defined in tokens.css');
  const borderHex = borderMatch[1];

  const surfaceTokens = [
    '--surface',
    '--surface-left',
    '--surface-panel',
    '--surface-strip',
    '--surface-card',
  ];
  const darkroomBackgrounds = new Set(['#121417', '#16191F', '#181B20']);
  for (const tokenName of surfaceTokens) {
    const m = tokensCss.match(new RegExp(`${tokenName}:\\s*(#[0-9a-fA-F]{6})\\s*;`));
    assert.ok(m, `missing surface token ${tokenName}`);
    darkroomBackgrounds.add(m[1]);
  }

  for (const bg of darkroomBackgrounds) {
    const ratio = wcagContrast(borderHex, bg);
    assert.ok(
      ratio >= 3.0,
      `expected --border-control (${borderHex}) contrast >= 3.0:1 vs ${bg}, got ${ratio.toFixed(2)}:1`,
    );
  }

  assert.match(tokensCss, /--line-subtle:\s*var\(--line-soft\)\s*;/);

  const baseCss = readSrc('design/base.css');
  assert.match(baseCss, /\.dk-input,\s*\.dk-textarea\s*\{[^}]*border:\s*1px solid var\(--border-control\)/s);
  assert.match(baseCss, /\.text-input\s*\{[^}]*border:\s*1px solid var\(--border-control\)/s);

  const stagesCss = readSrc('design/stages.css');
  assert.match(stagesCss, /\.dk-select-btn\s*\{[^}]*border:\s*1px solid var\(--border-control\)/s);
  assert.match(stagesCss, /\.inline-form input\s*\{[^}]*border:\s*1px solid var\(--border-control\)/s);

  const videoCanvasCss = readSrc('design/video-canvas.css');
  assert.match(videoCanvasCss, /--vw-control-bd:\s*var\(--border-control\)\s*;/);

  const orgDrawerTsx = readSrc('stages/org/OrgSwitchDrawer.tsx');
  assert.match(orgDrawerTsx, /className="text-input"/);
});

test('darkroom portal helper reuses a single .vw-overlay-root container and drawers/modals mount into it', () => {
  const appended: Array<{ id: string; classList: Set<string>; className: string }> = [];
  const createFakeDoc = () => {
    const byId = new Map<string, { id: string; className: string; classList: Set<string> }>();
    const doc = {
      body: {
        appendChild(el: { id: string; className: string; classList: Set<string> }) {
          if (el.className) {
            for (const cls of el.className.split(/\s+/).filter(Boolean)) {
              el.classList.add(cls);
            }
          }
          byId.set(el.id, el);
          appended.push(el);
          return el;
        },
      },
      getElementById(id: string) {
        return byId.get(id) ?? null;
      },
      createElement() {
        const classList = new Set<string>();
        let classNameValue = '';
        return {
          id: '',
          get className() {
            return classNameValue;
          },
          set className(val: string) {
            classNameValue = val;
            classList.clear();
            for (const cls of val.split(/\s+/).filter(Boolean)) classList.add(cls);
          },
          classList: {
            contains: (cls: string) => classList.has(cls),
            add: (cls: string) => {
              classList.add(cls);
              classNameValue = Array.from(classList).join(' ');
            },
            has: (cls: string) => classList.has(cls),
          },
        };
      },
    };
    return doc as unknown as Document;
  };

  const fakeDoc = createFakeDoc();
  const first = getOrCreateDarkroomPortalRoot(fakeDoc);
  const second = getOrCreateDarkroomPortalRoot(fakeDoc);
  assert.ok(first);
  assert.equal(first, second);
  assert.equal(first.id, DARKROOM_PORTAL_ROOT_ID);
  assert.ok(first.classList.contains('vw-overlay-root'));
  assert.equal(appended.length, 1);

  const pendingDrawer = readSrc('shell/PendingAttentionDrawer.tsx');
  assert.match(pendingDrawer, /getOrCreateDarkroomPortalRoot\(/);
  assert.doesNotMatch(pendingDrawer, /createPortal\([\s\S]*,\s*document\.body\s*,?\s*\)/);

  const assetHub = readSrc('stages/assets/AssetHubStage.tsx');
  assert.match(assetHub, /getOrCreateDarkroomPortalRoot\(/);
  assert.doesNotMatch(assetHub, /createPortal\([\s\S]*,\s*document\.body\s*,?\s*\)/);

  const composer = readSrc('shell/Composer.tsx');
  assert.match(composer, /getOrCreateDarkroomPortalRoot\(/);
  assert.doesNotMatch(composer, /createPortal\([\s\S]*,\s*document\.body\s*,?\s*\)/);

  const shellCss = readSrc('design/shell.css');
  const videoEditorsCss = readSrc('design/video-editors.css');
  assert.match(shellCss, /\.vw-overlay-root\s*\{[^}]*--bg-panel:\s*var\(--surface-panel\)/s);
  assert.match(videoEditorsCss, /\.vw-modal\s*\{[^}]*background:\s*var\(--vw-panel\)/s);
});

test('narrow viewport sidebar auto-yield preserves >= 240px at 320px and >= 420px at 800px', () => {
  const narrow320 = resolveViewportSidebarYield({ viewportWidth: 320 });
  assert.equal(narrow320.yieldLeft, true);
  assert.equal(narrow320.yieldRight, true);
  assert.ok(narrow320.centerWidth >= 240, `320px center width ${narrow320.centerWidth} < 240`);

  const mobile390 = resolveViewportSidebarYield({ viewportWidth: 390 });
  assert.equal(mobile390.yieldLeft, true);
  assert.equal(mobile390.yieldRight, true);
  assert.ok(mobile390.centerWidth >= 300);

  const mid800 = resolveViewportSidebarYield({ viewportWidth: 800 });
  assert.equal(mid800.yieldRight, true);
  assert.equal(mid800.yieldLeft, false);
  assert.ok(mid800.centerWidth >= 420, `800px center width ${mid800.centerWidth} < 420`);

  const desktop1280 = resolveViewportSidebarYield({ viewportWidth: 1280 });
  assert.equal(desktop1280.yieldLeft, false);
  assert.equal(desktop1280.yieldRight, false);
  assert.ok(desktop1280.centerWidth >= 420);

  const shellCss = readSrc('design/shell.css');
  assert.match(shellCss, /@media\s*\(max-width:\s*1040px\)/);
  assert.match(shellCss, /minmax\(420px,\s*1fr\)/);
  assert.match(shellCss, /minmax\(240px,\s*1fr\)/);
  assert.match(shellCss, /\.left-slot-scroll\s*\{[^}]*overflow-x:\s*hidden/s);
  assert.match(shellCss, /\.left-rail\.is-rail-compact\s+\.nav-badge\s*\{[^}]*position:\s*absolute/s);
});

test('Composer queue collapses multi-item lists to head + next + total count and keeps legible badges', () => {
  const empty = summarizeComposerQueue([], false);
  assert.equal(empty.totalCount, 0);
  assert.equal(empty.isCollapsible, false);
  assert.equal(empty.hiddenCount, 0);
  assert.equal(empty.visibleItems.length, 0);

  const twoItems = summarizeComposerQueue(['first', 'second'], false);
  assert.equal(twoItems.totalCount, 2);
  assert.equal(twoItems.isCollapsible, false);
  assert.equal(twoItems.hiddenCount, 0);
  assert.deepEqual(
    twoItems.visibleItems.map((entry) => entry.item),
    ['first', 'second'],
  );

  const fiveCollapsed = summarizeComposerQueue(['q1', 'q2', 'q3', 'q4', 'q5'], false);
  assert.equal(fiveCollapsed.totalCount, 5);
  assert.equal(fiveCollapsed.isCollapsible, true);
  assert.equal(fiveCollapsed.expanded, false);
  assert.equal(fiveCollapsed.hiddenCount, 3);
  assert.deepEqual(
    fiveCollapsed.visibleItems.map((entry) => [entry.index, entry.item]),
    [
      [0, 'q1'],
      [1, 'q2'],
    ],
  );

  const fiveExpanded = summarizeComposerQueue(['q1', 'q2', 'q3', 'q4', 'q5'], true);
  assert.equal(fiveExpanded.expanded, true);
  assert.equal(fiveExpanded.hiddenCount, 0);
  assert.equal(fiveExpanded.visibleItems.length, 5);

  const shellCss = readSrc('design/shell.css');
  assert.match(shellCss, /\.composer-queue-list\.is-expanded\s*\{[^}]*max-height:\s*168px;[^}]*overflow-y:\s*auto/s);
  assert.match(shellCss, /\.composer-source-badge,\s*\.composer-pending-badge\s*\{[^}]*font-size:\s*var\(--fs-micro\)/s);
});

test('TitleBar workspace activity strictly scopes by activeWorkspaceId and keeps empty trigger visible', () => {
  const scoped = deduplicateWorkspaceActivity({
    activeWorkspaceId: 'ws-alpha',
    threadWorkspaceById: new Map([
      ['th-alpha-1', 'ws-alpha'],
      ['th-beta-1', 'ws-beta'],
      ['th-beta-2', 'ws-beta'],
    ]),
    summary: {
      workspaceId: 'ws-alpha',
      filesCount: 2,
      activeTaskIds: ['th-alpha-1'],
      items: [
        { id: 'task:th-alpha-1', category: 'task', title: 'Alpha 主线程', workspaceId: 'ws-alpha' },
        { id: 'task:th-beta-1', category: 'task', title: 'Beta 不相关任务', workspaceId: 'ws-beta' },
        { id: 'diff:src/main.ts', category: 'review', title: 'src/main.ts', workspaceId: 'ws-alpha' },
      ],
    },
    runningTasks: [
      { id: 'th-alpha-1', title: 'Alpha 主线程', subtitle: '运行中' },
      { id: 'th-beta-1', title: 'Beta 不相关任务', subtitle: '运行中' },
    ],
    runningTaskIds: ['th-alpha-1', 'th-beta-1', 'th-beta-2'],
  });

  assert.deepEqual(scoped.activeTaskIds, ['th-alpha-1']);
  assert.equal(scoped.taskCount, 1);
  assert.equal(scoped.crossWorkspaceTaskCount, 2);
  assert.deepEqual(
    scoped.items.map((item) => item.id),
    ['task:th-alpha-1', 'diff:src/main.ts'],
  );

  const emptyScoped = deduplicateWorkspaceActivity({
    activeWorkspaceId: 'ws-empty',
    threadWorkspaceById: new Map([['th-beta-1', 'ws-beta']]),
    summary: null,
    runningTasks: [{ id: 'th-beta-1', title: 'Beta 任务', subtitle: '运行中' }],
    runningTaskIds: ['th-beta-1'],
  });
  assert.equal(emptyScoped.taskCount, 0);
  assert.equal(emptyScoped.hasContent, false);
  assert.equal(emptyScoped.items.length, 0);
  assert.equal(emptyScoped.crossWorkspaceTaskCount, 1);

  const popoversTsx = readSrc('shell/TitleBarPopovers.tsx');
  assert.match(popoversTsx, /activeWorkspaceId:\s*(?:wb|session)\.activeWorkspaceId/);
  assert.doesNotMatch(popoversTsx, /if\s*\(\s*!activity\.hasContent\s*&&/);
});
