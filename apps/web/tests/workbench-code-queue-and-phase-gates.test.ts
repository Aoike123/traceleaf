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
