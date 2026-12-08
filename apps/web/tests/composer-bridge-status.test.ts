import assert from 'node:assert/strict';
import test from 'node:test';
import type { ResolvedCascadeResult } from '../src/app/hooks/trackResolution.ts';
import type { ExecutionTrack, ResolvedConfigContext } from '../src/contracts/os.ts';
import {
  detectBridgeStatus,
  probePoolEndpoint,
} from '../src/lib/bridge.ts';
import { getPreviewKernelState } from '../src/lib/bridge/core.ts';
import { t } from '../src/lib/i18n.ts';
import {
  computeComposerPopoverPosition,
  deriveComposerPillMeta,
  formatCascadeSourceLabel,
} from '../src/shell/composerMeta.ts';
import {
  deduplicateWorkspaceActivity,
  describeBridgeStatus,
  isLiveBrowserSessionVisible,
  resolveBrowserTriggerAction,
} from '../src/shell/shellTelemetryHelpers.ts';
import { ExternalSeedCodeAdapter } from '../src/studios/code/ports/codeStudioPort.ts';

function makeTrack(overrides: Partial<ExecutionTrack> = {}): ExecutionTrack {
  return {
    track: 'adaptive',
    pool_chain: ['pool-a'],
    model: 'claude-3-7-sonnet',
    reasoning_effort: 'high',
    ...overrides,
  } as ExecutionTrack;
}

function makeCascade(
  contextOverrides: Partial<ResolvedConfigContext> = {},
  trackOverrides: Partial<ExecutionTrack> = {},
): ResolvedCascadeResult {
  const effectiveTrack = makeTrack(trackOverrides);
  const context: ResolvedConfigContext = {
    combo_hub_id: 'hub-default',
    combo_hub_source: 'employee',
    usage_priority_source: 'employee',
    pinned_account_source: 'global',
    missing_combo_hub: null,
    overrides_applied: [],
    substituted_from: null,
    clamped_effort: null,
    ...contextOverrides,
  };
  return {
    context,
    activeHub: null,
    effectiveUsagePriority: { mode: 'matrix' },
    effectivePinnedPoolId: null,
    effectiveParamPriority: 'role',
    executionBaseline: 'lean',
    effectiveTrack,
    substitutedFrom: null,
  };
}

test('Composer source badges and revert flags distinguish inherited vs thread overrides', () => {
  assert.equal(formatCascadeSourceLabel('thread'), '会话热覆盖');
  assert.equal(formatCascadeSourceLabel('employee'), '员工默认');
  assert.equal(formatCascadeSourceLabel('method'), '做法推荐');
  assert.equal(formatCascadeSourceLabel('global'), '全局');

  const employeeCascade = makeCascade({ combo_hub_source: 'employee' });
  const inheritedMeta = deriveComposerPillMeta({
    thread: {
      id: 'th-1',
      track: makeTrack(),
      combo_hub_id: null,
      usage_priority_explicit: false,
      pinned_pool_id: null,
    },
    activeCascade: employeeCascade,
    inheritedCascade: employeeCascade,
    model: 'claude-3-7-sonnet',
    effort: 'high',
    preferredTrackMode: null,
  });

  assert.equal(inheritedMeta.isPendingNewThread, false);
  assert.equal(inheritedMeta.hub.sourceLabel, '员工默认');
  assert.equal(inheritedMeta.hub.canRevert, false);
  assert.equal(inheritedMeta.track.sourceLabel, '员工默认');
  assert.equal(inheritedMeta.track.canRevert, false);
  assert.equal(inheritedMeta.effort.sourceLabel, '员工默认');
  assert.equal(inheritedMeta.effort.canRevert, false);

  const threadOverrideCascade = makeCascade({
    combo_hub_source: 'thread',
    pinned_account_source: 'thread',
  });
  const overriddenMeta = deriveComposerPillMeta({
    thread: {
      id: 'th-1',
      track: makeTrack({
        track: 'native',
        pool_id: 'pool-a',
        model: 'gpt-4o',
        reasoning_effort: 'max',
      }),
      combo_hub_id: 'hub-override',
      usage_priority_explicit: true,
      pinned_pool_id: 'pool-a',
    },
    activeCascade: threadOverrideCascade,
    inheritedCascade: employeeCascade,
    model: 'gpt-4o',
    effort: 'max',
    preferredTrackMode: { mode: 'native' },
  });

  assert.equal(overriddenMeta.hub.sourceLabel, '会话热覆盖');
  assert.equal(overriddenMeta.hub.canRevert, true);
  assert.equal(overriddenMeta.track.sourceLabel, '会话热覆盖');
  assert.equal(overriddenMeta.track.canRevert, true);
  assert.equal(overriddenMeta.effort.sourceLabel, '会话热覆盖');
  assert.equal(overriddenMeta.effort.canRevert, true);

  const pendingThreadMeta = deriveComposerPillMeta({
    thread: null,
    activeCascade: makeCascade({ combo_hub_source: 'method' }),
    inheritedCascade: makeCascade({ combo_hub_source: 'method' }),
    model: 'claude-3-7-sonnet',
    effort: 'low',
    preferredTrackMode: null,
    pendingComboHubId: 'hub-pending',
  });

  assert.equal(pendingThreadMeta.isPendingNewThread, true);
  assert.equal(pendingThreadMeta.hub.sourceLabel, '会话热覆盖');
  assert.equal(pendingThreadMeta.hub.canRevert, true);
  assert.equal(pendingThreadMeta.effort.sourceLabel, '会话热覆盖');
  assert.equal(pendingThreadMeta.effort.canRevert, true);
});

test('Composer portal popover clamps within narrow right-rail viewport and flips below when tight above', () => {
  // Narrow 368px right rail inside a 1280x800 viewport near bottom-right corner
  const rightRailPos = computeComposerPopoverPosition(
    { left: 1090, top: 720, right: 1250, bottom: 746, width: 160, height: 26 },
    { width: 320, height: 340 },
    { width: 1280, height: 800 },
  );

  assert.equal(rightRailPos.placement, 'above');
  assert.ok(rightRailPos.left >= 12);
  assert.ok(rightRailPos.left + rightRailPos.width <= 1280 - 12);
  assert.ok(rightRailPos.top >= 12);

  // Near top edge -> flips below so header is never clipped above viewport
  const topFlipPos = computeComposerPopoverPosition(
    { left: 930, top: 56, right: 1060, bottom: 82, width: 130, height: 26 },
    { width: 320, height: 320 },
    { width: 1280, height: 800 },
  );

  assert.equal(topFlipPos.placement, 'below');
  assert.match(topFlipPos.transformOrigin, /^top /);
  assert.ok(topFlipPos.top >= 82);
});

test('Dual overview labels are distinct and workspace activity deduplicates task and thread IDs', () => {
  assert.equal(t('zh', 'rtab.overview'), '成本与额度');
  assert.equal(t('en', 'rtab.overview'), 'Cost & Quota');
  assert.equal(t('zh', 'titlebar.openOverview'), '查看当前成本与额度');
  assert.notEqual(t('zh', 'rtab.overview'), '概览');

  const deduped = deduplicateWorkspaceActivity({
    summary: {
      tasksCount: 1,
      subagentsCount: 0,
      filesCount: 2,
      terminalCount: 1,
      artifactsCount: 0,
      activeTaskIds: ['th-code-1'],
      items: [
        { id: 'task:th-code-1', category: 'task', title: '代码主线程', meta: '运行中' },
        { id: 'diff:src/app.ts', category: 'review', title: 'src/app.ts', meta: '+12 -3' },
        { id: 'diff:src/app.ts', category: 'review', title: 'src/app.ts', meta: '+12 -3' },
      ],
    },
    runningTasks: [{ id: 'th-code-1', title: '代码主线程', subtitle: '执行中' }],
    runningTaskIds: ['th-code-1', 'th-side-2'],
  });

  assert.deepEqual(deduped.activeTaskIds, ['th-code-1', 'th-side-2']);
  assert.equal(deduped.taskCount, 2);
  assert.equal(deduped.items.length, 2);
  assert.equal(deduped.hasContent, true);

  const empty = deduplicateWorkspaceActivity({
    summary: null,
    runningTasks: [],
    runningTaskIds: [],
  });
  assert.equal(empty.hasContent, false);
  assert.equal(empty.taskCount, 0);
  assert.equal(empty.items.length, 0);
});

test('bridgeStatus separates connecting/connected/preview/error and preview probes + shell label [模拟预览]', async () => {
  assert.equal(detectBridgeStatus(), 'preview');
  assert.equal(detectBridgeStatus('tauri'), 'connecting');
  assert.equal(describeBridgeStatus('connecting').label, '正在连接内核…');
  assert.equal(describeBridgeStatus('connected').label, '内核已连接');
  assert.equal(describeBridgeStatus('preview').label, '预览模式');
  assert.equal(describeBridgeStatus('preview').title, '浏览器预览模式（未连接桌面内核）');
  assert.equal(describeBridgeStatus('error', 'handshake timeout').title, 'handshake timeout');

  const firstEndpointId = getPreviewKernelState().endpoints[0]?.id ?? 'ep-preview-test';
  const probe = await probePoolEndpoint(firstEndpointId);
  assert.match(probe.message, /\[模拟预览\]/);
  const missingProbe = await probePoolEndpoint('ep-missing-preview');
  assert.equal(missingProbe.ok, false);
  assert.match(missingProbe.message, /\[模拟预览\]/);

  const adapter = new ExternalSeedCodeAdapter();
  const ctx = {
    workspace_id: 'ws-test',
    studio_id: 'code',
    thread_id: 'th-test',
    root_path: '/repo/demo',
    role_id: 'rust_architect',
  };

  const simStatus = await adapter.runShell(ctx, 'git status');
  assert.equal(simStatus.exit_code, 0);
  assert.match(simStatus.stdout, /\[模拟预览\]/);

  const unsimulated = await adapter.runShell(ctx, 'cargo test --workspace');
  assert.notEqual(unsimulated.exit_code, 0);
  assert.equal(unsimulated.exit_code, 127);
  assert.match(unsimulated.stderr, /\[模拟预览\]/);
});

test('Inline browser trigger separates session inspection from explicit human takeover', () => {
  assert.equal(resolveBrowserTriggerAction(false), 'inspect_session');
  assert.equal(resolveBrowserTriggerAction(true), 'collapse');
  assert.equal(isLiveBrowserSessionVisible(null, false), false);
  assert.equal(
    isLiveBrowserSessionVisible(
      {
        session_id: 'bs-1',
        thread_id: 'th-1',
        mode: 'agent',
        url: 'about:blank',
        title: '',
        loading: false,
        visible: true,
        interactive: false,
        handoff_reason: null,
        frame_data_url: null,
        frame_width: 1280,
        frame_height: 800,
        cursor: null,
        pending_approval: null,
        updated_at_ms: 0,
      },
      false,
    ),
    false,
  );
});
