import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import * as ReactNS from 'react';
import { resolveAtomicJumpBinding } from '../src/app/hooks/threadStreamingReducer.ts';
import type {
  CodeProjectGroup,
  EmployeeRecord,
  StudioSessionCtx,
  ThreadRecord,
} from '../src/contracts/os.ts';
import { useCodeWorktreeState } from '../src/studios/code/useCodeWorktreeState.ts';
import type { CodeStudioPort } from '../src/studios/code/ports/codeStudioPort.ts';
import { computeActionBarPlacement } from '../src/studios/video/canvas/actionBarPlacement.ts';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(TESTS_DIR, '..', 'src');

const flushMicrotasks = () => new Promise<void>((r) => setTimeout(r, 0));

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function mountHook<TProps, TResult>(useHook: (props: TProps) => TResult, initialProps: TProps) {
  const internals = (
    ReactNS as unknown as {
      __SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED: {
        ReactCurrentDispatcher: { current: unknown };
      };
    }
  ).__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED;

  const states: unknown[] = [];
  const refs: Array<{ current: unknown }> = [];
  const memos: Array<{ value: unknown; deps: readonly unknown[] | undefined }> = [];
  const callbacks: Array<{ fn: unknown; deps: readonly unknown[] | undefined }> = [];
  const effects: Array<{
    deps: readonly unknown[] | undefined;
    create: () => void | (() => void);
    cleanup?: void | (() => void);
  }> = [];
  const pendingEffects: Array<() => void> = [];
  let stateIdx = 0;
  let refIdx = 0;
  let memoIdx = 0;
  let cbIdx = 0;
  let effectIdx = 0;
  let unmounted = false;
  let latestProps = initialProps;
  let latestResult!: TResult;
  const setCallsAfterUnmount: string[] = [];

  const depsChanged = (prev: readonly unknown[] | undefined, next: readonly unknown[] | undefined) => {
    if (!prev || !next || prev.length !== next.length) return true;
    for (let i = 0; i < prev.length; i++) {
      if (!Object.is(prev[i], next[i])) return true;
    }
    return false;
  };

  const dispatcher = {
    useState<S>(init: S | (() => S)): [S, (v: S | ((prev: S) => S)) => void] {
      const idx = stateIdx++;
      if (!(idx in states)) {
        states[idx] = typeof init === 'function' ? (init as () => S)() : init;
      }
      const setter = (next: S | ((prev: S) => S)) => {
        if (unmounted) {
          setCallsAfterUnmount.push(`state[${idx}]`);
          return;
        }
        states[idx] = typeof next === 'function' ? (next as (prev: S) => S)(states[idx] as S) : next;
      };
      return [states[idx] as S, setter];
    },
    useRef<T>(init: T): { current: T } {
      const idx = refIdx++;
      if (!refs[idx]) refs[idx] = { current: init };
      return refs[idx] as { current: T };
    },
    useMemo<T>(factory: () => T, deps: readonly unknown[] | undefined): T {
      const idx = memoIdx++;
      const prev = memos[idx];
      if (!prev || depsChanged(prev.deps, deps)) {
        const value = factory();
        memos[idx] = { value, deps };
        return value;
      }
      return prev.value as T;
    },
    useCallback<T>(fn: T, deps: readonly unknown[] | undefined): T {
      const idx = cbIdx++;
      const prev = callbacks[idx];
      if (!prev || depsChanged(prev.deps, deps)) {
        callbacks[idx] = { fn, deps };
        return fn;
      }
      return prev.fn as T;
    },
    useEffect(create: () => void | (() => void), deps: readonly unknown[] | undefined) {
      const idx = effectIdx++;
      const prev = effects[idx];
      if (!prev || depsChanged(prev.deps, deps)) {
        pendingEffects.push(() => {
          if (prev?.cleanup) prev.cleanup();
          const cleanup = create();
          effects[idx] = { deps, create, cleanup };
        });
      }
    },
  };

  const render = (nextProps: TProps = latestProps) => {
    latestProps = nextProps;
    stateIdx = 0;
    refIdx = 0;
    memoIdx = 0;
    cbIdx = 0;
    effectIdx = 0;
    const prevDispatcher = internals.ReactCurrentDispatcher.current;
    internals.ReactCurrentDispatcher.current = dispatcher;
    try {
      latestResult = useHook(latestProps);
    } finally {
      internals.ReactCurrentDispatcher.current = prevDispatcher;
    }
    while (pendingEffects.length > 0) {
      const run = pendingEffects.shift()!;
      run();
    }
    return latestResult;
  };

  render(initialProps);

  return {
    rerender: (nextProps: TProps) => render(nextProps),
    read: () => render(latestProps),
    unmount: () => {
      unmounted = true;
      for (const eff of effects) {
        if (eff.cleanup) eff.cleanup();
      }
    },
    setCallsAfterUnmount,
  };
}

test('tall selection docks the bar outside the stage when its resize targets fill the margins', () => {
  const placement = computeActionBarPlacement({
    stageRect: { left: 0, top: 0, width: 800, height: 500 },
    barWidth: 240, barHeight: 32, viewport: { x: 0, y: 0, k: 0.25 },
    node: { x: 1000, y: 100, w: 400, h: 1840 },
    obstacles: [25, 255, 485].flatMap(y => [250, 350].map(x => ({
      left: x - 12.5, right: x + 12.5, top: y - 12.5, bottom: y + 12.5,
    }))),
  });
  assert.equal(placement.docked, true);
});

test('computeActionBarPlacement uses stage rect.height and stays fixed-point without data-docked oscillation', () => {
  const gap = 8;
  const barWidth = 240;
  const barHeight = 32;
  const viewport = { x: 0, y: 0, k: 1 };
  const node = { x: 180, y: 40, w: 200, h: 110 };

  // Initially undocked: stage fills outer wrap (240px), labels + hud-bottom leave no valid slot.
  const initialStage = { left: 0, top: 0, width: 600, height: 240 };
  const initialObstacles = [
    { left: 100, right: 480, top: 8, bottom: 186, height: 178 },
    { left: 160, right: 440, top: 192, bottom: 226, height: 34 }, // .vw-canvas-hud-bottom
  ];
  const first = computeActionBarPlacement({
    stageRect: initialStage,
    barWidth,
    barHeight,
    viewport,
    node,
    obstacles: initialObstacles,
    gap,
  });
  assert.equal(first.docked, true);
  assert.equal(first.top, undefined);

  // Next ResizeObserver tick after data-docked shrinks stage to 198px (while outer wrap stays 240px)
  // and pulls .vw-canvas-hud-bottom upward, leaving [184, 240] open in outer wrap coordinates.
  // Because placement uses stageRect.height (198) rather than wrap.clientHeight (240),
  // candidates stay strictly inside [8, 198 - 32 - 8] = [8, 158] and data-docked remains true.
  const shrunkStage = { left: 0, top: 0, width: 600, height: 198 };
  const shiftedObstacles = [
    { left: 100, right: 480, top: 8, bottom: 146, height: 138 },
    { left: 160, right: 440, top: 150, bottom: 184, height: 34 },
  ];
  const second = computeActionBarPlacement({
    stageRect: shrunkStage,
    barWidth,
    barHeight,
    viewport,
    node,
    obstacles: shiftedObstacles,
    gap,
  });
  assert.equal(second.docked, true);
  assert.equal(second.top, undefined);

  // When a valid slot exists near the bottom of a 300px stage, top is bounded inside [gap, height - barHeight - gap].
  const roomy = computeActionBarPlacement({
    stageRect: { left: 0, top: 0, width: 600, height: 300 },
    barWidth,
    barHeight,
    viewport: { x: 0, y: 280, k: 1 },
    node: { x: 180, y: 40, w: 200, h: 110 },
    obstacles: [],
    gap,
  });
  assert.equal(roomy.docked, false);
  assert.ok(roomy.top !== undefined);
  assert.ok(roomy.top >= gap && roomy.top <= 300 - barHeight - gap);

  // Ensure InfiniteCanvas.tsx delegates to computeActionBarPlacement(stageRect: rect) instead of wrap.clientHeight.
  const canvasSrc = fs.readFileSync(
    path.join(SRC_ROOT, 'studios', 'video', 'canvas', 'InfiniteCanvas.tsx'),
    'utf8',
  );
  assert.match(canvasSrc, /computeActionBarPlacement\(/);
  assert.equal(canvasSrc.includes('wrap.clientHeight'), false);
});

test('useCodeWorktreeState drops stale async responses/errors on rapid thread switch, clear, and unmount', async () => {
  const diffA = createDeferred<Array<{ file_path: string; status: 'M'; additions: number; deletions: number; hunk: string }>>();
  const statusA = createDeferred<{ branch: string; base_branch: string; worktree_path: string; ahead: number; behind: number; dirty_files: number; merge_ready: boolean; conflicts: string[] }>();
  const diffB = createDeferred<Array<{ file_path: string; status: 'M'; additions: number; deletions: number; hunk: string }>>();
  const statusB = createDeferred<{ branch: string; base_branch: string; worktree_path: string; ahead: number; behind: number; dirty_files: number; merge_ready: boolean; conflicts: string[] }>();

  const codePort = {
    getWorktreeStatus: (ctx: StudioSessionCtx) =>
      ctx.thread_id === 'thr_a' ? statusA.promise : statusB.promise,
    getDiff: (ctx: StudioSessionCtx) => (ctx.thread_id === 'thr_a' ? diffA.promise : diffB.promise),
  } as unknown as CodeStudioPort;

  const makeCtx = (threadId: string, wt: string): StudioSessionCtx => ({
    studio_id: 'code',
    workspace_id: 'ws_1',
    root_path: '/repo',
    thread_id: threadId,
    role_id: 'rust_architect',
    focus_json: { workspace_id: 'ws_1', worktree: wt },
  });

  const hook = mountHook(
    ({ worktree, sessionCtx }: { worktree: string; sessionCtx: StudioSessionCtx }) =>
      useCodeWorktreeState({ worktree, codePort, sessionCtx }),
    { worktree: 'wt-a', sessionCtx: makeCtx('thr_a', 'wt-a') },
  );

  // Switch rapidly to thread B before thread A settles.
  hook.rerender({ worktree: 'wt-b', sessionCtx: makeCtx('thr_b', 'wt-b') });

  statusB.resolve({
    branch: 'feat/b',
    base_branch: 'main',
    worktree_path: '/repo-b',
    ahead: 1,
    behind: 0,
    dirty_files: 1,
    merge_ready: true,
    conflicts: [],
  });
  diffB.resolve([
    { file_path: 'src/b.ts', status: 'M', additions: 3, deletions: 1, hunk: '@@ -1 +1 @@\n+b' },
  ]);
  await flushMicrotasks();

  let state = hook.read();
  assert.equal(state.worktreeStatus?.branch, 'feat/b');
  assert.equal(state.diffs[0]?.file_path, 'src/b.ts');
  assert.equal(state.diffLoading, false);
  assert.equal(state.diffError, '');

  // Stale thread A rejects late -> must NOT overwrite B's diffs/status/error.
  statusA.resolve({
    branch: 'feat/a',
    base_branch: 'main',
    worktree_path: '/repo-a',
    ahead: 0,
    behind: 0,
    dirty_files: 1,
    merge_ready: true,
    conflicts: [],
  });
  diffA.reject(new Error('stale A error'));
  await flushMicrotasks();

  state = hook.read();
  assert.equal(state.worktreeStatus?.branch, 'feat/b');
  assert.equal(state.diffs[0]?.file_path, 'src/b.ts');
  assert.equal(state.diffError, '');
  assert.equal(state.diffLoading, false);

  // Trigger a new load C, then clear thread_id -> in-flight C must not repopulate cleared state or leave loading stuck.
  const diffC = createDeferred<Array<{ file_path: string; status: 'M'; additions: number; deletions: number; hunk: string }>>();
  const statusC = createDeferred<{ branch: string; base_branch: string; worktree_path: string; ahead: number; behind: number; dirty_files: number; merge_ready: boolean; conflicts: string[] }>();
  (codePort as unknown as { getWorktreeStatus: () => Promise<unknown>; getDiff: () => Promise<unknown> }).getWorktreeStatus =
    () => statusC.promise;
  (codePort as unknown as { getWorktreeStatus: () => Promise<unknown>; getDiff: () => Promise<unknown> }).getDiff =
    () => diffC.promise;

  hook.rerender({ worktree: 'wt-c', sessionCtx: makeCtx('thr_c', 'wt-c') });
  hook.rerender({ worktree: 'wt-c', sessionCtx: makeCtx('', 'wt-c') });

  statusC.resolve({
    branch: 'feat/c',
    base_branch: 'main',
    worktree_path: '/repo-c',
    ahead: 0,
    behind: 0,
    dirty_files: 1,
    merge_ready: true,
    conflicts: [],
  });
  diffC.resolve([
    { file_path: 'src/c.ts', status: 'M', additions: 1, deletions: 0, hunk: '@@ -1 +1 @@\n+c' },
  ]);
  await flushMicrotasks();

  state = hook.read();
  assert.equal(state.worktreeStatus, null);
  assert.deepEqual(state.diffs, []);
  assert.equal(state.diffError, '');
  assert.equal(state.diffLoading, false);

  // Trigger load D and unmount before it settles -> cleanup invalidates requestIdRef, no setters after unmount.
  const diffD = createDeferred<Array<{ file_path: string; status: 'M'; additions: number; deletions: number; hunk: string }>>();
  const statusD = createDeferred<{ branch: string; base_branch: string; worktree_path: string; ahead: number; behind: number; dirty_files: number; merge_ready: boolean; conflicts: string[] }>();
  (codePort as unknown as { getWorktreeStatus: () => Promise<unknown>; getDiff: () => Promise<unknown> }).getWorktreeStatus =
    () => statusD.promise;
  (codePort as unknown as { getWorktreeStatus: () => Promise<unknown>; getDiff: () => Promise<unknown> }).getDiff =
    () => diffD.promise;

  hook.rerender({ worktree: 'wt-d', sessionCtx: makeCtx('thr_d', 'wt-d') });
  hook.unmount();

  statusD.resolve({
    branch: 'feat/d',
    base_branch: 'main',
    worktree_path: '/repo-d',
    ahead: 0,
    behind: 0,
    dirty_files: 0,
    merge_ready: true,
    conflicts: [],
  });
  diffD.resolve([]);
  await flushMicrotasks();
  assert.deepEqual(hook.setCallsAfterUnmount, []);
});

test('resolveAtomicJumpBinding resolves employee own thread and worktree before falling back to worktrees[0]', () => {
  const makeEmployee = (id: string, name: string, sortOrder: number): EmployeeRecord => ({
    id,
    department_id: 'dept_eng',
    name,
    persona_prompt: '',
    avatar_kind: 'preset',
    role_id: 'rust_architect',
    method_id: null,
    combo_hub_id: null,
    model_hub: {
      primary_track: null,
      step_assignments: [],
      param_priority: 'role',
      usage_priority: { mode: 'matrix' },
    },
    workspace_id: 'ws_repo',
    view_kind: 'code',
    status: 'idle',
    sort_order: sortOrder,
    created_at_ms: sortOrder,
    updated_at_ms: sortOrder,
  });

  const employees: EmployeeRecord[] = [
    makeEmployee('emp_alice', 'Alice', 1),
    makeEmployee('emp_bob', 'Bob', 2),
    makeEmployee('emp_carol', 'Carol', 3),
  ];

  const codeProjects: CodeProjectGroup[] = [
    {
      id: 'ws_repo',
      workspaceId: 'ws_repo',
      label: 'Meridian',
      count: 3,
      defaultExpanded: true,
      rootPath: '/repo',
      worktrees: [
        { id: 'wt-alice', label: 'Alice task', space: 'code', status: 'idle', stat: '', branch: 'wt-alice' },
        { id: 'wt-bob', label: 'Bob task', space: 'code', status: 'idle', stat: '', branch: 'wt-bob' },
        { id: 'thr_bob_null_iso', label: 'Bob no-iso task', space: 'code', status: 'idle', stat: '' },
      ],
    },
  ];

  const makeThread = (
    id: string,
    employeeId: string,
    isolationRef: string | null,
  ): ThreadRecord => ({
    id,
    workspace_id: 'ws_repo',
    studio_id: 'code',
    parent_thread_id: null,
    role_id: 'rust_architect',
    employee_id: employeeId,
    title: id,
    active_leaf_id: null,
    track: { track: 'adaptive', pool_chain: [], model: null, reasoning_effort: null },
    ext_session_id: null,
    isolation_ref: isolationRef,
    status: 'idle',
    archived: false,
    created_at_ms: 1,
    updated_at_ms: 1,
  });

  // Case 1: Alice owns worktrees[0] ('wt-alice'), Bob owns 'thr_bob' ('wt-bob').
  // Selecting Bob without worktreeId must pick Bob's thread and 'wt-bob', NOT 'wt-alice'.
  const threads1 = [
    makeThread('thr_alice', 'emp_alice', 'wt-alice'),
    makeThread('thr_bob', 'emp_bob', 'wt-bob'),
  ];
  const bobBound = resolveAtomicJumpBinding({
    target: { studioId: 'code', employeeId: 'emp_bob', workspaceId: 'ws_repo' },
    employees,
    activeEmployee: employees[0]!,
    codeProjects,
    videoProjects: [],
    threads: threads1,
  });
  assert.equal(bobBound.employee?.id, 'emp_bob');
  assert.equal(bobBound.worktreeId, 'wt-bob');
  assert.equal(bobBound.threadId, 'thr_bob');

  // Case 2: Bob's thread has isolation_ref: null, and codeProjects uses thread.id ('thr_bob_null_iso') as worktree id.
  const threads2 = [
    makeThread('thr_alice', 'emp_alice', 'wt-alice'),
    makeThread('thr_bob_null_iso', 'emp_bob', null),
  ];
  const bobNullIsoBound = resolveAtomicJumpBinding({
    target: { studioId: 'code', employeeId: 'emp_bob', workspaceId: 'ws_repo' },
    employees,
    activeEmployee: employees[0]!,
    codeProjects,
    videoProjects: [],
    threads: threads2,
  });
  assert.equal(bobNullIsoBound.threadId, 'thr_bob_null_iso');
  assert.equal(bobNullIsoBound.worktreeId, 'thr_bob_null_iso');

  // Case 3: Carol has no thread in ws_repo yet -> falls back to worktrees[0] ('wt-alice') with null threadId.
  const carolBound = resolveAtomicJumpBinding({
    target: { studioId: 'code', employeeId: 'emp_carol', workspaceId: 'ws_repo' },
    employees,
    activeEmployee: employees[0]!,
    codeProjects,
    videoProjects: [],
    threads: threads1,
  });
  assert.equal(carolBound.employee?.id, 'emp_carol');
  assert.equal(carolBound.worktreeId, 'wt-alice');
  assert.equal(carolBound.threadId, null);
});
