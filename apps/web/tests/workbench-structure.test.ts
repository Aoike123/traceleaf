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

test('ExternalSeedVideoAdapter & ExternalSeedCodeAdapter load seeds/*.json with all 9 node kinds, composition, and strict voice.rs schema', async () => {
  const [shellSeed, videoCatalog, codeSeed, springSeed, briefSeed] = await Promise.all([
    loadShellTelemetrySeed(),
    loadVideoWorkspacesSeed(),
    loadCodeWorkspacesSeed(),
    loadVideoProjectSeed('spring-launch-60s'),
    loadVideoProjectSeed('ai-brief-main'),
  ]);

  assert.ok(shellSeed.leftRail.topNav.length > 0);
  assert.ok(videoCatalog.projects.length >= 2);
  assert.ok(codeSeed.codeProjects.length >= 2);
  assert.ok(springSeed.canvas.nodes.length >= 9);
  assert.ok(briefSeed.canvas.nodes.length >= 4);

  const videoAdapter = new ExternalSeedVideoAdapter();
  assert.equal(videoAdapter.mode, 'standalone-seed');
  assert.deepEqual(videoAdapter.capabilities, {
    fsCrud: true,
    compositionWrite: true,
    ttsSynthesis: true,
  });

  const videoCtx: StudioSessionCtx = {
    studio_id: 'video',
    workspace_id: 'ws_vid_mv',
    root_path: 'D:\\Output Project\\spring-launch-mv',
    thread_id: 'thr_seed_video',
    role_id: 'video_director',
  };

  const scan = await videoAdapter.scanWorkspace(videoCtx);
  assert.equal(scan.has_canvas, true);
  assert.ok(scan.total_files >= 10);

  const canvas = await videoAdapter.readCanvas(videoCtx);
  const expectedKinds: VideoNodeKind[] = [
    'composition',
    'voice',
    'image',
    'video',
    'audio',
    'md',
    'subtitle',
    'text',
    'file',
  ];
  const presentKinds = new Set(canvas.nodes.map((node) => node.kind));
  for (const kind of expectedKinds) {
    assert.ok(presentKinds.has(kind), `missing video canvas node kind: ${kind}`);
  }

  const rootComp = await videoAdapter.readComposition(videoCtx, canvas.rootComposition);
  assert.equal(rootComp.persistedWritable, true);
  assert.ok(rootComp.doc.tracks.length >= 3);
  assert.ok(rootComp.doc.layers.length >= 5);
  assert.ok(Object.keys(rootComp.doc.sources).length >= 5);

  const subComp = await videoAdapter.readComposition(videoCtx, 'sub/opening-title.composition.json');
  assert.ok(subComp.doc.layers.length >= 2);

  const voicePath = '配音/旁白脚本.voice.json';
  const voiceRead = await videoAdapter.readVoice(videoCtx, voicePath);
  assertStrictVoiceDocSchema(voiceRead.doc);

  const updatedVoice = await videoAdapter.updateVoice(videoCtx, {
    path: voicePath,
    revision: voiceRead.revision,
    patch: {
      title: voiceRead.doc.title,
      voice: voiceRead.doc.voice,
      sentences: voiceRead.doc.sentences.map((s, idx) =>
        idx === 0
          ? { id: s.id, text: `${s.text}（校准）`, voice: s.voice, gapAfter: s.gapAfter }
          : { id: s.id, text: s.text, voice: s.voice, gapAfter: s.gapAfter },
      ),
    },
  });
  assertStrictVoiceDocSchema(updatedVoice.doc);
  assert.equal(updatedVoice.doc.sentences[0]?.state, 'stale');

  const coverMedia = await videoAdapter.resolveMediaUrl(videoCtx, '素材/封面主视觉.svg');
  assert.equal(coverMedia.ok, true);

  const codeAdapter = new ExternalSeedCodeAdapter();
  assert.equal(codeAdapter.mode, 'standalone-seed');
  const codeCatalog = await codeAdapter.loadCatalog();
  assert.ok(codeCatalog.projects.length >= 2);
  assert.ok(Object.keys(codeCatalog.contexts).length >= 3);
  assert.ok(codeCatalog.diffs.length >= 3);

  const codeCtx: StudioSessionCtx = {
    studio_id: 'code',
    workspace_id: 'ws_code_meridian',
    root_path: 'D:\\Code\\Agent\\Meridian',
    thread_id: 'wt-os-pool',
    role_id: 'rust_architect',
  };
  const wtStatus = await codeAdapter.getWorktreeStatus(codeCtx);
  assert.equal(wtStatus.worktree_id, 'wt-os-pool');
  assert.ok(wtStatus.dirty_files > 0);
  const diffs = await codeAdapter.getDiff(codeCtx);
  assert.ok(diffs.length > 0);
  const mergeStatus = await codeAdapter.mergeCheck(codeCtx, 'main');
  assert.equal(mergeStatus.merge_ready, true);
  const shellRes = await codeAdapter.runShell(codeCtx, 'git status');
  assert.equal(shellRes.exit_code, 0);
});

test('TauriVideoStudioAdapter & TauriCodeStudioAdapter construct valid studio_call_tool and cancel_queued_render IPC payloads', async () => {
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];

  await withMockTauriInternals(
    {
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args });
        if (cmd === 'create_thread') {
          const spec = args?.spec as Record<string, unknown>;
          return {
            thread_id: `thr_hydrated_${String(spec.studio_id)}`,
            active_leaf_id: null,
            track: spec.track,
          } as T;
        }
        if (cmd === 'cancel_queued_render') {
          return [{ id: String(args?.id), project_id: 'spring-launch-60s', state: 'cancelled' }] as T;
        }
        if (cmd === 'studio_call_tool') {
          const studioId = String(args?.studioId);
          const ctx = args?.ctx as StudioSessionCtx;
          const call = args?.call as { call_id: string; name: string; arguments: Record<string, unknown> };
          assert.ok(studioId === 'video' || studioId === 'code');
          assert.equal(ctx.studio_id, studioId);
          assert.ok(typeof call.call_id === 'string' && call.call_id.length > 0);

          if (call.name === 'vw_workspace_scan') {
            return {
              ok: true,
              wrote_targets: [],
              workspace_released: false,
              content: [
                {
                  scan: {
                    root_path: ctx.root_path,
                    has_canvas: true,
                    total_files: 2,
                    truncated: false,
                    by_extension: { '.json': 2 },
                    sample_files: ['canvas.json', 'main.composition.json'],
                    state_hash: 'abc123',
                  },
                },
              ],
            } as T;
          }
          if (call.name === 'vw_list_dir') {
            return {
              ok: true,
              wrote_targets: [],
              workspace_released: false,
              content: [
                {
                  total_files: 2,
                  truncated: false,
                  entries: [
                    { path: 'canvas.json', name: 'canvas.json', dir: false, kind: 'text' },
                    {
                      path: 'main.composition.json',
                      name: 'main.composition.json',
                      dir: false,
                      kind: 'composition',
                    },
                  ],
                },
              ],
            } as T;
          }
          if (call.name === 'vw_composition_write') {
            assert.equal(call.arguments.path, 'main.composition.json');
            assert.ok(call.arguments.composition && typeof call.arguments.composition === 'object');
            return {
              ok: true,
              wrote_targets: ['main.composition.json'],
              workspace_released: false,
              content: [{ hash: 'comp_h2' }],
            } as T;
          }
          if (call.name === 'vw_file_ops') {
            const action = String(call.arguments.action);
            if (action === 'delete') {
              return {
                ok: true,
                wrote_targets: [String(call.arguments.path)],
                workspace_released: false,
                content: [{ trash_id: 'trash_01' }],
              } as T;
            }
            return {
              ok: true,
              wrote_targets: [String(call.arguments.path)],
              workspace_released: false,
              content: [{ ok: true, action }],
            } as T;
          }
          if (call.name === 'vw_node_write') {
            return { ok: true, wrote_targets: ['canvas.json'], workspace_released: false, content: [{ hash: 'h_next', mtime: 100 }] } as T;
          }
          if (call.name === 'vw_voice_update') {
            const patch = call.arguments.patch as Record<string, unknown>;
            const allowedPatchKeys = new Set(['title', 'voice', 'sentences']);
            for (const key of Object.keys(patch)) {
              assert.ok(allowedPatchKeys.has(key), `unexpected vw_voice_update patch key: ${key}`);
            }
            return {
              ok: true,
              wrote_targets: [String(call.arguments.path)],
              workspace_released: false,
              content: [
                {
                  revision: 'rev_2',
                  duration: 4.5,
                  document: {
                    version: 1,
                    title: '测试旁白',
                    voice: null,
                    sentences: [{ id: 's_1', text: '测试句', state: 'empty', audio: null }],
                    audio: null,
                    updatedAt: '2026-12-07T00:00:00.000Z',
                  },
                },
              ],
            } as T;
          }
          if (call.name === 'vw_synthesize_voice') {
            return {
              ok: true,
              wrote_targets: [String(call.arguments.path)],
              workspace_released: false,
              content: [
                {
                  synthesized_count: 1,
                  message: '已完成 1 句配音合成',
                  document: {
                    version: 1,
                    title: '测试旁白',
                    voice: null,
                    sentences: [
                      {
                        id: 's_1',
                        text: '测试句',
                        state: 'ready',
                        audio: {
                          file: 'audio/s_1.wav',
                          duration: 1.5,
                          sha256: 'a'.repeat(64),
                        },
                      },
                    ],
                    audio: null,
                    updatedAt: '2026-12-07T00:00:00.000Z',
                  },
                },
              ],
            } as T;
          }
          if (call.name === 'vw_generate_image' || call.name === 'vw_generate_video') {
            return {
              ok: true,
              wrote_targets: [String(call.arguments.output_rel_path)],
              workspace_released: false,
              content: [
                {
                  job_id: `mjob_${call.name}`,
                  output_rel_path: String(call.arguments.output_rel_path),
                  status: 'completed',
                },
              ],
            } as T;
          }
          if (call.name === 'vw_export_render') {
            assert.ok(typeof call.arguments.output_rel_path === 'string' && call.arguments.output_rel_path.length > 0);
            return { ok: true, wrote_targets: [], workspace_released: false, content: [{ ok: true }] } as T;
          }
          if (call.name === 'vw_export_cancel') {
            return { ok: true, wrote_targets: [], workspace_released: false, content: [{ cancelled: true }] } as T;
          }
          if (call.name === 'vw_export_status') {
            return {
              ok: true,
              wrote_targets: [],
              workspace_released: false,
              content: [{ jobs: [], stats: { limit: 2, active: 0, queued: 0, completed: 0 } }],
            } as T;
          }
          if (call.name === 'code_worktree') {
            const action = String(call.arguments.action);
            if (action === 'prepare') {
              return {
                ok: true,
                wrote_targets: [],
                workspace_released: false,
                content: [{ isolation_ref: 'wt-hydrated', branch: 'meridian/wt-hydrated', effective_cwd: ctx.root_path }],
              } as T;
            }
            if (action === 'merge_check') {
              return {
                ok: true,
                wrote_targets: [],
                workspace_released: false,
                content: [{ state: 'clean', target_branch: 'main', conflicts: [] }],
              } as T;
            }
            if (action === 'merge') {
              return {
                ok: true,
                wrote_targets: [],
                workspace_released: false,
                content: [
                  {
                    handle_id: 'code:thr_hydrated_code',
                    source_branch: 'meridian/wt-thr_hydrated_code',
                    target_branch: String(call.arguments.target_branch ?? 'main'),
                    merged_commit: 'abc1234deadbeef',
                    before_commit: '0000000',
                    fast_forward: true,
                  },
                ],
              } as T;
            }
          }
          if (call.name === 'code_diff') {
            return {
              ok: true,
              wrote_targets: [],
              workspace_released: false,
              content: [{ worktree_id: 'wt-hydrated', branch: 'meridian/wt-hydrated', files: [] }],
            } as T;
          }
          if (call.name === 'code_shell') {
            return {
              ok: true,
              wrote_targets: [],
              workspace_released: false,
              content: [{ command: call.arguments.command, code: 0, stdout: 'ok', stderr: '', pty_allocated: false, duration_ms: 5 }],
            } as T;
          }
        }
        throw new Error(`unexpected Tauri IPC command: ${cmd}`);
      },
    },
    async () => {
      const videoAdapter = new TauriVideoStudioAdapter();
      assert.equal(videoAdapter.mode, 'tauri');
      assert.deepEqual(videoAdapter.capabilities, {
        fsCrud: true,
        compositionWrite: true,
        ttsSynthesis: true,
      });

      const videoCtx: StudioSessionCtx = {
        studio_id: 'video',
        workspace_id: 'ws_vid_1',
        root_path: 'D:\\Projects\\vid_1',
        thread_id: 'video-inspection',
        role_id: 'video_director',
      };

      const scan = await videoAdapter.scanWorkspace(videoCtx);
      assert.equal(scan.entries?.length, 2);

      const savedCanvas = await videoAdapter.saveCanvas(videoCtx, {
        version: 1,
        projectId: 'p1',
        title: 't1',
        rootComposition: 'main.composition.json',
        viewport: { x: 0, y: 0, k: 1 },
        nodes: [],
        edges: [],
        groups: [],
        comments: [],
        references: [],
        productSources: {},
        updatedAt: '2026-12-07T00:00:00.000Z',
      });
      assert.equal(savedCanvas.hash, 'h_next');

      const compSave = await videoAdapter.saveComposition(videoCtx, 'main.composition.json', {
        version: 1,
        id: 'c1',
        name: 'main',
        width: 1920,
        height: 1080,
        fps: 30,
        duration: 10,
        sources: {},
        tracks: [],
        layers: [],
      });
      assert.equal(compSave.persisted, true);
      assert.equal(compSave.hash, 'comp_h2');

      await videoAdapter.mutateTree(videoCtx, { op: 'mkdir', path: '素材/新分组' });
      await videoAdapter.mutateTree(videoCtx, { op: 'rename', path: '文稿/旧.md', name: '新.md' });
      await videoAdapter.mutateTree(videoCtx, { op: 'move', from: '文稿/新.md', to: '归档/新.md' });
      await videoAdapter.mutateTree(videoCtx, { op: 'remove', path: '归档/新.md' });
      await videoAdapter.mutateTree(videoCtx, { op: 'restore', path: '归档/新.md' });

      await videoAdapter.updateVoice(videoCtx, {
        path: '配音/旁白.voice.json',
        patch: { title: '测试旁白', voice: null, sentences: [{ id: 's_1', text: '测试句' }] },
      });

      const synth = await videoAdapter.synthesizeVoice(videoCtx, '配音/旁白.voice.json', ['s_1']);
      assert.equal(synth.supported, true);
      assert.equal(synth.doc?.sentences[0]?.state, 'ready');

      const imgRes = await videoAdapter.generateImage(videoCtx, {
        outputRelPath: 'renders/hero.png',
        prompt: 'cyberpunk darkroom console',
      });
      assert.equal(imgRes.status, 'completed');

      const vidRes = await videoAdapter.generateVideo(videoCtx, {
        outputRelPath: 'renders/shot1.mp4',
        prompt: 'camera dolly forward',
      });
      assert.equal(vidRes.status, 'completed');

      await videoAdapter.enqueueExport(videoCtx, {
        deliverableId: 'spring-launch-60s',
        compositionPath: 'main.composition.json',
        outputRelPath: '',
        width: 1920,
        height: 1080,
        fps: 30,
        format: 'mp4',
      });

      const cancelledQueued = await videoAdapter.cancelExport(videoCtx, 'job_q1', 'queued');
      assert.equal(cancelledQueued[0]?.state, 'cancelled');
      await videoAdapter.cancelExport(videoCtx, 'job_r1', 'running');

      const codeAdapter = new TauriCodeStudioAdapter();
      const codeCtx: StudioSessionCtx = {
        studio_id: 'code',
        workspace_id: 'ws_code_1',
        root_path: 'D:\\Code\\Agent\\Meridian',
        thread_id: '',
        role_id: 'rust_architect',
      };
      await codeAdapter.getDiff(codeCtx);
      const merge = await codeAdapter.mergeCheck(codeCtx, 'main');
      assert.equal(merge.merge_ready, true);
      const merged = await codeAdapter.mergeWorktree(codeCtx, 'main');
      assert.equal(merged.target_branch, 'main');
      assert.equal(merged.merged_commit, 'abc1234deadbeef');
      assert.equal(merged.fast_forward, true);
      const shell = await codeAdapter.runShell(codeCtx, 'git status');
      assert.equal(shell.exit_code, 0);
    },
  );

  const videoStudioCalls = calls.filter(
    (c) => c.cmd === 'studio_call_tool' && c.args?.studioId === 'video',
  );
  assert.deepEqual(
    videoStudioCalls.map((c) => (c.args?.call as { name: string }).name),
    [
      'vw_workspace_scan',
      'vw_list_dir',
      'vw_node_write',
      'vw_composition_write',
      'vw_file_ops',
      'vw_file_ops',
      'vw_file_ops',
      'vw_file_ops',
      'vw_file_ops',
      'vw_voice_update',
      'vw_synthesize_voice',
      'vw_generate_image',
      'vw_generate_video',
      'vw_export_render',
      'vw_export_cancel',
      'vw_export_status',
    ],
  );
  const fileOpsActions = videoStudioCalls
    .filter((c) => (c.args?.call as { name: string }).name === 'vw_file_ops')
    .map((c) => (c.args?.call as { arguments: Record<string, unknown> }).arguments);
  assert.deepEqual(
    fileOpsActions.map((a) => a.action),
    ['mkdir', 'rename', 'move', 'delete', 'restore'],
  );
  assert.equal(fileOpsActions[4]?.trash_id, 'trash_01');

  const writeVideoCalls = videoStudioCalls.filter((c) =>
    [
      'vw_node_write',
      'vw_composition_write',
      'vw_file_ops',
      'vw_voice_update',
      'vw_synthesize_voice',
      'vw_generate_image',
      'vw_generate_video',
      'vw_export_render',
      'vw_export_cancel',
    ].includes((c.args?.call as { name: string }).name),
  );
  assert.equal(writeVideoCalls.length, 13);
  assert.ok(
    writeVideoCalls.every(
      (c) => (c.args?.ctx as StudioSessionCtx).thread_id === 'thr_hydrated_video',
    ),
  );

  const cancelQueued = calls.find((c) => c.cmd === 'cancel_queued_render');
  assert.deepEqual(cancelQueued, { cmd: 'cancel_queued_render', args: { id: 'job_q1' } });

  const codeStudioCalls = calls.filter(
    (c) => c.cmd === 'studio_call_tool' && c.args?.studioId === 'code',
  );
  assert.deepEqual(
    codeStudioCalls.map((c) => (c.args?.call as { name: string }).name),
    ['code_worktree', 'code_diff', 'code_worktree', 'code_worktree', 'code_shell'],
  );
  const codeWorktreeActions = codeStudioCalls
    .filter((c) => (c.args?.call as { name: string }).name === 'code_worktree')
    .map((c) => (c.args?.call as { arguments: Record<string, unknown> }).arguments.action);
  assert.deepEqual(codeWorktreeActions, ['prepare', 'merge_check', 'merge']);
  assert.ok(
    codeStudioCalls.every(
      (c) => (c.args?.ctx as StudioSessionCtx).thread_id === 'thr_hydrated_code',
    ),
  );
});

test('bridge/core.ts & thread-actions.ts expose listThreadNodes, switchBranch, registerWorkspace, steerTurn, and cancelTurn IPC helpers', async () => {
  const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];

  await withMockTauriInternals(
    {
      invoke: async <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args });
        if (cmd === 'list_thread_nodes') {
          const threadId = String(args?.threadId);
          return {
            thread: {
              id: threadId,
              workspace_id: 'ws_code_1',
              studio_id: 'code',
              parent_thread_id: null,
              role_id: 'rust_architect',
              title: '分支树线程',
              active_leaf_id: 'n_2',
              track: {
                track: 'native',
                pool_id: 'pool_api_sticky',
                model: 'gpt-5.4',
                reasoning_effort: 'high',
              },
              ext_session_id: null,
              isolation_ref: null,
              status: 'idle',
              archived: false,
              created_at_ms: 1000,
              updated_at_ms: 2000,
            },
            nodes: [
              {
                id: 'n_1',
                thread_id: threadId,
                parent_node_id: null,
                turn_seq: 1,
                kind: 'message',
                payload_json: JSON.stringify({ role: 'user', text: '检查 worktree 状态' }),
                created_at_ms: 1000,
              },
              {
                id: 'n_2',
                thread_id: threadId,
                parent_node_id: 'n_1',
                turn_seq: 1,
                kind: 'message',
                payload_json: JSON.stringify({ role: 'assistant', text: '已完成检查' }),
                created_at_ms: 1500,
              },
            ],
            branch_leaves: ['n_2'],
          } as T;
        }
        if (cmd === 'switch_branch') {
          return {
            id: String(args?.threadId),
            workspace_id: 'ws_code_1',
            studio_id: 'code',
            parent_thread_id: null,
            role_id: 'rust_architect',
            title: '分支树线程',
            active_leaf_id: String(args?.leafNodeId),
            track: {
              track: 'native',
              pool_id: 'pool_api_sticky',
              model: 'gpt-5.4',
              reasoning_effort: 'high',
            },
            ext_session_id: null,
            isolation_ref: null,
            status: 'idle',
            archived: false,
            created_at_ms: 1000,
            updated_at_ms: 3000,
          } as T;
        }
        if (cmd === 'register_workspace') {
          return {
            id: 'ws_reg_1',
            studio_id: String(args?.studioId),
            root_path: String(args?.rootPath),
            display_name: String(args?.displayName ?? 'workspace'),
            fingerprint: 'fp_1',
            created_at_ms: 1000,
            last_opened_ms: 1000,
          } as T;
        }
        if (cmd === 'steer_turn' || cmd === 'cancel_turn') {
          return undefined as T;
        }
        throw new Error(`unexpected IPC command: ${cmd}`);
      },
    },
    async () => {
      const history = await listThreadNodes('thr_1');
      assert.equal(history.nodes.length, 2);
      const viaAction = await fetchThreadHistory('thr_1');
      const parsed = historyViewToTurnMessages(viaAction);
      assert.equal(parsed.activeMessages.length, 2);
      assert.deepEqual(parsed.branchLeaves, ['n_2']);

      const switched = await switchBranch('thr_1', 'n_1');
      assert.equal(switched.active_leaf_id, 'n_1');
      await switchThreadBranch('thr_1', 'n_2');

      const reg1 = await registerWorkspace('video', 'D:\\Output\\demo', 'Demo Video');
      assert.equal(reg1.id, 'ws_reg_1');
      const reg2 = await registerStudioWorkspace('code', 'D:\\Code\\demo');
      assert.equal(reg2.studio_id, 'code');

      await steerTurn('thr_1', '继续检查边缘情况');
      await steerStudioTurn('thr_1', { source: 'user', text: '补充单测' });
      await cancelTurn('thr_1');
      await cancelStudioTurn('thr_1');
    },
  );

  assert.deepEqual(
    calls.map((c) => c.cmd),
    [
      'list_thread_nodes',
      'list_thread_nodes',
      'switch_branch',
      'switch_branch',
      'register_workspace',
      'register_workspace',
      'steer_turn',
      'steer_turn',
      'cancel_turn',
      'cancel_turn',
    ],
  );
  assert.deepEqual(calls[4], {
    cmd: 'register_workspace',
    args: { studioId: 'video', rootPath: 'D:\\Output\\demo', displayName: 'Demo Video' },
  });
  assert.deepEqual(calls[5], {
    cmd: 'register_workspace',
    args: { studioId: 'code', rootPath: 'D:\\Code\\demo', displayName: null },
  });
  assert.deepEqual(calls[6], {
    cmd: 'steer_turn',
    args: { threadId: 'thr_1', message: { source: 'user', text: '继续检查边缘情况' } },
  });
  assert.deepEqual(calls[8], { cmd: 'cancel_turn', args: { threadId: 'thr_1' } });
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

test('workspace isolation: resolveCodeWorkspaceId and selectScopedThread prevent cross-workspace bleed', () => {
  const codeProjects = [
    {
      id: 'ws_repo_alpha',
      label: 'Alpha',
      count: 1,
      defaultExpanded: true,
      workspaceId: 'ws_repo_alpha',
      rootPath: 'D:\\Code\\alpha',
      worktrees: [{ id: 'wt-alpha', label: 'alpha', space: 'code' as const, status: 'idle' as const, stat: 'ready' }],
    },
    {
      id: 'ws_repo_beta',
      label: 'Beta',
      count: 1,
      defaultExpanded: true,
      workspaceId: 'ws_repo_beta',
      rootPath: 'D:\\Code\\beta',
      worktrees: [{ id: 'wt-beta', label: 'beta', space: 'code' as const, status: 'idle' as const, stat: 'ready' }],
    },
  ];
  const tauriWorkspaces = [
    { id: 'ws_repo_alpha', studio_id: 'code', root_path: 'D:\\Code\\alpha', display_name: 'Alpha', fingerprint: null, created_at_ms: 1, last_opened_ms: 1 },
    { id: 'ws_repo_beta', studio_id: 'code', root_path: 'D:\\Code\\beta', display_name: 'Beta', fingerprint: null, created_at_ms: 1, last_opened_ms: 1 },
  ];

  assert.equal(
    resolveCodeWorkspaceId({ worktreeLabel: 'wt-beta', codeProjects, tauriWorkspaces }),
    'ws_repo_beta',
  );
  // Unknown worktree across two code workspaces must return undefined instead of defaulting to first workspace.
  assert.equal(
    resolveCodeWorkspaceId({ worktreeLabel: 'wt-unknown', codeProjects, tauriWorkspaces }),
    undefined,
  );

  const threads = [
    { id: 'thr_alpha', studio_id: 'code', workspace_id: 'ws_repo_alpha', archived: false, isolation_ref: 'wt-alpha' },
    { id: 'thr_beta', studio_id: 'code', workspace_id: 'ws_repo_beta', archived: false, isolation_ref: 'wt-beta-other' },
  ];
  assert.equal(
    selectScopedThread(threads, {
      studioId: 'code',
      workspaceId: 'ws_repo_beta',
      preferredThreadId: 'thr_alpha',
      isolationRef: 'wt-beta',
      strictWorkspace: true,
    }),
    null,
  );
  assert.equal(
    selectScopedThread(threads, {
      studioId: 'code',
      workspaceId: 'ws_repo_beta',
      isolationRef: 'wt-beta-other',
      strictWorkspace: true,
    })?.id,
    'thr_beta',
  );
});

test('turn reconciliation & telemetry isolation: idempotent ACK merge, terminal immutability, unknown studio_id preserved', () => {
  const acked = reconcileTurnAckMessages(
    {
      thr_1: [
        {
          id: 'turn_t1',
          threadId: 'thr_1',
          turnId: 't1',
          nodeId: 't1',
          role: 'assistant',
          text: 'delta-first',
          workedSteps: [],
          streaming: false,
          status: 'completed',
          createdAtMs: 100,
        },
      ],
    },
    {
      threadId: 'thr_1',
      turnId: 't1',
      userNodeId: 'node_u_1',
      userText: '请检查构图',
      trackLabel: 'Track A · NativeLoop (gpt-5.4)',
      nowMs: 90,
    },
  );
  assert.equal(acked.thr_1.filter((m) => m.role === 'assistant').length, 1);
  assert.equal(acked.thr_1.filter((m) => m.role === 'user').length, 1);

  const lateStart = reconcileTurnMessage(acked, 'thr_1', 't1', 'Track A', (m) => ({
    ...m,
    streaming: true,
    status: 'streaming',
  }));
  assert.equal(lateStart.thr_1[0].status, 'completed');
  assert.equal(lateStart.thr_1[0].streaming, false);

  const mergedBg = mergeScopedTelemetryOverview(
    {
      llm_call_count: 2,
      media_job_count: 1,
      total_input_tokens: 100,
      total_cache_read_tokens: 20,
      total_cache_write_tokens: 0,
      total_output_tokens: 50,
      total_reasoning_tokens: 10,
      total_llm_cost_usd: 0.05,
      total_media_cost_usd: 0.01,
      total_cost_usd: 0.06,
      ambiguous_media_jobs: 0,
      session_thread_id: 'thr_active',
      session_input_tokens: 100,
      session_output_tokens: 50,
      session_cost_usd: 0.05,
      quota_cycles: [],
    },
    {
      llm_call_count: 4,
      media_job_count: 2,
      total_input_tokens: 500,
      total_cache_read_tokens: 40,
      total_cache_write_tokens: 0,
      total_output_tokens: 220,
      total_reasoning_tokens: 30,
      total_llm_cost_usd: 0.25,
      total_media_cost_usd: 0.02,
      total_cost_usd: 0.27,
      ambiguous_media_jobs: 1,
      session_thread_id: 'thr_background',
      session_input_tokens: 400,
      session_output_tokens: 170,
      session_cost_usd: 0.2,
      quota_cycles: [],
    },
    'thr_active',
  );
  assert.equal(mergedBg?.session_thread_id, 'thr_active');
  assert.equal(mergedBg?.session_cost_usd, 0.05);
  assert.equal(mergedBg?.total_cost_usd, 0.27);
  assert.equal(mergedBg?.ambiguous_media_jobs, 1);

  const extThread = toThreadRecord({
    id: 'thr_audio',
    workspace_id: 'ws_audio',
    studio_id: 'audio_studio',
    parent_thread_id: null,
    role_id: 'sound_designer',
    title: 'Audio Studio',
    active_leaf_id: null,
    track: { track: 'native', pool_id: 'pool_api_sticky', model: 'gpt-5.4', reasoning_effort: 'medium' },
    ext_session_id: null,
    isolation_ref: null,
    status: 'idle',
    archived: false,
    created_at_ms: 1000,
    updated_at_ms: 1000,
  });
  assert.equal(extThread.studio_id, 'audio_studio');

  const updatedRoutes = upsertRoleRoute(
    [
      { role_id: 'reviewer', studio_id: 'code', primary_pool_id: 'pool_a', fallback_pool_ids: [] },
      { role_id: 'reviewer', studio_id: 'video', primary_pool_id: 'pool_b', fallback_pool_ids: [] },
    ],
    { role_id: 'reviewer', studio_id: 'code', primary_pool_id: 'pool_c', fallback_pool_ids: [] },
  );
  assert.equal(updatedRoutes.find((r) => r.studio_id === 'code')?.primary_pool_id, 'pool_c');
  assert.equal(updatedRoutes.find((r) => r.studio_id === 'video')?.primary_pool_id, 'pool_b');
});

test('bridge error decoding & TauriVideoStudioAdapter.enqueueExport forwards render parameters', async () => {
  assert.equal(
    formatBridgeError(new KernelCommandError('Resource locked', 'ERR_LEASE_CONFLICT')),
    '[ERR_LEASE_CONFLICT] Resource locked',
  );
  assert.equal(
    formatBridgeError({ code: 'ERR_ROUTE_INVALID', message: 'Pool missing' }),
    '[ERR_ROUTE_INVALID] Pool missing',
  );
  assert.equal(
    formatBridgeError(JSON.stringify({ code: 'ERR_EXPORT_FAILED', message: 'Codec missing' })),
    '[ERR_EXPORT_FAILED] Codec missing',
  );

  const calls: Array<{ cmd: string; args: Record<string, unknown> | undefined }> = [];
  const adapter = new TauriVideoStudioAdapter();
  const ctx: StudioSessionCtx = {
    studio_id: 'video',
    workspace_id: 'ws_vid_1',
    root_path: 'D:\\Video\\demo',
    thread_id: 'thr_vid_1',
    role_id: 'video_director',
  };

  await withMockTauriInternals(
    {
      invoke: async <T>(cmd: string, args?: Record<string, unknown>) => {
        calls.push({ cmd, args });
        if (cmd === 'studio_call_tool') {
          return {
            ok: true,
            content: [{ job_id: 'job_1', status: 'queued' }],
            wrote_targets: [],
            workspace_released: true,
          } as T;
        }
        throw new Error(`unexpected command: ${cmd}`);
      },
    },
    async () => {
      await adapter.enqueueExport(ctx, {
        compositionPath: 'main.composition.json',
        deliverableId: 'deliv_4k',
        outputRelPath: 'exports/demo-4k.webm',
        width: 3840,
        height: 2160,
        fps: 60,
        format: 'webm',
      });
    },
  );

  assert.equal(calls.length, 1);
  assert.equal(calls[0].cmd, 'studio_call_tool');
  const toolCall = calls[0].args?.call as { name: string; arguments: Record<string, unknown> };
  assert.equal(toolCall.name, 'vw_export_render');
  assert.equal(toolCall.arguments.width, 3840);
  assert.equal(toolCall.arguments.height, 2160);
  assert.equal(toolCall.arguments.fps, 60);
  assert.equal(toolCall.arguments.format, 'webm');
  assert.equal(toolCall.arguments.output_rel_path, 'exports/demo-4k.webm');
});

test('interrupted turn status stays terminal across history hydration and live reconciliation', () => {
  const parsed = historyViewToTurnMessages({
    thread: {
      id: 'thr_int',
      workspace_id: 'ws_1',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      title: 'Interrupted Turn',
      active_leaf_id: 'n_int',
      track: { track: 'native', pool_id: 'pool_api_sticky', model: 'gpt-5.4', reasoning_effort: 'high' },
      ext_session_id: null,
      isolation_ref: 'wt-1',
      status: 'idle',
      archived: false,
      created_at_ms: 1000,
      updated_at_ms: 2000,
    },
    nodes: [
      {
        id: 'n_int',
        thread_id: 'thr_int',
        parent_node_id: null,
        turn_seq: 1,
        kind: 'message',
        payload_json: JSON.stringify({
          role: 'assistant',
          turn_id: 'turn_int',
          text: 'turn interrupted by process restart',
          status: 'interrupted',
        }),
        created_at_ms: 2000,
      },
    ],
    branch_leaves: ['n_int'],
  });

  assert.equal(parsed.activeMessages.length, 1);
  assert.equal(parsed.activeMessages[0].status, 'interrupted');

  const afterLateStart = reconcileTurnMessage(
    { thr_int: parsed.activeMessages },
    'thr_int',
    'turn_int',
    'Track A',
    (m) => ({ ...m, streaming: true, status: 'streaming' }),
  );
  assert.equal(afterLateStart.thr_int[0].status, 'interrupted');
  assert.equal(afterLateStart.thr_int[0].streaming, false);

  const kernelCtxRaw = fs.readFileSync(
    path.join(SRC_ROOT, 'app', 'contexts', 'KernelSessionContext.tsx'),
    'utf8',
  );
  assert.equal(kernelCtxRaw.includes('setOperationsRevision: () =>'), false);
  const routingPanelRaw = fs.readFileSync(
    path.join(SRC_ROOT, 'stages', 'strategy', 'RoleRoutingPanel.tsx'),
    'utf8',
  );
  assert.equal(routingPanelRaw.includes('./StrategyStage.tsx'), false);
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
