import assert from 'node:assert/strict';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  cancelTurn,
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

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = path.resolve(TESTS_DIR, '..');
const SRC_ROOT = path.join(WEB_ROOT, 'src');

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
