import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ackQueueHeadDispatch,
  approveVideoPhaseGateAction,
  buildCodeSessionCtx,
  dispatchStudioTurnAction,
  enqueueThreadQueueItem,
  failQueueHeadDispatch,
  findMatchingPhaseGateAttention,
  getNextAutoDispatchItem,
  markQueueHeadDispatching,
  migrateThreadQueueScope,
  resolveAssistantFocus,
  resolveAtomicJumpBinding,
  selectScopedThread,
  steerTurnAction,
  type TurnQueueMap,
} from '../src/app/hooks/threadStreamingReducer.ts';
import { createThreadMessagesStore } from '../src/app/contexts/threadMessagesStore.ts';
import type { ThreadRecord } from '../src/contracts/os.ts';
import type { VideoCanvasDocument, VideoFocusSelection } from '../src/contracts/video-studio.ts';
import {
  buildAmbiguousResolutionPayload,
  filterScopedPendingAttentions,
  mapAttentionToApprovalCards,
} from '../src/lib/bridge/attention-cards.ts';
import {
  configurePreviewSimulation,
  createThread,
  resetPreviewSimulation,
  resolveEffectiveBridgeInfo,
  sendTurn,
} from '../src/lib/bridge/core.ts';
import { getQuickJumpShortcutLabel, t } from '../src/lib/i18n.ts';
import { resolveRetryDispatch } from '../src/shell/composerMeta.ts';
import {
  createEmptyTrashSnapshot,
  executeLockedBatchTrashDelete,
} from '../src/stages/assets/assetTrashBatch.ts';
import {
  pushCompositionHistory,
  redoCompositionHistory,
  undoCompositionHistory,
  type CompositionHistoryMap,
} from '../src/studios/video/director/timelineHistory.ts';
import {
  configurePreviewVideoPort,
  ExternalSeedVideoAdapter,
  resetPreviewVideoPort,
} from '../src/studios/video/ports/previewVideoPort.ts';
import {
  canvasDocumentReducer,
  INITIAL_CANVAS_STATE,
} from '../src/studios/video/state/useCanvasDocumentActions.ts';
import { reloadSingleConflictedSlot } from '../src/studios/video/state/useVideoWorkspace.ts';
import { compositionSaveSlot, type WorkspaceSaves } from '../src/studios/video/state/workspaceSaveQueue.ts';
import {
  createEmptyComposition,
  DEFAULT_ASPECT_STORAGE_KEY,
  DEFAULT_FPS_STORAGE_KEY,
  readVideoCreationDefaults,
  resolveVideoAspectDimensions,
} from '../src/studios/video/ports/videoPortShared.ts';

function withMockTauriInvoke<T>(
  invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>,
  fn: () => Promise<T>,
): Promise<T> {
  const prevWindow = (globalThis as { window?: unknown }).window;
  (globalThis as { window?: unknown }).window = {
    __TAURI_INTERNALS__: { invoke },
  };
  return fn().finally(() => {
    if (prevWindow === undefined) {
      delete (globalThis as { window?: unknown }).window;
    } else {
      (globalThis as { window?: unknown }).window = prevWindow;
    }
  });
}

test('C-P0-01: per-thread FIFO queue is isolated, manual send never pops queue, and head stays on failure until ACK', async () => {
  let queues: TurnQueueMap = {};
  queues = enqueueThreadQueueItem(queues, 'thr_a', 'queued A1', 'q_a1');
  queues = enqueueThreadQueueItem(queues, 'thr_a', 'queued A2', 'q_a2');
  queues = enqueueThreadQueueItem(queues, 'thr_b', 'queued B1', 'q_b1');

  assert.equal(queues.thr_a?.length, 2);
  assert.equal(queues.thr_b?.length, 1);

  // Manual send dispatches ONLY typed input and never pops queued items
  const sentCmds: string[] = [];
  let threads: ThreadRecord[] = [
    {
      id: 'thr_a',
      workspace_id: 'ws_1',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      title: 'Thread A',
      active_leaf_id: null,
      track: { track: 'adaptive', pool_chain: ['p1'], model: null, reasoning_effort: null },
      ext_session_id: null,
      isolation_ref: 'wt-1',
      status: 'idle',
      archived: false,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
  ];
  const dispatchedOk = await withMockTauriInvoke(
    async (cmd, args) => {
      sentCmds.push(`${cmd}:${String((args?.input as { text?: string } | undefined)?.text ?? '')}`);
      return {
        thread_id: 'thr_a',
        turn_id: 'turn_manual',
        user_node_id: 'node_manual',
        turn_seq: 1,
        event: {
          type: 'turn_started',
          thread_id: 'thr_a',
          turn_id: 'turn_manual',
          parent_node_id: null,
          track: threads[0]!.track,
        },
      };
    },
    () =>
      dispatchStudioTurnAction(
        {
          bridge: { kernelConnected: true, mode: 'tauri' },
          endpoints: [],
          roleRoutes: [],
          comboHubs: [],
          threads,
          threadNodes: [],
          tauriWorkspaces: [
            {
              id: 'ws_1',
              studio_id: 'code',
              root_path: 'D:\\Repo',
              display_name: 'Repo',
              fingerprint: null,
              created_at_ms: 1,
              last_opened_ms: 1,
            },
          ],
          tauriThreadsRef: { current: threads },
          activeThreadIdRef: { current: 'thr_a' },
          activeVideoProjectId: '',
          activeVideoProjectIdRef: { current: '' },
          model: 'gpt-5.4',
          effort: 'high',
          worktree: 'wt-1',
          setActiveThreadId: () => {},
          setThreads: (u) => {
            threads = u(threads);
          },
          setThreadNodes: () => {},
          setMessagesByThread: () => {},
          setTauriThreads: () => {},
          setTauriTelemetry: () => {},
          pushMessage: () => {},
        },
        {
          target: 'code',
          studioId: 'code',
          roleId: 'rust_architect',
          title: 'Thread A',
          text: 'manual typed message',
          focusJson: {},
          workspaceId: 'ws_1',
          isolationRef: 'wt-1',
        },
      ),
  );

  assert.equal(dispatchedOk, true);
  assert.deepEqual(
    sentCmds.filter((c) => c.startsWith('send_turn:')),
    ['send_turn:manual typed message'],
  );
  // Manual send must leave thr_a FIFO queue untouched!
  assert.deepEqual(
    queues.thr_a?.map((q) => q.text),
    ['queued A1', 'queued A2'],
  );

  // While running, auto-dispatch returns null; once idle, returns head
  assert.equal(getNextAutoDispatchItem(queues.thr_a, true), null);
  const head = getNextAutoDispatchItem(queues.thr_a, false);
  assert.equal(head?.id, 'q_a1');

  // Dispatch failure keeps head at index 0 with error
  queues = markQueueHeadDispatching(queues, 'thr_a', 'q_a1');
  queues = failQueueHeadDispatch(queues, 'thr_a', 'q_a1', 'kernel timeout');
  assert.equal(queues.thr_a?.[0]?.id, 'q_a1');
  assert.equal(queues.thr_a?.[0]?.status, 'failed');
  assert.equal(queues.thr_a?.[0]?.error, 'kernel timeout');
  assert.equal(getNextAutoDispatchItem(queues.thr_a, false), null);

  // Retry succeeds -> ACK dequeues only head and leaves q_a2
  queues = ackQueueHeadDispatch(queues, 'thr_a', 'q_a1');
  assert.deepEqual(
    queues.thr_a?.map((q) => q.id),
    ['q_a2'],
  );

  // Pre-thread scope migrates cleanly onto newly created threadId
  queues = enqueueThreadQueueItem(queues, 'code:wt-new', 'follow up', 'q_pre');
  queues = migrateThreadQueueScope(queues, 'code:wt-new', 'thr_new');
  assert.equal(queues['code:wt-new'], undefined);
  assert.equal(queues.thr_new?.[0]?.id, 'q_pre');
});

test('C-P0-02: steerTurnAction returns { ok: false, error } on failure and preserves transcript', async () => {
  const logs: string[] = [];
  let messages: Record<string, Array<{ id: string; text: string }>> = { thr_1: [] };
  const threads: ThreadRecord[] = [
    {
      id: 'thr_1',
      workspace_id: 'ws_1',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      title: 'T1',
      active_leaf_id: null,
      track: { track: 'adaptive', pool_chain: ['p1'], model: null, reasoning_effort: null },
      ext_session_id: null,
      isolation_ref: 'wt-1',
      status: 'running',
      archived: false,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
  ];

  const failed = await withMockTauriInvoke(
    async () => {
      throw { code: 'TURN_NOT_RUNNING', message: 'turn already finished' };
    },
    () =>
      steerTurnAction(
        {
          threads,
          setMessagesByThread: (u) => {
            messages = u(messages as never) as unknown as typeof messages;
          },
          pushMessage: (_target, text) => logs.push(text),
        },
        'thr_1',
        'please add regression tests',
      ),
  );

  assert.equal(failed.ok, false);
  assert.match(failed.error ?? '', /TURN_NOT_RUNNING|turn already finished/);
  assert.equal(messages.thr_1.length, 0);
  assert.ok(logs.some((entry) => entry.includes('实时引导失败')));

  const succeeded = await withMockTauriInvoke(
    async () => undefined,
    () =>
      steerTurnAction(
        {
          threads,
          setMessagesByThread: (u) => {
            messages = u(messages as never) as unknown as typeof messages;
          },
          pushMessage: (_target, text) => logs.push(text),
        },
        'thr_1',
        'please add regression tests',
      ),
  );
  assert.deepEqual(succeeded, { ok: true });
  assert.equal(messages.thr_1.length, 1);
});

test('Background queue pins target identity at enqueue time and retry preserves steer intent even after turn completes', async () => {
  let queues: TurnQueueMap = {};
  queues = enqueueThreadQueueItem(queues, 'thr_bg', 'follow up bg', 'q_bg', {
    threadId: 'thr_bg',
    workspaceId: 'ws_code_bg',
    employeeId: 'emp_bg',
    studioId: 'code',
    roleId: 'rust_architect',
    isolationRef: 'wt-bg',
  });
  const queued = queues.thr_bg?.[0];
  assert.equal(queued?.threadId, 'thr_bg');
  assert.equal(queued?.workspaceId, 'ws_code_bg');
  assert.equal(queued?.employeeId, 'emp_bg');
  assert.equal(queued?.isolationRef, 'wt-bg');

  let preservedActiveEmp = 'emp_fg';
  const dispatches: string[] = [];
  const bgThreads: ThreadRecord[] = [
    {
      id: 'thr_bg',
      workspace_id: 'ws_code_bg',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      employee_id: 'emp_bg',
      title: 'BG Thread',
      active_leaf_id: null,
      track: { track: 'adaptive', pool_chain: ['p1'], model: null, reasoning_effort: null },
      ext_session_id: null,
      status: 'idle',
      isolation_ref: 'wt-bg',
      archived: false,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
  ];
  const ok = await withMockTauriInvoke(
    async (cmd, args) => {
      if (cmd === 'send_turn') {
        const input = args?.input as { text?: string } | undefined;
        const tid = String(args?.threadId ?? args?.thread_id ?? '');
        dispatches.push(`${tid}:${input?.text ?? ''}`);
        return {
          thread_id: tid,
          turn_id: 'turn_bg_1',
          user_node_id: 'node_bg_1',
          turn_seq: 1,
          event: {
            type: 'turn_started',
            thread_id: tid,
            turn_id: 'turn_bg_1',
            parent_node_id: null,
            track: bgThreads[0]!.track,
          },
        };
      }
      return {};
    },
    () =>
      dispatchStudioTurnAction(
        {
          bridge: { kernelConnected: true, mode: 'tauri' },
          activeEmployee: {
            id: 'emp_fg',
            department_id: 'dept_1',
            name: 'Foreground Emp',
            persona_prompt: '',
            avatar_kind: 'orb',
            role_id: 'rust_architect',
            method_id: null,
            combo_hub_id: null,
            model_hub: { primary_track: null, step_assignments: [], param_priority: 'role', usage_priority: { mode: 'matrix' } },
            workspace_id: 'ws_code_fg',
            view_kind: 'code',
            status: 'idle',
            sort_order: 0,
            created_at_ms: 1,
            updated_at_ms: 1,
          },
          employees: [
            {
              id: 'emp_bg',
              department_id: 'dept_1',
              name: 'Background Emp',
              persona_prompt: '',
              avatar_kind: 'orb',
              role_id: 'rust_architect',
              method_id: null,
              combo_hub_id: null,
              model_hub: { primary_track: null, step_assignments: [], param_priority: 'role', usage_priority: { mode: 'matrix' } },
              workspace_id: 'ws_code_bg',
              view_kind: 'code',
              status: 'idle',
              sort_order: 1,
              created_at_ms: 1,
              updated_at_ms: 1,
            },
          ],
          endpoints: [],
          roleRoutes: [],
          comboHubs: [],
          methodComboBindings: [],
          projectMethodId: null,
          preferredTrackMode: null,
          pendingComboHubId: null,
          pendingUsagePriority: null,
          model: 'gpt-4o',
          effort: 'high',
          worktree: 'wt-fg',
          activeVideoProjectId: 'p1',
          threads: bgThreads,
          threadNodes: [],
          tauriWorkspaces: [
            {
              id: 'ws_code_bg',
              studio_id: 'code',
              root_path: '/repo/bg',
              display_name: 'BG',
              fingerprint: null,
              created_at_ms: 1,
              last_opened_ms: 1,
            },
          ],
          tauriThreadsRef: { current: bgThreads },
          activeThreadIdRef: { current: 'thr_fg' },
          activeVideoProjectIdRef: { current: 'p1' },
          setActiveThreadId: (v) => {
            if (typeof v === 'string') preservedActiveEmp = `changed:${v}`;
          },
          setThreads: () => {},
          setThreadNodes: () => {},
          setMessagesByThread: () => {},
          setTauriThreads: () => {},
          setTauriTelemetry: () => {},
          pushMessage: () => {},
        },
        {
          target: 'code',
          studioId: 'code',
          roleId: 'rust_architect',
          title: 'BG',
          text: 'queued cmd',
          focusJson: { source: 'turn_queue' },
          preferredThreadId: 'thr_bg',
          workspaceId: 'ws_code_bg',
          pinnedEmployeeId: 'emp_bg',
          preserveForeground: true,
        },
      ),
  );
  assert.equal(ok, true);
  assert.deepEqual(dispatches, ['thr_bg:queued cmd']);
  assert.equal(preservedActiveEmp, 'emp_fg');

  // Retry dispatch preserves original steer intent & runner even when fallback changes to idle send
  const originalSteer = async (msg: string) => ({ ok: true, mode: 'steer', msg });
  const idleSend = async (msg: string) => ({ ok: true, mode: 'send', msg });
  const retryTarget = resolveRetryDispatch(
    {
      text: 'steer mid-turn',
      intent: 'steer',
      threadId: 'thr_1',
      run: originalSteer,
    },
    'edited draft',
    'send',
    idleSend,
  );
  assert.equal(retryTarget.intent, 'steer');
  assert.equal(retryTarget.text, 'steer mid-turn');
  assert.deepEqual(await retryTarget.run(retryTarget.text), {
    ok: true,
    mode: 'steer',
    msg: 'steer mid-turn',
  });
});
