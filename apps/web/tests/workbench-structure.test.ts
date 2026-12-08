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
import {
  mergeScopedTelemetryOverview,
  reconcileTurnAckMessages,
  reconcileTurnMessage,
  toThreadRecord,
} from '../src/app/useTauriKernelSync.ts';
import {
  resolveCodeWorkspaceId,
  selectScopedThread,
  upsertRoleRoute,
} from '../src/app/useWorkbenchActions.ts';
import type { SpaceId, StudioSessionCtx } from '../src/contracts/os.ts';
import type { VideoNodeKind, VoiceDocument } from '../src/contracts/video-studio.ts';
import {
  loadCodeWorkspacesSeed,
  loadShellTelemetrySeed,
  loadVideoProjectSeed,
  loadVideoWorkspacesSeed,
} from '../src/lib/external-seeds.ts';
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
import {
  cancelTurn,
  formatBridgeError,
  KernelCommandError,
  listThreadNodes,
  registerWorkspace,
  steerTurn,
  switchBranch,
} from '../src/lib/bridge.ts';
import {
  cancelStudioTurn,
  fetchThreadHistory,
  historyViewToTurnMessages,
  registerStudioWorkspace,
  steerStudioTurn,
  switchThreadBranch,
} from '../src/lib/thread-actions.ts';
import {
  ExternalSeedCodeAdapter,
  TauriCodeStudioAdapter,
} from '../src/studios/code/ports/codeStudioPort.ts';
import {
  ExternalSeedVideoAdapter,
  TauriVideoStudioAdapter,
} from '../src/studios/video/ports/videoStudioPort.ts';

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

function withMockTauriInternals<T>(
  internals: NonNullable<Window['__TAURI_INTERNALS__']>,
  fn: () => Promise<T> | T,
): Promise<T> | T {
  const globalObj = globalThis as unknown as { window?: Window };
  const hadWindow = Object.prototype.hasOwnProperty.call(globalObj, 'window');
  const prevWindow = globalObj.window;
  globalObj.window = { __TAURI_INTERNALS__: internals } as Window;

  const restore = () => {
    if (hadWindow) {
      globalObj.window = prevWindow;
    } else {
      delete globalObj.window;
    }
  };

  try {
    const result = fn();
    if (result && typeof (result as Promise<T>).then === 'function') {
      return (result as Promise<T>).finally(restore);
    }
    restore();
    return result;
  } catch (err) {
    restore();
    throw err;
  }
}

function assertStrictVoiceDocSchema(doc: VoiceDocument): void {
  const allowedTopKeys = new Set(['version', 'title', 'voice', 'sentences', 'audio', 'updatedAt']);
  for (const key of Object.keys(doc)) {
    assert.ok(allowedTopKeys.has(key), `unexpected top-level voice key: ${key}`);
  }
  assert.equal(doc.version, 1);
  assert.equal(typeof doc.title, 'string');
  assert.ok(doc.voice === null || /^m_[0-9a-f]{32}$/.test(doc.voice), 'invalid voice timbre id');
  assert.ok(!Number.isNaN(Date.parse(doc.updatedAt)), 'updatedAt must be valid ISO date');
  assert.ok(Array.isArray(doc.sentences) && doc.sentences.length > 0);

  const allowedSentenceKeys = new Set([
    'id',
    'text',
    'voice',
    'gapAfter',
    'state',
    'error',
    'audio',
    'recognized',
    'diff',
    'words',
  ]);
  const allowedAudioKeys = new Set(['file', 'duration', 'sha256', 'sampleRate']);

  for (const sentence of doc.sentences) {
    for (const key of Object.keys(sentence)) {
      assert.ok(allowedSentenceKeys.has(key), `unexpected sentence key: ${key}`);
    }
    assert.ok(typeof sentence.id === 'string' && sentence.id.length > 0);
    assert.equal(typeof sentence.text, 'string');
    assert.ok(['empty', 'ready', 'stale', 'failed'].includes(sentence.state));
    if (sentence.voice !== undefined) {
      assert.match(sentence.voice, /^m_[0-9a-f]{32}$/);
    }
    if (sentence.gapAfter !== undefined) {
      assert.ok(sentence.gapAfter >= 0 && sentence.gapAfter <= 60);
    }
    if (sentence.audio) {
      for (const aKey of Object.keys(sentence.audio)) {
        assert.ok(allowedAudioKeys.has(aKey), `unexpected audio key: ${aKey}`);
      }
      assert.match(sentence.audio.sha256, /^[0-9a-f]{64}$/);
      assert.ok(sentence.audio.duration > 0);
    }
  }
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

  // Zero runtime imports of preview-data or workspace-fixtures in runtime UI folders
  const runtimeDirs = ['app', 'shell', 'stages', 'studios'];
  const fixtureImportRe = /\bfrom\s+['"][^'"]*(?:preview-data|workspace-fixtures)[^'"]*['"]|import\(\s*['"][^'"]*(?:preview-data|workspace-fixtures)[^'"]*['"]\s*\)/;
  for (const dirName of runtimeDirs) {
    const dirFiles = walkFiles(path.join(SRC_ROOT, dirName), (f) => /\.(ts|tsx)$/.test(f));
    for (const file of dirFiles) {
      const rel = path.relative(SRC_ROOT, file).replace(/\\/g, '/');
      const content = fs.readFileSync(file, 'utf8');
      assert.equal(
        fixtureImportRe.test(content),
        false,
        `runtime file ${rel} must not import preview-data or workspace-fixtures`,
      );
    }
  }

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

test('extensible StudioDescriptorRegistry: 3rd studio (research) registers dynamically, preserves method scope, and excludes legacy ceo inbox threads', async () => {
  const {
    getStudioDescriptor,
    listStudioDescriptors,
    registerStudioDescriptor,
  } = await import('../src/app/studioDescriptorRegistry.ts');
  const { isLegacySystemInboxThread } = await import('../src/app/hooks/threadStreamingReducer.ts');
  const { buildScopeOptions, scopeLabel } = await import('../src/stages/workshop/methodFields.ts');
  const { collectAmbiguousMediaAlerts } = await import('../src/studios/video/components/ambiguousAlerts.ts');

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
