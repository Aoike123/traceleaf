/**
 * Memoized derived telemetry, Map/Set lookups, and active playbook binding selectors for App.
 */
import { useMemo } from 'react';
import type {
  AttentionItem,
  ContextBreakdown,
  LlmCallTelemetry,
  McnAccount,
  PlaybookRun,
  ScopeBinding,
  UnifiedMethod,
} from '../contracts/os.ts';
import {
  buildTauriHistoryFixture,
  buildTauriOverviewFixture,
  deriveTauriCostMetrics,
  mapAttentionToApprovalCards,
  type RuntimeBridgeInfo,
  type TauriHistoryFixture,
  type TauriOverviewFixture,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../lib/bridge.ts';
import type { PreviewAppState } from '../lib/preview-data.ts';
import { summarizeCostAttribution } from '../lib/telemetry-math.ts';
import { useStepBindings } from '../lib/use-playbooks.ts';
import type {
  OverviewFixture,
  VideoCanvasNode,
  VideoProjectEntry,
  WorkspaceFixtures,
} from '../lib/workspace-fixtures.ts';

export interface UseDerivedTelemetryParams {
  bridge: RuntimeBridgeInfo;
  fixture: WorkspaceFixtures;
  state: PreviewAppState;
  tauriTelemetry: TelemetryOverview | null;
  tauriThreads: ThreadSummary[] | null;
  tauriWorkspaces: WorkspaceSummary[];
  tauriRuntimeCalls: LlmCallTelemetry[];
  tauriContextByThread: Record<string, ContextBreakdown>;
  activeThreadId: string | null;
  pendingItems: AttentionItem[] | undefined;
  resolvedApprovals: Record<string, string>;
  runningTaskIds: string[];
  focusedVideoNodeId: string;
  activeVideoProjectId: string;
  worktree: string;
  lastStudio: 'video' | 'code';
  codeRuns: Record<string, PlaybookRun>;
  accountsData: McnAccount[] | undefined;
  methodsData: UnifiedMethod[] | undefined;
  cleanedIds: string[];
  refreshTick: number;
}

export function useDerivedTelemetry({
  bridge,
  fixture,
  state,
  tauriTelemetry,
  tauriThreads,
  tauriWorkspaces,
  tauriRuntimeCalls,
  tauriContextByThread,
  activeThreadId,
  pendingItems,
  resolvedApprovals,
  runningTaskIds,
  focusedVideoNodeId,
  activeVideoProjectId,
  worktree,
  lastStudio,
  codeRuns,
  accountsData,
  methodsData,
  cleanedIds,
  refreshTick,
}: UseDerivedTelemetryParams) {
  const attribution = useMemo(
    () => summarizeCostAttribution(state.llmCalls, state.mediaJobs, 'all'),
    [state.llmCalls, state.mediaJobs, refreshTick],
  );
  const tauriMetrics = useMemo(
    () => (tauriTelemetry ? deriveTauriCostMetrics(tauriTelemetry) : null),
    [tauriTelemetry],
  );
  const approvalCards = useMemo(
    () => mapAttentionToApprovalCards(pendingItems ?? []),
    [pendingItems],
  );

  const liveCostUsd =
    bridge.mode === 'tauri'
      ? (tauriMetrics?.liveCostUsd ?? 0)
      : attribution.company.total_cost_usd + 0.76;

  const pendingCount = useMemo(
    () => approvalCards.filter((card) => !resolvedApprovals[card.id]).length,
    [approvalCards, resolvedApprovals],
  );

  const parallelCount = useMemo(
    () =>
      bridge.mode === 'tauri'
        ? (tauriThreads ?? []).filter((t) => t.status === 'running' && !t.archived).length
        : runningTaskIds.length,
    [bridge.mode, tauriThreads, runningTaskIds],
  );

  const activeTauriThread = useMemo(() => {
    if (bridge.mode !== 'tauri' || !tauriThreads || tauriThreads.length === 0) return null;
    if (activeThreadId) {
      const matched = tauriThreads.find((t) => t.id === activeThreadId && !t.archived);
      if (matched) return matched;
    }
    return tauriThreads.find((t) => !t.archived) ?? tauriThreads[0] ?? null;
  }, [bridge.mode, tauriThreads, activeThreadId]);

  const callsByThread = useMemo(() => {
    const map = new Map<string, LlmCallTelemetry[]>();
    for (const c of tauriRuntimeCalls) {
      const list = map.get(c.thread_id);
      if (list) list.push(c);
      else map.set(c.thread_id, [c]);
    }
    return map;
  }, [tauriRuntimeCalls]);

  const overviewMetrics = useMemo<OverviewFixture | TauriOverviewFixture>(() => {
    if (bridge.mode !== 'tauri') {
      return fixture.overview;
    }
    const scopedThreadId = activeTauriThread?.id ?? activeThreadId;
    const threadCalls = scopedThreadId ? callsByThread.get(scopedThreadId) ?? [] : [];
    const contextBreakdown = scopedThreadId ? tauriContextByThread[scopedThreadId] ?? null : null;
    return buildTauriOverviewFixture(tauriTelemetry, {
      activeThread: activeTauriThread,
      threadCalls,
      contextBreakdown,
    });
  }, [
    bridge.mode,
    fixture.overview,
    tauriTelemetry,
    activeTauriThread,
    activeThreadId,
    callsByThread,
    tauriContextByThread,
  ]);

  const tauriHistoryMetrics = useMemo<TauriHistoryFixture | undefined>(() => {
    if (bridge.mode !== 'tauri') return undefined;
    return buildTauriHistoryFixture(tauriTelemetry, {
      threads: tauriThreads,
      calls: tauriRuntimeCalls,
    });
  }, [bridge.mode, tauriTelemetry, tauriThreads, tauriRuntimeCalls]);

  const videoNodeById = useMemo(
    () => new Map(fixture.video.nodes.map((n) => [n.id, n])),
    [fixture.video.nodes],
  );
  const videoProjectById = useMemo(
    () => new Map(fixture.leftRail.videoProjects.map((p) => [p.id, p])),
    [fixture.leftRail.videoProjects],
  );
  const focusedVideoNode: VideoCanvasNode =
    videoNodeById.get(focusedVideoNodeId) ?? fixture.video.nodes[0];
  const activeVideoProject: VideoProjectEntry =
    videoProjectById.get(activeVideoProjectId) ?? fixture.leftRail.videoProjects[0];

  const codeWorkspaceId = useMemo(
    () => tauriWorkspaces.find((ws) => ws.studio_id === 'code')?.id ?? 'ws_code_meridian',
    [tauriWorkspaces],
  );
  const codeScope = useMemo<ScopeBinding>(
    () => ({ kind: 'workspace', id: codeWorkspaceId, tier_id: 'balanced' }),
    [codeWorkspaceId],
  );

  const { videoAccount, videoRun } = useMemo(() => {
    for (const acct of accountsData ?? []) {
      const slot = acct.calendar.find((s) => s.project_id === activeVideoProject.id);
      if (slot) return { videoAccount: acct, videoRun: slot.run };
    }
    return { videoAccount: undefined, videoRun: undefined };
  }, [accountsData, activeVideoProject.id]);

  const currentRun = lastStudio === 'code' ? codeRuns[worktree] : videoRun;
  const currentMethod = useMemo(
    () => methodsData?.find((m) => m.id === currentRun?.method_id),
    [methodsData, currentRun?.method_id],
  );
  const currentVersion = useMemo(
    () => currentMethod?.versions.find((v) => v.version === currentRun?.version),
    [currentMethod, currentRun?.version],
  );
  const currentStep = useMemo(
    () => currentVersion?.steps.find((s) => s.id === currentRun?.step_id),
    [currentVersion, currentRun?.step_id],
  );
  const bindings = useStepBindings(
    currentMethod?.id,
    currentVersion,
    currentRun?.scope,
    currentRun?.run_override,
  );
  const currentBinding = currentStep && bindings.data?.[currentStep.id];

  const cacheBytes = useMemo(() => {
    const cleanedSet = new Set(cleanedIds);
    let freed = 0;
    for (const item of fixture.cleanup) {
      if (cleanedSet.has(item.id)) freed += item.bytesMb;
    }
    return fixture.leftRail.cacheBytes - freed;
  }, [fixture.leftRail.cacheBytes, fixture.cleanup, cleanedIds]);

  const poolOptions = useMemo(() => {
    const pools = new Set<string>(Object.keys(state.poolStrategies));
    for (const ep of state.endpoints) {
      if (ep.pool_id) pools.add(ep.pool_id);
    }
    for (const route of state.roleRoutes) {
      if (route.primary_pool_id) pools.add(route.primary_pool_id);
      for (const fallbackId of route.fallback_pool_ids) {
        if (fallbackId) pools.add(fallbackId);
      }
    }
    return Array.from(pools);
  }, [state.endpoints, state.poolStrategies, state.roleRoutes]);
  const worktreeDiffs = useMemo(
    () => fixture.codeDiffs.filter((file) => file.worktree_id === worktree),
    [fixture.codeDiffs, worktree],
  );

  return {
    approvalCards,
    liveCostUsd,
    pendingCount,
    parallelCount,
    overviewMetrics,
    tauriHistoryMetrics,
    focusedVideoNode,
    activeVideoProject,
    codeScope,
    videoAccount,
    videoRun,
    currentRun,
    currentMethod,
    currentVersion,
    currentStep,
    bindings,
    currentBinding,
    cacheBytes,
    poolOptions,
    worktreeDiffs,
  };
}
