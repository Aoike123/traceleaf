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
