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
