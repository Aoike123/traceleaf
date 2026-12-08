import { execFileSync } from 'node:child_process';
import { mockKernel } from './mock-kernel.ts';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  CONFIG_NAV_SPACES,
  LEFT_PLUGIN_STACK,
  LIBRARY_NAV_SPACES,
  SPACE_REGISTRY,
  STUDIO_NAV_SPACES,
  UTILITY_NAV_SPACES,
} from '../src/app/spaces.ts';
import type { SpaceId } from '../src/contracts/os.ts';
import {
  humanizeEffort,
  humanizeNodeKind,
  humanizePoolId,
  humanizeRoleId,
  humanizeSandbox,
  humanizeTier,
} from '../src/lib/humanize.ts';
import { t, TRANSLATIONS, type TranslationKey } from '../src/lib/i18n.ts';
import * as bridgeExports from '../src/lib/bridge.ts';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(TESTS_DIR, '..');
const SRC_ROOT = path.join(WEB_ROOT, 'src');

function walkFiles(dir: string, predicate?: (fullPath: string) => boolean): string[] {
  const results: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const fullPath = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...walkFiles(fullPath, predicate));
    } else if (!predicate || predicate(fullPath)) {
      results.push(fullPath);
    }
  }
  return results;
}

test('SPACE_REGISTRY and LEFT_PLUGIN_STACK cover studios, plugins, and complete metadata without legacy ceo', () => {
  const expected: SpaceId[] = [
    'video',
    'code',
    'assets',
    'workshop',
    'strategy',
    'engines',
    'settings',
  ];
  assert.deepEqual(Object.keys(SPACE_REGISTRY).sort(), [...expected].sort());
  assert.deepEqual([...STUDIO_NAV_SPACES], ['code', 'video']);
  assert.deepEqual(
    LEFT_PLUGIN_STACK.map((p) => p.id),
    ['org', 'assets', 'combo_hub', 'engines', 'settings'],
  );
  assert.deepEqual([...LIBRARY_NAV_SPACES], ['assets', 'workshop']);
  assert.deepEqual([...CONFIG_NAV_SPACES], ['strategy', 'engines', 'settings']);
  assert.deepEqual([...UTILITY_NAV_SPACES], ['strategy', 'engines', 'settings']);

  for (const id of expected) {
    const meta = SPACE_REGISTRY[id];
    assert.equal(meta.id, id);
    assert.ok(meta.crumbRootZh.length > 0 && meta.crumbRootEn.length > 0);
    assert.ok(meta.crumbCurrentZh.length > 0 && meta.crumbCurrentEn.length > 0);
    assert.ok(meta.keywords.length > 0);
    assert.ok(t('zh', meta.navKey).length > 0);
    assert.ok(t('en', meta.navKey).length > 0);
  }
});

test('i18n dictionary keeps strict key parity between zh and en locales', () => {
  const zhKeys = Object.keys(TRANSLATIONS.zh).sort();
  const enKeys = Object.keys(TRANSLATIONS.en).sort();
  assert.deepEqual(zhKeys, enKeys);

  for (const key of zhKeys as TranslationKey[]) {
    assert.ok(t('zh', key).trim().length > 0, `empty zh value for ${key}`);
    assert.ok(t('en', key).trim().length > 0, `empty en value for ${key}`);
  }
});

test('humanize helpers translate internal identifiers into plain Chinese labels', () => {
  assert.equal(humanizePoolId('pool_api_sticky'), '主力对话引擎池');
  assert.equal(humanizeTier('balanced'), '均衡档');
  assert.equal(humanizeSandbox('read-only'), '仅查看');
  assert.equal(humanizeSandbox('workspace-write'), '可修改文件');
  assert.equal(humanizeRoleId('video_director'), '视频导演');
  assert.equal(humanizeNodeKind('composition'), '最终成片');
  assert.equal(humanizeEffort('High'), '深度');
  assert.equal(humanizeEffort('high'), '深度');
  assert.equal(humanizeEffort('xhigh'), '超高');
});

test('repo hygiene: deleted vendored/shim files, zero symlinks, zero forbidden tokens/imports, and explicit relative extensions', () => {
  const deletedTargets = [
    ...['lib/workspace-fixtures.ts', 'lib/workspace-fixtures', 'lib/preview-data.ts', 'lib/preview-data',
      'lib/seeds', 'lib/external-seeds.ts', 'studios/video/ports/previewVideoPort.ts']
      .map((target) => path.join(SRC_ROOT, target)),
    path.join(SRC_ROOT, 'studios', 'video-workbench'),
    path.join(SRC_ROOT, 'studios', 'video', 'meridian-vw-transport.ts'),
    path.join(SRC_ROOT, 'studios', 'video', 'meridian-chat-source.ts'),
    path.join(SRC_ROOT, 'studios', 'video', 'register-builtin-packs.ts'),
    path.join(SRC_ROOT, 'studios', 'video', 'VideoLibraryAndMethodPanes.tsx'),
  ];
  for (const target of deletedTargets) {
    assert.equal(fs.existsSync(target), false, `obsolete file/dir must be deleted: ${target}`);
  }

  // Zero symlinks / reparse points in apps/web (excluding node_modules)
  const symlinks: string[] = [];
  function scanSymlinks(dir: string): void {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (entry.name === 'node_modules') continue;
      const fullPath = path.join(dir, entry.name);
      const stat = fs.lstatSync(fullPath);
      if (stat.isSymbolicLink()) {
        symlinks.push(fullPath);
      } else if (entry.isDirectory()) {
        scanSymlinks(fullPath);
      }
    }
  }
  scanSymlinks(WEB_ROOT);
  assert.deepEqual(symlinks, [], 'symlinks are forbidden in apps/web');

  // Verify package.json has zero @deepseek-ai or remotion dependencies
  const pkgRaw = fs.readFileSync(path.join(WEB_ROOT, 'package.json'), 'utf8');
  assert.equal(pkgRaw.includes('@deepseek-ai/'), false);
  assert.equal(/remotion/i.test(pkgRaw), false);

  const lightDarkToken = 'light-' + 'dark(';
  const lightThemeAttr = '[data-theme=' + '"light"]';
  const lightSchemeAttr = '[data-color-scheme=' + '"light"]';

  const allSrcFiles = walkFiles(SRC_ROOT);
  for (const file of allSrcFiles) {
    const rel = path.relative(SRC_ROOT, file).replace(/\\/g, '/');
    const content = fs.readFileSync(file, 'utf8');

    const removedStack = /preview-data|workspace-fixtures|external-seeds|previewVideoPort|ExternalSeedCodeAdapter|ExternalSeedVideoAdapter|getPreviewSession|getPreviewKernelState|configurePreviewSimulation|resetPreviewSimulation|lib[\\/]seeds[\\/]/i;
    assert.doesNotMatch(rel, removedStack);
    assert.doesNotMatch(content, removedStack, rel);

    assert.equal(content.includes('@deepseek-ai/'), false, `${rel} must not reference @deepseek-ai/`);
    assert.equal(content.includes('/vw-api/'), false, `${rel} must not reference /vw-api/`);
    assert.equal(content.includes(lightDarkToken), false, `${rel} must not use ${lightDarkToken}`);
    assert.equal(content.includes(lightThemeAttr), false, `${rel} must not define ${lightThemeAttr}`);
    assert.equal(content.includes(lightSchemeAttr), false, `${rel} must not define ${lightSchemeAttr}`);
    assert.equal(content.includes('remotion'), false, `${rel} must not reference remotion`);
    if (rel !== 'lib/bridge/video.ts') {
      assert.equal(/remotion/i.test(content), false, `${rel} must not reference remotion`);
    }
    if (!rel.startsWith('lib/bridge/')) {
      assert.equal(
        /\binvokeKernel\b/.test(content),
        false,
        `${rel} must not reference invokeKernel outside lib/bridge/`,
      );
      assert.equal(
        /\b__TAURI_INTERNALS__\b/.test(content),
        false,
        `${rel} must not reference __TAURI_INTERNALS__ outside lib/bridge/`,
      );
    }
  }

  assert.equal(
    'invokeKernel' in bridgeExports,
    false,
    'lib/bridge.ts must not export raw invokeKernel outside lib/bridge/',
  );
  const bridgeIndexRaw = fs.readFileSync(path.join(SRC_ROOT, 'lib', 'bridge', 'index.ts'), 'utf8');
  assert.equal(
    /\binvokeKernel\b/.test(bridgeIndexRaw),
    false,
    'lib/bridge/index.ts must not export invokeKernel',
  );

  // Explicit .ts/.tsx/.css/.json extensions on all relative imports in apps/web/src/
  const tsFiles = walkFiles(SRC_ROOT, (f) => /\.(ts|tsx)$/.test(f));
  const staticImportRe = /(?:import|export)\s+(?:type\s+)?(?:[^'";]*?\s+from\s+)?['"](\.\.?\/[^'"]+)['"]/g;
  const dynamicImportRe = /import\(\s*['"](\.\.?\/[^'"]+)['"]\s*\)/g;
  for (const file of tsFiles) {
    const rel = path.relative(SRC_ROOT, file).replace(/\\/g, '/');
    const content = fs.readFileSync(file, 'utf8');

    for (const match of content.matchAll(staticImportRe)) {
      const spec = match[1];
      assert.match(spec, /\.(ts|tsx|css|json)$/, `${rel} has relative import missing extension: ${spec}`);
    }
    for (const match of content.matchAll(dynamicImportRe)) {
      const spec = match[1];
      assert.match(spec, /\.(ts|tsx|css|json)$/, `${rel} has dynamic import missing extension: ${spec}`);
    }
  }
});

test('extensible StudioDescriptorRegistry: 3rd studio (research) registers dynamically, preserves method scope, and excludes legacy ceo inbox threads', async (t) => {
  const {
    getStudioDescriptor,
    listStudioDescriptors,
    registerStudioDescriptor,
  } = await import('../src/app/studioDescriptorRegistry.ts');
  const { isLegacySystemInboxThread } = await import('../src/app/hooks/threadStreamingReducer.ts');
  const { buildScopeOptions, scopeLabel } = await import('../src/stages/workshop/methodFields.ts');
  const { collectAmbiguousMediaAlerts } = await import('../src/studios/video/components/ambiguousAlerts.ts');

  mockKernel(t, (command, args) => {
    if (command === 'upsert_department') return { id: 'dept', ...args.request as object };
    if (command === 'upsert_employee') return { id: 'emp', ...args.request as object };
    assert.ok(command === 'delete_employee' || command === 'delete_department');
  });
  const unregister = registerStudioDescriptor({
    id: 'research',
    labelZh: '深度调研室',
    labelEn: 'Research Studio',
    crumbRootZh: '深度调研',
    crumbRootEn: 'Research',
    defaultRoleId: 'researcher',
    renderCenterStage: () => null,
  });

  try {
    const desc = getStudioDescriptor('research');
    assert.ok(desc);
    assert.equal(desc.labelZh, '深度调研室');
    assert.ok(listStudioDescriptors().some((d) => d.id === 'research'));

    const dept = await bridgeExports.upsertDepartment({ name: '调研部' });
    const emp = await bridgeExports.upsertEmployee({
      department_id: dept.id,
      name: '行业研究员',
      role_id: 'researcher',
      view_kind: 'research',
    });
    assert.equal(emp.view_kind, 'research');

    const scopeOpts = buildScopeOptions(
      [
        {
          id: 'research',
          label: 'Research Studio',
          icon: 'search',
          concurrency_mode: 'resource_lease',
          cost_unit_label: null,
          capabilities: {
            supports_canvas: false,
            supports_timeline: false,
            supports_worktree: false,
            supports_media_drivers: false,
            supports_tts: false,
            supports_browser_session: true,
            default_role_id: 'researcher',
            label_zh: '深度调研室',
          },
        },
      ],
      listStudioDescriptors(),
    );
    assert.ok(scopeOpts.some((o) => o.value === 'research' && o.label === '深度调研室'));
    assert.equal(scopeLabel('research'), 'research');

    // Legacy synthetic 'ceo' / 'os-pool:media-inbox:' threads are excluded while thread_id === null alerts surface
    assert.equal(isLegacySystemInboxThread({ id: 'os-pool:media-inbox:ws_1', role_id: 'ceo' }), true);
    assert.equal(isLegacySystemInboxThread({ id: 'thr_1', role_id: 'researcher' }), false);

    const nullThreadAlerts = collectAmbiguousMediaAlerts({
      workspaceId: 'ws_vid_1',
      pendingItems: [
        {
          id: 'attn_ws_null',
          studio_id: 'video',
          workspace_id: 'ws_vid_1',
          thread_id: null,
          kind: 'ambiguous_alert',
          priority: 100,
          summary: '工作区未归属线程的媒体扣费待核实',
          payload_json: { job_id: 'job_null_1', pack: 'generation' },
          status: 'pending',
          created_at_ms: 1000,
        },
      ],
    });
    assert.equal(nullThreadAlerts.length, 1);
    assert.equal(nullThreadAlerts[0]!.attentionId, 'attn_ws_null');

    await bridgeExports.deleteEmployee(emp.id);
    await bridgeExports.deleteDepartment(dept.id);
  } finally {
    unregister();
  }
});

test('tracked source modules fit the constitutional 1,000-line ceiling', () => {
  // Temporary exceptions for the remaining C4-2/C4-3 splits. Remove in C4-3.
  const repo = path.resolve(WEB_ROOT, '../..');
  const pending = new Set([
    'apps/web/src/studios/video/director/MultiTrackTimeline.tsx',
    'apps/web/src/studios/video/canvas/useCanvasGestures.ts',
    'apps/web/scripts/check-ui-feel.mjs',
    'apps/web/src/design/telemetry.css',
    'apps/web/src/design/video-canvas.css',
  ]);
  const files = execFileSync('git', ['ls-files', '--cached', '--others', '--exclude-standard', '-z'],
    { cwd: repo, encoding: 'utf8' }).split('\0');
  const violations = [];
  for (const file of files) {
    // Generated dependency lockfiles and binary assets are not source modules.
    if (!file || file === 'Cargo.lock' || file === 'package-lock.json' || pending.has(file)) continue;
    const data = fs.readFileSync(path.join(repo, file));
    if (data.includes(0)) continue;
    const contents = data.toString('utf8');
    const lines = contents.replace(/\n$/, '').split('\n').length;
    if (lines > 1000) violations.push({ file, lines });
  }
  assert.deepEqual(violations, []);
});
