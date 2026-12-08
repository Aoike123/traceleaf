import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createThreadMessagesStore } from '../src/app/contexts/threadMessagesStore.ts';
import { mergeMethodComboBindings } from '../src/app/hooks/useApprovalAndPoolActions.ts';
import {
  approveVideoPhaseGateAction,
  buildCodeSessionCtx,
  buildPreThreadQueueKey,
  dispatchStudioTurnAction,
  enqueueThreadQueueItem,
  findMatchingPhaseGateAttention,
  migrateThreadQueueScope,
  resolveAtomicJumpBinding,
  resolveCodeWorkspaceId,
  validateCanonicalDispatchTarget,
  type TurnQueueMap,
} from '../src/app/hooks/threadStreamingReducer.ts';
import {
  rankMethodComboBindings,
  resolveConfigCascade,
} from '../src/app/hooks/trackResolution.ts';
import { LEFT_PLUGIN_STACK } from '../src/app/spaces.ts';
import {
  registerStudioDescriptor,
  getStudioDescriptor,
} from '../src/app/studioDescriptorRegistry.ts';
import type {
  AttentionItem,
  CodeProjectGroup,
  ComboHubRecord,
  EmployeeRecord,
  MethodComboBinding,
  PoolEndpoint,
  ThreadRecord,
  VideoProjectEntry,
  WorkflowRecord,
} from '../src/contracts/os.ts';
import type { CompositionDocument, VideoCanvasDocument } from '../src/contracts/video-studio.ts';
import {
  KernelCommandError,
  resetPreviewSimulation,
  switchTrack,
} from '../src/lib/bridge/core.ts';
import { switchThreadComboHub } from '../src/lib/bridge/org.ts';
import { upsertUnifiedMethod } from '../src/lib/bridge/platform.ts';
import { listUnifiedMethods } from '../src/lib/bridge/playbooks.ts';
import { EMPTY_BOOTSTRAP_STATE } from '../src/lib/bridge/types.ts';
import { TRANSLATIONS } from '../src/lib/i18n.ts';
import { buildComposerDraftKey, resolveRetryDispatch } from '../src/shell/composerMeta.ts';
import {
  deduplicateWorkspaceActivity,
  resolveNextAttentionFocusId,
} from '../src/shell/shellTelemetryHelpers.ts';
import {
  buildCliProtocolOptions,
  buildLlmProtocolOptions,
} from '../src/stages/engines/cliPresets.ts';
import { buildMethodRoleOverrideFields } from '../src/stages/workshop/methodFields.ts';
import { assertCodeSessionCtxSafe } from '../src/studios/code/useCodeWorktreeState.ts';
import {
  buildWorkspaceCompHistoryKey,
  getCompositionHistoryCounts,
  pushCompositionHistory,
  redoCompositionHistory,
  undoCompositionHistory,
  type CompositionHistoryMap,
} from '../src/studios/video/director/timelineHistory.ts';
import { reloadSingleConflictedSlot } from '../src/studios/video/state/useVideoWorkspace.ts';
import {
  compositionSaveSlot,
  extractSaveConflictMeta,
  flushSave,
  getWorkspaceSaves,
  queueSlotPendingWrite,
} from '../src/studios/video/state/workspaceSaveQueue.ts';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(TESTS_DIR, '..', 'src');

function readSrc(relPath: string): string {
  return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

function makeEndpoint(id: string, poolId: string, opts: Partial<PoolEndpoint> = {}): PoolEndpoint {
  return {
    id,
    pool_id: poolId,
    endpoint_kind: {
      kind: 'llm_api',
      protocol: 'openai_compatible',
      base_url: 'https://api.example.com/v1',
    },
    models: ['gpt-6.2-astra'],
    credential_ref: `key_${id}`,
    weight: 100,
    max_concurrency: 4,
    enabled: true,
    ...opts,
  };
}

function makeEmployee(
  id: string,
  name: string,
  roleId: string,
  viewKind: 'code' | 'video',
  workspaceId: string,
): EmployeeRecord {
  return {
    id,
    department_id: `dept_${viewKind}`,
    name,
    persona_prompt: '',
    avatar_kind: viewKind,
    role_id: roleId,
    method_id: null,
    combo_hub_id: null,
    model_hub: {
      primary_track: null,
      step_assignments: [],
      param_priority: 'role',
      usage_priority: { mode: 'matrix' },
    },
    workspace_id: workspaceId,
    view_kind: viewKind,
    status: 'idle',
    sort_order: 1,
    created_at_ms: 1,
    updated_at_ms: 1,
  };
}

function makeComp(id: string, name: string, duration = 8): CompositionDocument {
  return {
    version: 1,
    id,
    name,
    width: 1920,
    height: 1080,
    fps: 30,
    duration,
    sources: {},
    tracks: [],
    layers: [],
  };
}

function makeCanvasDoc(projectId: string): VideoCanvasDocument {
  return {
    version: 1,
    projectId,
    title: projectId,
    rootComposition: 'cuts/main.composition.json',
    viewport: { x: 0, y: 0, k: 1 },
    nodes: [],
    edges: [],
    groups: [],
    comments: [],
    references: [],
    productSources: {},
    updatedAt: '2026-12-08T00:00:00Z',
  };
}

test('Duplicate worktree names across projects enforce strict canonical target tuple & pre-IPC guards', async () => {
  const codeProjects: CodeProjectGroup[] = [
    {
      id: 'proj_alpha',
      workspaceId: 'ws_proj_alpha',
      label: 'Alpha Repo',
      count: 1,
      defaultExpanded: true,
      rootPath: '/repos/alpha',
      worktrees: [{ id: 'main', label: 'main', space: 'code', status: 'idle', branch: 'main', stat: 'clean' }],
    },
    {
      id: 'proj_beta',
      workspaceId: 'ws_proj_beta',
      label: 'Beta Repo',
      count: 1,
      defaultExpanded: true,
      rootPath: '/repos/beta',
      worktrees: [{ id: 'main', label: 'main', space: 'code', status: 'running', branch: 'main', stat: '2 modified' }],
    },
  ];
  const employees: EmployeeRecord[] = [
    makeEmployee('emp_alpha', 'Alpha Dev', 'rust_architect', 'code', 'ws_proj_alpha'),
    makeEmployee('emp_beta', 'Beta Dev', 'rust_architect', 'code', 'ws_proj_beta'),
  ];

  // Ambiguous worktreeId='main' without workspace/employee context must NOT guess arbitrarily
  assert.equal(
    resolveCodeWorkspaceId({
      worktreeLabel: 'main',
      codeProjects,
      tauriWorkspaces: [],
    }),
    undefined,
  );

  // Explicit workspaceId disambiguates duplicate 'main' worktrees cleanly
  assert.equal(
    resolveCodeWorkspaceId({
      worktreeLabel: 'main',
      explicitWorkspaceId: 'ws_proj_beta',
      codeProjects,
      tauriWorkspaces: [],
    }),
    'ws_proj_beta',
  );

  const jumpResult = resolveAtomicJumpBinding({
    target: {
      studioId: 'code',
      workspaceId: 'ws_proj_beta',
      worktreeId: 'main',
      employeeId: 'emp_beta',
    },
    employees,
    activeEmployee: employees[0],
    codeProjects,
    videoProjects: [],
    threads: [],
  });
  assert.equal(jumpResult.workspaceId, 'ws_proj_beta');
  assert.equal(jumpResult.worktreeId, 'main');
  assert.equal(jumpResult.employee?.id, 'emp_beta');

  // Git / shell pre-IPC safety guard rejects cross-workspace / duplicate worktree mismatch
  const mismatchedCtx = buildCodeSessionCtx({
    kernelConnected: true,
    codeProjects,
    tauriWorkspaces: [],
    worktree: 'main',
    codeWorkspaceId: 'ws_proj_beta',
    activeEmployeeRoleId: 'rust_architect',
  });
  assert.throws(
    () => assertCodeSessionCtxSafe(mismatchedCtx, 'main', 'ws_proj_alpha'),
    /workspace|worktree|工作区/i,
  );
  assert.doesNotThrow(() => assertCodeSessionCtxSafe(mismatchedCtx, 'main', 'ws_proj_beta'));

  // Canonical target tuple mismatch rejects pre-IPC dispatch cleanly
  const badCheck = validateCanonicalDispatchTarget(
    { studioId: 'code', workspaceId: 'ws_proj_alpha', worktreeId: 'main', employeeId: 'emp_alpha' },
    { studioId: 'code', workspaceId: 'ws_proj_beta', worktreeId: 'main', employeeId: 'emp_beta' },
  );
  assert.equal(badCheck.ok, false);

  const messages: Array<{ target: string; text: string }> = [];
  const dispatched = await dispatchStudioTurnAction(
    {
      bridge: { mode: 'preview', kernelConnected: false },
      endpoints: [makeEndpoint('ep_1', 'pool_primary')],
      roleRoutes: [],
      comboHubs: [],
      threads: [],
      setThreads: () => {},
      threadNodes: [],
      setThreadNodes: () => {},
      setMessagesByThread: () => {},
      tauriWorkspaces: [],
      tauriThreadsRef: { current: null },
      activeThreadIdRef: { current: null },
      setActiveThreadId: () => {},
      setTauriThreads: () => {},
      setTauriTelemetry: () => {},
      activeVideoProjectId: 'vp_1',
      activeVideoProjectIdRef: { current: 'vp_1' },
      worktree: 'main',
      model: 'gpt-6.2-astra',
      effort: 'high',
      pushMessage: (target, text) => messages.push({ target, text }),
    },
    {
      target: 'code',
      studioId: 'code',
      roleId: 'rust_architect',
      title: 'Code · main',
      text: 'fix race condition',
      focusJson: {},
      isolationRef: 'main',
      workspaceId: 'ws_proj_beta',
      pinnedEmployeeId: 'emp_beta',
      expectedTarget: {
        studioId: 'code',
        workspaceId: 'ws_proj_alpha',
        worktreeId: 'main',
        employeeId: 'emp_alpha',
      },
    },
  );
  assert.equal(dispatched, false);
  assert.equal(messages.length, 1);
});

test('Conflict save queue tags {docPath, expectedHash} and slow reload preserves concurrent newer edits', async () => {
  const saves = getWorkspaceSaves(`test_cas_${Date.now()}`);
  const slot = compositionSaveSlot(saves, 'cuts/main.composition.json');
  slot.hash = 'hash_v1';
  const doc1 = makeComp('comp_1', 'v1', 8);

  const v1 = queueSlotPendingWrite(
    slot,
    doc1,
    async (expectedHash) => {
      throw new Error(`CAS mismatch for ${expectedHash}`);
    },
    'cuts/main.composition.json',
  );
  assert.equal(v1, 1);

  let caught: unknown;
  try {
    await flushSave(slot);
  } catch (err) {
    caught = err;
  }
  const meta = extractSaveConflictMeta(caught);
  assert.equal(meta?.docPath, 'cuts/main.composition.json');
  assert.equal(meta?.expectedHash, 'hash_v1');
  assert.equal(meta?.draftVersion, 1);

  // Start slow disk reload while a newer local edit (v2) arrives mid-flight
  const doc2 = makeComp('comp_1', 'v2-concurrent-edit', 12);
  let releaseDiskRead!: () => void;
  const diskGate = new Promise<void>((resolve) => {
    releaseDiskRead = resolve;
  });

  const reloadPromise = reloadSingleConflictedSlot({
    conflict: {
      target: 'composition',
      path: 'cuts/main.composition.json',
      draftVersion: 1,
    },
    saves,
    ctx: { studio_id: 'video', workspace_id: 'ws_vid', root_path: '/tmp/vid', thread_id: '', role_id: 'video_director' },
    port: {
      readCanvas: async () => makeCanvasDoc('ws_vid'),
      readComposition: async () => {
        await diskGate;
        return {
          doc: makeComp('comp_1', 'disk-v2', 10),
          hash: 'hash_v2_disk',
          persistedWritable: true,
        };
      },
    },
  });

  // Simulate user editing while disk read is awaiting
  queueSlotPendingWrite(
    slot,
    doc2,
    async () => ({ hash: 'hash_v3', persisted: true }),
    'cuts/main.composition.json',
  );
  releaseDiskRead();

  const reloadResult = await reloadPromise;
  assert.equal(reloadResult.preservedNewerPending, true);
  assert.equal(reloadResult.composition?.doc.name, 'v2-concurrent-edit');
  assert.equal(slot.pending?.expectedHash, 'hash_v2_disk');
  assert.equal(slot.hash, 'hash_v2_disk');
});

test('Cross-studio jump updates Studio, workspace, worktree, employee & thread atomically', () => {
  const employees: EmployeeRecord[] = [
    makeEmployee('emp_vid', 'Video Director', 'video_director', 'video', 'ws_vid_1'),
    makeEmployee('emp_code', 'Code Architect', 'rust_architect', 'code', 'ws_code_1'),
  ];
  const codeProjects: CodeProjectGroup[] = [
    {
      id: 'proj_kernel',
      workspaceId: 'ws_code_1',
      label: 'Kernel',
      count: 1,
      defaultExpanded: true,
      rootPath: '/repos/kernel',
      worktrees: [{ id: 'wt_fix', label: 'wt_fix', space: 'code', status: 'idle', branch: 'fix/auth', stat: 'clean' }],
    },
  ];
  const videoProjects: VideoProjectEntry[] = [
    {
      id: 'proj_vid_1',
      workspaceId: 'ws_vid_1',
      label: 'Promo Cut',
      meta: 'v1',
      pulsing: false,
      subtitle: 'v1',
      durationSec: 12,
      rootPath: '/vid/promo',
      shots: [],
    },
  ];
  const threads: ThreadRecord[] = [
    {
      id: 'thr_code_target',
      workspace_id: 'ws_code_1',
      studio_id: 'code',
      parent_thread_id: null,
      role_id: 'rust_architect',
      employee_id: 'emp_code',
      title: 'Fix auth token',
      active_leaf_id: null,
      ext_session_id: null,
      archived: false,
      status: 'idle',
      isolation_ref: 'wt_fix',
      track: { track: 'adaptive', pool_chain: ['pool_primary'], model: null, reasoning_effort: null },
      created_at_ms: 1,
      updated_at_ms: 2,
    },
  ];

  const resolved = resolveAtomicJumpBinding({
    target: {
      studioId: 'code',
      threadId: 'thr_code_target',
      workspaceId: 'ws_code_1',
    },
    employees,
    activeEmployee: employees[0],
    codeProjects,
    videoProjects,
    threads,
  });
  assert.equal(resolved.employee?.id, 'emp_code');
  assert.equal(resolved.workspaceId, 'ws_code_1');
  assert.equal(resolved.worktreeId, 'wt_fix');
  assert.equal(resolved.threadId, 'thr_code_target');

  const popoversSrc = readSrc('shell/TitleBarPopovers.tsx');
  assert.match(popoversSrc, /session\.selectThread\(|session\.jumpToTarget\(/);
  const catalogSyncSrc = readSrc('app/hooks/useWorkspaceCatalogSync.ts');
  assert.match(catalogSyncSrc, /const selectThread = useCallback/);
  assert.match(catalogSyncSrc, /jumpToTarget\(\{/);
});

test('Dual-employee pre-thread queues stay isolated and migrate only matching owner scope', () => {
  const scopeEmpA = buildPreThreadQueueKey('ws_code_1', 'emp_a', 'wt_shared');
  const scopeEmpB = buildPreThreadQueueKey('ws_code_1', 'emp_b', 'wt_shared');
  assert.notEqual(scopeEmpA, scopeEmpB);

  let map: TurnQueueMap = {};
  map = enqueueThreadQueueItem(map, scopeEmpA, 'Task from Employee A', {
    workspaceId: 'ws_code_1',
    employeeId: 'emp_a',
    studioId: 'code',
    isolationRef: 'wt_shared',
  });
  map = enqueueThreadQueueItem(map, scopeEmpB, 'Task from Employee B', {
    workspaceId: 'ws_code_1',
    employeeId: 'emp_b',
    studioId: 'code',
    isolationRef: 'wt_shared',
  });

  // Wrong owner attempt must NOT steal Emp A's queue
  const blockedMigration = migrateThreadQueueScope(map, scopeEmpA, 'thr_new_a', {
    workspaceId: 'ws_code_1',
    employeeId: 'emp_b',
    isolationRef: 'wt_shared',
  });
  assert.equal((blockedMigration[scopeEmpA] ?? []).length, 1);
  assert.equal((blockedMigration['thr_new_a'] ?? []).length, 0);

  // Matching owner migrates Emp A only, leaving Emp B isolated
  const migrated = migrateThreadQueueScope(map, scopeEmpA, 'thr_new_a', {
    workspaceId: 'ws_code_1',
    employeeId: 'emp_a',
    isolationRef: 'wt_shared',
  });
  assert.equal(migrated[scopeEmpA], undefined);
  assert.equal(migrated['thr_new_a']?.length, 1);
  assert.equal(migrated['thr_new_a']?.[0]?.text, 'Task from Employee A');
  assert.equal(migrated[scopeEmpB]?.length, 1);
  assert.equal(migrated[scopeEmpB]?.[0]?.text, 'Task from Employee B');
});

test('Director phase gate approval enforces workspaceId, targetPhase, scope, and (workspaceId, flow_version) delayed receipt guard', async () => {
  const pendingItems: AttentionItem[] = [
    {
      id: 'att_other_ws',
      studio_id: 'video',
      kind: 'phase_gate',
      priority: 10,
      summary: '进入 storyboard 审批',
      payload_json: { to_phase: 'storyboard' },
      workspace_id: 'ws_vid_other',
      thread_id: null,
      created_at_ms: 1,
      status: 'pending',
      resolution: null,
    },
    {
      id: 'att_wrong_phase',
      studio_id: 'video',
      kind: 'phase_gate',
      priority: 10,
      summary: '进入 render 审批',
      payload_json: { to_phase: 'render' },
      workspace_id: 'ws_vid_target',
      thread_id: 'thr_vid_1',
      created_at_ms: 2,
      status: 'pending',
      resolution: null,
    },
    {
      id: 'att_exact_match',
      studio_id: 'video',
      kind: 'phase_gate',
      priority: 10,
      summary: '阶段门禁 · storyboard',
      payload_json: { to_phase: 'storyboard' },
      workspace_id: 'ws_vid_target',
      thread_id: null,
      created_at_ms: 3,
      status: 'pending',
      resolution: null,
    },
  ];

  // Must NOT match att_other_ws or att_wrong_phase
  assert.equal(
    findMatchingPhaseGateAttention({
      pendingItems,
      workspaceId: 'ws_vid_target',
      threadId: 'thr_vid_1',
      scope: 'thread',
      nextPhase: 'storyboard',
    }),
    null,
  );
  // Project scope matches att_exact_match
  assert.equal(
    findMatchingPhaseGateAttention({
      pendingItems,
      workspaceId: 'ws_vid_target',
      scope: 'project',
      nextPhase: 'storyboard',
    })?.id,
    'att_exact_match',
  );

  // Delayed receipt when workflow switched workspace or bumped flow_version is skipped
  let currentWorkflow: WorkflowRecord = {
    workspace_id: 'ws_vid_target',
    studio_id: 'video',
    method_id: 'm1',
    active_phase: 'script',
    high_water_phase: 'script',
    flow_version: 1,
    ready_turn_seq: 1,
    current_turn_seq: 1,
    steps: [
      { id: 's1', phase: 'script', title: 'Script', status: 'in_progress' },
      { id: 's2', phase: 'storyboard', title: 'Storyboard', status: 'pending' },
    ],
    gates: [],
  };

  let releaseApproval!: () => void;
  const approvalGate = new Promise<void>((resolve) => {
    releaseApproval = resolve;
  });

  const actionPromise = approveVideoPhaseGateAction({
    nextPhase: 'storyboard',
    workspaceId: 'ws_vid_target',
    scope: 'project',
    workflow: currentWorkflow,
    pendingItems,
    handleResolveApproval: async () => {
      await approvalGate;
      return { ok: true };
    },
    setVideoWorkflow: (updater) => {
      const updated = updater(currentWorkflow);
      if (updated) currentWorkflow = updated;
    },
    pushMessage: () => {},
  });

  // Switch project/bump flow_version while approval IPC is in flight
  currentWorkflow = { ...currentWorkflow, flow_version: 2 };
  releaseApproval();

  const res = await actionPromise;
  assert.equal(res.staleIgnored, true);
  assert.equal(currentWorkflow.active_phase, 'script');
});

test('Director timeline undo/redo history persists per (workspaceId, compPath) across Canvas <-> Director switches', () => {
  const keyA = buildWorkspaceCompHistoryKey('ws_vid_1', 'cuts/main.composition.json');
  const keyB = buildWorkspaceCompHistoryKey('ws_vid_2', 'cuts/main.composition.json');
  assert.notEqual(keyA, keyB);

  const doc0 = makeComp('comp_a', 'initial', 8);
  const doc1 = makeComp('comp_a', 'after-inspector-edit', 12);
  let history: CompositionHistoryMap = {};
  history = pushCompositionHistory(history, keyA, doc0, doc1);

  assert.deepEqual(getCompositionHistoryCounts(history, keyA), { undoCount: 1, redoCount: 0 });
  assert.deepEqual(getCompositionHistoryCounts(history, keyB), { undoCount: 0, redoCount: 0 });

  const undone = undoCompositionHistory(history, keyA, doc1);
  assert.equal(undone.nextDoc?.duration, 8);
  assert.deepEqual(getCompositionHistoryCounts(undone.map, keyA), { undoCount: 0, redoCount: 1 });

  const redone = redoCompositionHistory(undone.map, keyA, undone.nextDoc!);
  assert.equal(redone.nextDoc?.duration, 12);

  // Confirm VideoStudioStage delegates composition history & Inspector layer edits through useDirectorBridgeSync
  const bridgeSyncSrc = readSrc('studios/video/state/useDirectorBridgeSync.ts');
  assert.match(bridgeSyncSrc, /buildWorkspaceCompHistoryKey/);
  assert.match(bridgeSyncSrc, /focusedSelection\.kind === 'layer'/);
  const directorSrc = readSrc('studios/video/director/DirectorStage.tsx');
  assert.doesNotMatch(directorSrc, /const \[history, setHistory\] = useState/);
});

test('Method <-> ComboHub merge preserves sibling methods and ranks/labels method defaults cleanly', () => {
  const existing: MethodComboBinding[] = [
    { method_id: 'm_alpha', combo_hub_id: 'hub_1', is_recommended: true, sort_order: 1 },
    { method_id: 'm_beta', combo_hub_id: 'hub_2', is_recommended: false, sort_order: 1 },
  ];
  const merged = mergeMethodComboBindings(existing, 'm_alpha', [
    { method_id: 'm_alpha', combo_hub_id: 'hub_3', is_recommended: false, sort_order: 2 },
  ]);
  assert.equal(merged.length, 2);
  assert.equal(merged.some((b) => b.method_id === 'm_beta' && b.combo_hub_id === 'hub_2'), true);
  assert.equal(merged.some((b) => b.method_id === 'm_alpha' && b.combo_hub_id === 'hub_3'), true);

  const ranked = rankMethodComboBindings(
    [
      { method_id: 'm_alpha', combo_hub_id: 'hub_b', is_recommended: false, sort_order: 2 },
      { method_id: 'm_alpha', combo_hub_id: 'hub_a', is_recommended: true, sort_order: 1 },
      { method_id: 'm_beta', combo_hub_id: 'hub_x', is_recommended: true, sort_order: 1 },
    ],
    'm_alpha',
    [],
  );
  assert.deepEqual(
    ranked.map((b) => b.binding.combo_hub_id),
    ['hub_a', 'hub_b'],
  );

  const strategySrc = readSrc('stages/strategy/StrategyStage.tsx');
  assert.match(strategySrc, /做法默认组合/);
  assert.match(strategySrc, /Method default/);
});

test('Composer draft key & retry guard isolate sessions and require cross-session confirmation', () => {
  const key1 = buildComposerDraftKey({
    studioId: 'code',
    workspaceId: 'ws_1',
    employeeId: 'emp_1',
    threadId: 'thr_1',
  });
  const key2 = buildComposerDraftKey({
    studioId: 'code',
    workspaceId: 'ws_2',
    employeeId: 'emp_1',
    threadId: 'thr_1',
  });
  assert.notEqual(key1, key2);

  const retryPlan = resolveRetryDispatch(
    {
      text: 'run cargo check',
      intent: 'send',
      draftKey: key1,
      targetLabel: 'Emp1 · Alpha',
      workspaceId: 'ws_1',
      employeeId: 'emp_1',
      threadId: 'thr_1',
      run: async () => true,
    },
    '',
    'send',
    async () => false,
    {
      draftKey: key2,
      workspaceId: 'ws_2',
      employeeId: 'emp_1',
      threadId: 'thr_1',
    },
  );
  assert.equal(retryPlan.crossSessionMismatch, true);
  assert.equal(retryPlan.targetLabel, 'Emp1 · Alpha');
});

test('Uniform dirty-draft navigation guard & mobile 320-768px CSS grid placement stay enforced', () => {
  const shellNavSrc = readSrc('app/contexts/ShellNavigationContext.tsx');
  assert.match(shellNavSrc, /requestNavigation/);
  assert.match(shellNavSrc, /flushPendingNavigation/);
  assert.match(shellNavSrc, /cancelPendingNavigation/);

  const leftRailSrc = readSrc('shell/LeftRail.tsx');
  const paletteSrc = readSrc('shell/CommandPalette.tsx');
  const routerSrc = readSrc('app/CenterStageRouter.tsx');
  const strategySrc = readSrc('stages/strategy/StrategyStage.tsx');
  assert.match(leftRailSrc, /requestNavigation/);
  assert.match(paletteSrc, /requestNavigation/);
  assert.match(routerSrc, /requestNavigation/);
  assert.match(strategySrc, /cancelPendingNavigation/);

  const shellCss = readSrc('design/shell.css');
  assert.match(shellCss, /@media\s*\(\s*max-width:\s*768px\s*\)/);
  assert.match(shellCss, /\.workspace-grid\s+\.center-stage\s*\{[\s\S]*grid-column:\s*2/);
  assert.match(shellCss, /\.workspace-grid:not\(\.left-collapsed\)\s+\.left-rail\s*\{/);
});

test('React render counts stay invariant across stream_delta updates and unrelated canvas edits', async () => {
  const NavContext = React.createContext<{ activeSpace: string; lang: string }>({
    activeSpace: 'video',
    lang: 'en',
  });
  const StreamContext = React.createContext<string>('');
  const CanvasContext = React.createContext<number>(0);

  let titleBarRenders = 0;
  let centerRouterRenders = 0;
  let transcriptRenders = 0;

  const MemoTitleBar = React.memo(function MemoTitleBar() {
    titleBarRenders += 1;
    const nav = React.useContext(NavContext);
    return React.createElement('header', null, `${nav.activeSpace}-${nav.lang}`);
  });

  const MemoCenterRouter = React.memo(function MemoCenterRouter() {
    centerRouterRenders += 1;
    const nav = React.useContext(NavContext);
    return React.createElement('main', null, nav.activeSpace);
  });

  function TranscriptView() {
    transcriptRenders += 1;
    const delta = React.useContext(StreamContext);
    return React.createElement('div', null, delta);
  }

  function Harness(props: { streamText: string; canvasVersion: number; lang: string }) {
    const navValue = React.useMemo(
      () => ({ activeSpace: 'video', lang: props.lang }),
      [props.lang],
    );
    return React.createElement(
      NavContext.Provider,
      { value: navValue },
      React.createElement(
        CanvasContext.Provider,
        { value: props.canvasVersion },
        React.createElement(
          StreamContext.Provider,
          { value: props.streamText },
          React.createElement(MemoTitleBar),
          React.createElement(MemoCenterRouter),
          React.createElement(TranscriptView),
        ),
      ),
    );
  }

  // Exercise granular store & React render isolation across stream deltas and canvas ticks
  const store = createThreadMessagesStore();
  let streamTick = 0;
  for (let i = 0; i < 10; i++) {
    streamTick += 1;
    store.setMap((prev) => ({ ...prev, thr_1: [] }));
    renderToStaticMarkup(
      React.createElement(Harness, { streamText: `delta_${streamTick}`, canvasVersion: i, lang: 'en' }),
    );
  }
  assert.equal(transcriptRenders, 10);

  // Verify real DOM reconciliation via lightweight document shim + flushSync
  const { flushSync } = await import('react-dom');
  const { createRoot } = await import('react-dom/client');

  type MockNode = {
    nodeType: number;
    nodeName: string;
    textContent: string;
    children: MockNode[];
    parentNode: MockNode | null;
    ownerDocument: unknown;
    style: Record<string, string>;
    nodeValue: string | null;
    namespaceURI: string;
    appendChild: (c: MockNode) => MockNode;
    removeChild: (c: MockNode) => MockNode;
    insertBefore: (c: MockNode, ref: MockNode | null) => MockNode;
    addEventListener: () => void;
    removeEventListener: () => void;
    setAttribute: () => void;
    removeAttribute: () => void;
    hasAttribute: () => boolean;
  };
  const makeNode = (nodeType: number, nodeName: string, doc: unknown): MockNode & { tagName: string } => {
    const node: MockNode & { tagName: string } = {
      nodeType,
      nodeName,
      tagName: nodeName,
      textContent: '',
      children: [],
      parentNode: null,
      ownerDocument: doc,
      style: {},
      nodeValue: null,
      namespaceURI: 'http://www.w3.org/1999/xhtml',
      appendChild(c) {
        c.parentNode = node;
        node.children.push(c);
        return c;
      },
      removeChild(c) {
        node.children = node.children.filter((x) => x !== c);
        c.parentNode = null;
        return c;
      },
      insertBefore(c, ref) {
        c.parentNode = node;
        const idx = ref ? node.children.indexOf(ref) : -1;
        if (idx >= 0) node.children.splice(idx, 0, c);
        else node.children.push(c);
        return c;
      },
      addEventListener() {},
      removeEventListener() {},
      setAttribute() {},
      removeAttribute() {},
      hasAttribute() {
        return false;
      },
    };
    return node;
  };
  const mockDoc: Record<string, unknown> = { nodeType: 9, activeElement: null };
  mockDoc.addEventListener = () => {};
  mockDoc.removeEventListener = () => {};
  mockDoc.createElement = (tag: string) => makeNode(1, tag.toUpperCase(), mockDoc);
  mockDoc.createTextNode = (txt: string) => {
    const n = makeNode(3, '#text', mockDoc);
    n.nodeValue = txt;
    n.textContent = txt;
    return n;
  };
  mockDoc.createComment = (txt: string) => {
    const n = makeNode(8, '#comment', mockDoc);
    n.nodeValue = txt;
    return n;
  };
  const prevDoc = (globalThis as Record<string, unknown>).document;
  const prevWin = (globalThis as Record<string, unknown>).window;
  (globalThis as Record<string, unknown>).document = mockDoc;
  (globalThis as Record<string, unknown>).window = {
    document: mockDoc,
    HTMLIFrameElement: function HTMLIFrameElement() {},
  };
  try {
    titleBarRenders = 0;
    centerRouterRenders = 0;
    transcriptRenders = 0;

    const container = makeNode(1, 'DIV', mockDoc);
    const root = createRoot(container as unknown as Element);
    let updateState!: (s: { streamText: string; canvasVersion: number }) => void;

    function RootDriver() {
      const [s, setS] = React.useState({ streamText: 'init', canvasVersion: 1 });
      updateState = setS;
      return React.createElement(Harness, { ...s, lang: 'en' });
    }

    flushSync(() => root.render(React.createElement(RootDriver)));
    assert.equal(titleBarRenders, 1);
    assert.equal(centerRouterRenders, 1);
    assert.equal(transcriptRenders, 1);

    // Trigger 5 stream_delta + 5 unrelated canvas version updates
    for (let i = 1; i <= 5; i++) {
      flushSync(() => updateState({ streamText: `chunk_${i}`, canvasVersion: 1 + i }));
    }
    assert.equal(titleBarRenders, 1, 'TitleBar must NOT re-render on stream_delta/canvas edits');
    assert.equal(centerRouterRenders, 1, 'CenterStageRouter must NOT re-render on stream_delta/canvas edits');
    assert.equal(transcriptRenders, 6, 'Transcript subtree updates on stream deltas');
    flushSync(() => root.unmount());
  } finally {
    (globalThis as Record<string, unknown>).document = prevDoc;
    (globalThis as Record<string, unknown>).window = prevWin;
  }

  // Also verify memo wrapping & callback stability on real workbench sources
  const routerSrc = readSrc('app/CenterStageRouter.tsx');
  const titleBarSrc = readSrc('shell/TitleBar.tsx');
  const popoversSrc = readSrc('shell/TitleBarPopovers.tsx');
  const approvalActionsSrc = readSrc('app/hooks/useApprovalAndPoolActions.ts');
  assert.match(routerSrc, /export const CenterStageRouter = memo/);
  assert.match(titleBarSrc, /export const TitleBar = memo/);
  assert.match(popoversSrc, /export const OverviewTitleTrigger = memo/);
  assert.match(approvalActionsSrc, /paramsRef\.current = params/);
});

test('100% English localization across shell navigation, TitleBar activity, approval drawer, code studio, composer & document modal', () => {
  // Check i18n dictionary en entries have zero CJK characters
  const cjkRe = /[\u4e00-\u9fff]/;
  for (const [key, value] of Object.entries(TRANSLATIONS.en)) {
    if (key === 'settings.langZh') continue; // intentional autonym
    assert.equal(cjkRe.test(value), false, `TRANSLATIONS.en['${key}'] must not contain CJK: ${value}`);
  }
  for (const plugin of LEFT_PLUGIN_STACK) {
    assert.equal(cjkRe.test(plugin.labelEn), false, `Plugin labelEn contains CJK: ${plugin.labelEn}`);
    assert.equal(cjkRe.test(plugin.descriptionEn), false, `Plugin descriptionEn contains CJK: ${plugin.descriptionEn}`);
  }

  // Ensure key components do NOT leave unguarded Chinese string literals outside zh branches/comments
  const componentFiles = [
    'shell/TitleBar.tsx',
    'shell/LeftRail.tsx',
    'shell/PendingAttentionDrawer.tsx',
    'shell/Composer.tsx',
    'shell/right-rail/DirectorAssistantPane.tsx',
    'studios/code/CodeStudioStage.tsx',
    'studios/code/CodeRightInspector.tsx',
    'studios/code/CodeDockPanels.tsx',
    'studios/code/CodeLaunchBar.tsx',
    'app/CenterStageRouter.tsx',
  ];
  for (const rel of componentFiles) {
    const src = readSrc(rel);
    const lines = src.split(/\r?\n/);
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i]!;
      const trimmed = line.trim();
      if (!cjkRe.test(trimmed)) continue;
      if (trimmed.startsWith('//') || trimmed.startsWith('*') || trimmed.startsWith('/*')) continue;
      if (/^['"][^'"]+['"]:\s*['"][^'"]+['"],?$/.test(trimmed)) continue; // CARD_LABEL_EN lookup table key
      if (trimmed.includes("'自动匹配'") && trimmed.includes("'Auto'")) continue; // sentinel comparison
      const windowCtx = lines.slice(Math.max(0, i - 14), Math.min(lines.length, i + 4)).join('\n');
      const hasEnBranch =
        /isEn|lang\s*===|locale\s*===|\ben\s*:|labelEn|descriptionEn|zh\s*:|t\(|EN\b/.test(windowCtx) ||
        /humanize|TRACK_MODES/.test(windowCtx);
      assert.ok(
        hasEnBranch,
        `${rel}:${i + 1} appears to have unlocalized Chinese UI text without en fallback: ${trimmed}`,
      );
    }
  }

  const activity = deduplicateWorkspaceActivity({
    summary: {
      subagentsCount: 1,
      reviewStats: { additions: 5, deletions: 2 },
      filesCount: 1,
      terminalCount: 1,
      tasksCount: 1,
      activeTaskIds: ['t1'],
      artifactsCount: 1,
      items: [{ id: 'i1', category: 'task', title: 'Build API', meta: 'Running' }],
    },
    runningTasks: [],
    runningTaskIds: [],
    activeWorkspaceId: 'ws_1',
    threadWorkspaceById: new Map(),
  });
  assert.equal(activity.hasContent, true);
});

test('PendingAttentionDrawer locks sibling actions while busy and computes next focus target cleanly', () => {
  const before = [{ id: 'c1' }, { id: 'c2' }, { id: 'c3' }];
  assert.equal(resolveNextAttentionFocusId(before, 'c1', [{ id: 'c2' }, { id: 'c3' }]), 'c2');
  assert.equal(resolveNextAttentionFocusId(before, 'c3', [{ id: 'c1' }, { id: 'c2' }]), 'c2');
  assert.equal(resolveNextAttentionFocusId([{ id: 'c1' }], 'c1', []), null);

  const drawerSrc = readSrc('shell/PendingAttentionDrawer.tsx');
  assert.match(drawerSrc, /const globalLocked = busyId !== null/);
  assert.match(drawerSrc, /disabled=\{globalLocked\}/);
  assert.match(drawerSrc, /resolveNextAttentionFocusId/);
});

test('Contract parity: cooldown retains full Adaptive [S, B] chain, switchTrack pin/unpin parity, role_overrides, StudioDescriptor slots & dynamic protocols', async () => {
  // 1. Cooldown keeps [S, B] adaptive chain and selects fallback inside Hub chain
  const epS = makeEndpoint('ep_s', 'pool_s', {
    cooldown_until_ms: 9_999_999_999_999,
  });
  const epB = makeEndpoint('ep_b', 'pool_b', { models: ['gpt-6.2-astra'] });
  const cascade = resolveConfigCascade({
    endpoints: [epS, epB],
    globalAutoSubstitute: true,
    roleRoutes: [
      { role_id: 'rust_architect', studio_id: 'code', primary_pool_id: 'pool_s', fallback_pool_ids: ['pool_b'] },
    ],
    comboHubs: [
      {
        id: 'hub_sb',
        name: 'S->B Hub',
        description: '',
        primary_track: {
          track: 'adaptive',
          pool_chain: ['pool_s', 'pool_b'],
          model: 'gpt-6.2-astra',
          reasoning_effort: 'high',
        },
        step_assignments: [],
        param_priority: 'role',
        is_builtin: false,
        created_at_ms: 1,
        updated_at_ms: 1,
      } satisfies ComboHubRecord,
    ],
    methodComboBindings: [],
    thread: {
      studio_id: 'code',
      role_id: 'rust_architect',
      combo_hub_id: 'hub_sb',
      track: {
        track: 'adaptive',
        pool_chain: ['pool_s', 'pool_b'],
        model: 'gpt-6.2-astra',
        reasoning_effort: 'high',
      },
    },
  });
  assert.equal(cascade.effectiveTrack.track, 'adaptive');
  assert.deepEqual(
    cascade.effectiveTrack.track === 'adaptive' ? cascade.effectiveTrack.pool_chain : [],
    ['pool_s', 'pool_b'],
  );
  assert.equal(cascade.substitutedFrom, '↪ 替补 pool_s -> pool_b');

  // 2. switchTrack preview parity: missing thread -> not_found, pin conflict -> conflict, unpin -> matrix
  resetPreviewSimulation();
  await assert.rejects(
    () =>
      switchTrack('thr_does_not_exist', {
        track: 'adaptive',
        pool_chain: ['pool_codex_oauth'],
        model: null,
        reasoning_effort: null,
      }),
    (err: unknown) => err instanceof KernelCommandError && err.code === 'not_found',
  );

  await switchThreadComboHub(
    'thr_code_wt1',
    null,
    undefined,
    { mode: 'pinned', pool_id: 'pool_codex_oauth' },
    'pool_codex_oauth',
  );
  await assert.rejects(
    () =>
      switchTrack('thr_code_wt1', {
        track: 'adaptive',
        pool_chain: ['pool_codex_oauth', 'pool_api_sticky'],
        model: 'gpt-5.4',
        reasoning_effort: 'high',
      }),
    (err: unknown) =>
      err instanceof KernelCommandError &&
      err.code === 'conflict' &&
      /pinned_pool_conflict/.test(err.message),
  );
  const unpinned = await switchTrack(
    'thr_code_wt1',
    {
      track: 'adaptive',
      pool_chain: ['pool_codex_oauth', 'pool_api_sticky'],
      model: 'gpt-5.4',
      reasoning_effort: 'high',
    },
    true,
  );
  assert.equal(unpinned.pinned_pool_id, null);
  assert.deepEqual(unpinned.usage_priority, { mode: 'matrix' });

  // 3. UpsertUnifiedMethod preserves role_overrides by default & clears when clear_role_overrides=true
  assert.deepEqual(
    buildMethodRoleOverrideFields(
      [{ role_id: 'rust_architect', pool_id: 'pool_1' }],
      false,
    ),
    { role_overrides: [{ role_id: 'rust_architect', pool_id: 'pool_1' }] },
  );
  assert.deepEqual(
    buildMethodRoleOverrideFields(
      [{ role_id: 'rust_architect', pool_id: 'pool_1' }],
      true,
    ),
    { clear_role_overrides: true },
  );

  const catalogBefore = await listUnifiedMethods();
  const baseMethod = catalogBefore[0]!;
  await upsertUnifiedMethod({
    id: 'method_override_test',
    title: 'Override Preserve Test',
    scope: 'code',
    steps_json: baseMethod.versions[0]!.steps.map((s) => ({ ...s })),
    gates_json: baseMethod.versions[0]!.gates.map((g) => ({ ...g })),
    role_overrides: [{ role_id: 'rust_architect', pool_id: 'pool_codex_oauth' }],
  });
  const preserved = await upsertUnifiedMethod({
    id: 'method_override_test',
    title: 'Override Preserve Test v2',
    scope: 'code',
    steps_json: baseMethod.versions[0]!.steps.map((s) => ({ ...s })),
    gates_json: baseMethod.versions[0]!.gates.map((g) => ({ ...g })),
  });
  const latestPreservedVer = preserved.versions.at(-1)!;
  assert.equal(latestPreservedVer.role_overrides?.length, 1);

  const cleared = await upsertUnifiedMethod({
    id: 'method_override_test',
    title: 'Override Preserve Test v3',
    scope: 'code',
    steps_json: baseMethod.versions[0]!.steps.map((s) => ({ ...s })),
    gates_json: baseMethod.versions[0]!.gates.map((g) => ({ ...g })),
    clear_role_overrides: true,
  });
  const latestClearedVer = cleared.versions.at(-1)!;
  assert.deepEqual(latestClearedVer.role_overrides ?? [], []);

  // 4. Extensible StudioDescriptorRegistry custom 3rd Studio + leftSlot/rightSlot rendering
  const disposeResearch = registerStudioDescriptor({
    id: 'research',
    labelZh: '研究实验室',
    labelEn: 'Research Studio',
    crumbRootZh: '研究实验室',
    crumbRootEn: 'Research',
    renderCenterStage: () => React.createElement('div', null, 'Center Research'),
    renderLeftSlot: () => React.createElement('div', null, 'Left Research Slot'),
    renderRightSlot: () => React.createElement('div', null, 'Right Research Slot'),
  });
  try {
    const desc = getStudioDescriptor('research');
    assert.ok(desc);
    assert.match(renderToStaticMarkup(desc!.renderLeftSlot!({ studioId: 'research', kernelConnected: true }) as React.ReactElement), /Left Research Slot/);
    assert.match(renderToStaticMarkup(desc!.renderRightSlot!({ studioId: 'research', kernelConnected: true }) as React.ReactElement), /Right Research Slot/);
  } finally {
    disposeResearch();
  }

  // 5. Dynamic LLM & CLI protocol options driven by BootstrapState descriptors
  assert.ok(Array.isArray(EMPTY_BOOTSTRAP_STATE.llm_protocol_descriptors));
  assert.ok(Array.isArray(EMPTY_BOOTSTRAP_STATE.cli_protocol_descriptors));
  const llmOpts = buildLlmProtocolOptions({
    descriptors: [
      {
        id: 'vertex_ai',
        display_name: 'Google Vertex AI',
        wire_family: 'google_generative_ai',
        supports_responses: false,
        is_builtin: false,
      },
    ],
    lang: 'en',
  });
  assert.equal(llmOpts.some((o) => o.value === 'vertex_ai' && o.label === 'Google Vertex AI'), true);

  const cliOpts = buildCliProtocolOptions({
    descriptors: [
      {
        id: 'mcp_stdio_v2',
        display_name: 'MCP Stdio v2',
        transport: 'stdio_jsonrpc',
        is_builtin: false,
      },
    ],
    lang: 'en',
  });
  assert.equal(cliOpts.some((o) => o.value === 'mcp_stdio_v2' && o.label === 'MCP Stdio v2'), true);
});
