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
