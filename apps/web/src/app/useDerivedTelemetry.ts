/**
 * Memoized derived telemetry, Map/Set lookups, and active playbook binding selectors for App.
 * Zero hardcoded mock fixtures and zero synthetic telemetry offsets.
 */
import { useMemo } from 'react';
import type {
  AttentionItem,
  CleanupItemViewData,
  ContextBreakdown,
  EmployeeRecord,
  LlmCallTelemetry,
  McnAccount,
  MediaJobTelemetry,
  PlaybookRun,
  PoolEndpoint,
  QuotaCycleSnapshot,
  RoleRoute,
  RoutingStrategy,
  RunningTaskSeed,
  ScopeBinding,
  StudioId,
  ThreadRecord,
  UnifiedMethod,
  VideoProjectEntry,
} from '../contracts/os.ts';
import { isLegacySystemInboxThread, selectScopedThread } from './hooks/threadStreamingReducer.ts';
import {
  buildTauriHistoryFixture,
  buildTauriOverviewFixture,
  deriveTauriCostMetrics,
  mapAttentionToApprovalCards,
  type RuntimeBridgeInfo,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../lib/bridge.ts';
import { humanizePoolId, humanizeRoleId } from '../lib/humanize.ts';
import { summarizeCostAttribution } from '../lib/telemetry-math.ts';
import {
  EMPTY_HISTORY_MODEL,
  EMPTY_OVERVIEW_MODEL,
  EMPTY_QUOTA_MODEL,
  type HistoryTelemetryModel,
  type OverviewTelemetryModel,
  type QuotaTelemetryModel,
} from '../lib/telemetry-models.ts';
import { useStepBindings } from '../lib/use-playbooks.ts';

export interface UseDerivedTelemetryParams {
  bridge: RuntimeBridgeInfo;
  llmCalls: LlmCallTelemetry[];
  mediaJobs: MediaJobTelemetry[];
  endpoints: PoolEndpoint[];
  roleRoutes: RoleRoute[];
  poolStrategies: Record<string, RoutingStrategy>;
  threads: ThreadRecord[];
  seedOverview: OverviewTelemetryModel;
  seedQuota: QuotaTelemetryModel;
  seedHistory: HistoryTelemetryModel;
  cleanupItems: CleanupItemViewData[];
  baseCacheBytes: number;
  tauriTelemetry: TelemetryOverview | null;
  quotaCycles: QuotaCycleSnapshot[];
  tauriThreads: ThreadSummary[] | null;
  tauriWorkspaces: WorkspaceSummary[];
  tauriRuntimeCalls: LlmCallTelemetry[];
  tauriContextByThread: Record<string, ContextBreakdown>;
  activeThreadId: string | null;
  activeEmployeeId?: string | null;
  activeEmployeeRoleId?: string | null;
  activeCodeWorkspaceId?: string;
  employees?: EmployeeRecord[];
  pendingItems: AttentionItem[] | undefined;
  resolvedApprovals: Record<string, string>;
  runningTaskIds: string[];
  activeVideoProjectId: string;
  videoProjects: VideoProjectEntry[];
  worktree: string;
  lastStudio: StudioId;
  codeRuns: Record<string, PlaybookRun>;
  accountsData: McnAccount[] | undefined;
  methodsData: UnifiedMethod[] | undefined;
  activeProjectMethodId?: string | null;
  cleanedIds: string[];
  refreshTick: number;
}

const EMPTY_VIDEO_PROJECT: VideoProjectEntry = {
  id: 'empty',
  label: '未选择视频项目',
  meta: '00:00',
  pulsing: false,
  subtitle: '等待加载',
  durationSec: 0,
  shots: [],
};

function buildTauriQuotaModel(
  cycles: QuotaCycleSnapshot[],
  endpoints: PoolEndpoint[],
): QuotaTelemetryModel {
  if (cycles.length === 0) return EMPTY_QUOTA_MODEL;
  const now = Date.now();
  const byPool = new Map<string, QuotaCycleSnapshot[]>();
  for (const cycle of cycles) {
    const list = byPool.get(cycle.pool_id);
    if (list) list.push(cycle);
    else byPool.set(cycle.pool_id, [cycle]);
  }

  const pools = Array.from(byPool.entries()).map(([poolId, poolCycles]) => ({
    id: poolId,
    label: humanizePoolId(poolId),
    limits: poolCycles.map((c) => {
      const remainingFraction = Math.max(0, Math.min(1, 1 - c.peak_used_fraction));
      const usedPct = Math.round(Math.max(0, Math.min(1, c.peak_used_fraction)) * 100);
      const minsLeft = Math.max(0, Math.round((c.resets_at_ms - now) / 60_000));
      const resetsIn =
        minsLeft >= 60
          ? `${Math.floor(minsLeft / 60)}小时${minsLeft % 60}分后重置`
          : `${minsLeft}分后重置`;
      return {
        id: c.id,
        label: `${c.window_kind === 'five_hour' ? '5 小时限额' : '每周限额'} · 已用 ${usedPct}%`,
        usedPct,
        resetsIn,
        remainingFraction,
        spentUsd: c.implied_value_usd ?? undefined,
      };
    }),
  }));

  const avgRemaining =
    cycles.reduce((acc, c) => acc + Math.max(0, 1 - c.peak_used_fraction), 0) / cycles.length;
  const usedPct = Math.round((1 - avgRemaining) * 100);
  const remainingPct = Math.round(avgRemaining * 100);

  const cyclePoints = cycles
    .map((cycle) => ({
      cycleId: cycle.id,
      date: cycle.ended_at_ms ?? cycle.resets_at_ms,
      spentUsd: (cycle.implied_value_usd ?? 0) * Math.max(0, Math.min(1, cycle.peak_used_fraction)),
    }))
    .sort((a, b) => a.date - b.date);
  const peakUsd = cyclePoints.reduce((peak, point) => Math.max(peak, point.spentUsd), 0);
  const buildRange = (days: number): QuotaTelemetryModel['ranges']['month'] => {
    const points = cyclePoints.filter((point) => point.date >= now - days * 86_400_000);
    const currentUsd = points.at(-1)?.spentUsd ?? 0;
    const previousUsd = points.at(-2)?.spentUsd ?? 0;
    const deltaPct = previousUsd > 0 ? Math.round((currentUsd / previousUsd - 1) * 100) : 0;
    return {
      columns: points.map((point) => {
        const bars = peakUsd > 0 ? Math.ceil((point.spentUsd / peakUsd) * 3) : 0;
        const fill = 'var(--accent)';
        return {
          id: point.cycleId,
          label: new Date(point.date).toLocaleDateString('zh-CN', { month: 'numeric', day: 'numeric' }),
          clickable: true,
          cells: [bars >= 3 ? fill : null, bars >= 2 ? fill : null, bars >= 1 ? fill : null],
        };
      }),
      drills: {},
      peakUsd: points.reduce((peak, point) => Math.max(peak, point.spentUsd), 0),
      currentUsd,
      deltaPct,
      deltaTone: deltaPct > 0 ? 'crit' : 'ok',
    };
  };

  return {
    ...EMPTY_QUOTA_MODEL,
    yAxis: [`$${peakUsd.toFixed(2)}`, `$${(peakUsd / 2).toFixed(2)}`, '0'],
    ranges: {
      month: buildRange(30),
      quarter: buildRange(90),
      all: buildRange(Infinity),
    },
    accounts: [
      {
        id: 'tauri_live_pool',
        label: `实时算力池 (${endpoints.filter((e) => e.enabled).length} 启用)`,
        dot: remainingPct > 30 ? 'ok' : 'warn',
        plan: 'Tauri 内核实时周期',
        pools,
      },
    ],
    summary: {
      usedPct,
      totalPct: 100,
      remainingPct,
      pastUnusedPct: 0,
      barSegments: [
        { widthPct: usedPct, color: 'var(--accent)' },
        { widthPct: remainingPct, color: 'color-mix(in srgb, var(--accent) 30%, transparent)' },
      ],
    },
  };
}

export function useDerivedTelemetry({
  bridge,
  llmCalls,
  mediaJobs,
  endpoints,
  roleRoutes,
  poolStrategies,
  threads,
  seedOverview,
  seedQuota,
  seedHistory,
  cleanupItems,
  baseCacheBytes,
  tauriTelemetry,
  quotaCycles,
  tauriThreads,
  tauriWorkspaces,
  tauriRuntimeCalls,
  tauriContextByThread,
  activeThreadId,
  activeEmployeeId,
  activeEmployeeRoleId,
  activeCodeWorkspaceId,
  employees,
  pendingItems,
  resolvedApprovals,
  runningTaskIds,
  activeVideoProjectId,
  videoProjects,
  worktree,
  lastStudio,
  codeRuns,
  accountsData,
  methodsData,
  activeProjectMethodId,
  cleanedIds,
  refreshTick,
}: UseDerivedTelemetryParams) {
  const attribution = useMemo(
    () => summarizeCostAttribution(llmCalls, mediaJobs, 'all'),
    [llmCalls, mediaJobs, refreshTick],
  );
  const tauriMetrics = useMemo(
    () => (tauriTelemetry ? deriveTauriCostMetrics(tauriTelemetry) : null),
    [tauriTelemetry],
  );
  const approvalCards = useMemo(
    () => mapAttentionToApprovalCards(pendingItems ?? []),
    [pendingItems],
  );

  // Exact live telemetry cost — zero synthetic offset.
  const liveCostUsd =
    bridge.mode === 'tauri'
      ? (tauriMetrics?.liveCostUsd ?? 0)
      : attribution.company.total_cost_usd;

  const pendingCount = useMemo(
    () => approvalCards.filter((card) => !resolvedApprovals[card.id]).length,
    [approvalCards, resolvedApprovals],
  );

  const visibleTauriThreads = useMemo(
    () => (tauriThreads ?? []).filter((t) => !t.archived && !isLegacySystemInboxThread(t)),
    [tauriThreads],
  );

  const visibleThreads = useMemo(
    () => threads.filter((t) => !t.archived && !isLegacySystemInboxThread(t)),
    [threads],
  );

  const parallelCount = useMemo(() => {
    const ids = new Set<string>();
    const sourceThreads = bridge.mode === 'tauri' ? visibleTauriThreads : visibleThreads;
    for (const thread of sourceThreads) {
      if (thread.status === 'running') ids.add(thread.id);
    }
    if (bridge.mode !== 'tauri') {
      for (const taskId of runningTaskIds) {
        if (taskId) ids.add(taskId);
      }
    }
    return ids.size;
  }, [bridge.mode, visibleTauriThreads, visibleThreads, runningTaskIds]);

  const activeTauriThread = useMemo(() => {
    if (bridge.mode !== 'tauri' || visibleTauriThreads.length === 0) return null;
    if (activeThreadId) {
      const matched = visibleTauriThreads.find((t) => t.id === activeThreadId);
      if (matched) return matched;
    }
    return visibleTauriThreads[0] ?? null;
  }, [bridge.mode, visibleTauriThreads, activeThreadId]);

  const activeVideoProject: VideoProjectEntry =
    videoProjects.find((project) => project.id === activeVideoProjectId) ??
    videoProjects[0] ??
    EMPTY_VIDEO_PROJECT;
  const codeWorkspaceId = useMemo(
    () =>
      activeCodeWorkspaceId ??
      tauriWorkspaces.find((ws) => ws.studio_id === 'code')?.id ??
      'ws_code_meridian',
    [activeCodeWorkspaceId, tauriWorkspaces],
  );
  const activeVideoThread = useMemo(() => {
    const workspaceId = activeVideoProject.workspaceId;
    if (!workspaceId) return null;
    return selectScopedThread(visibleThreads, {
      studioId: 'video',
      workspaceId,
      preferredThreadId: activeThreadId,
      employeeId: activeEmployeeId,
      roleId: activeEmployeeRoleId,
      strictWorkspace: true,
      employees,
    });
  }, [
    visibleThreads,
    activeThreadId,
    activeEmployeeId,
    activeEmployeeRoleId,
    activeVideoProject.workspaceId,
    employees,
  ]);

  const activeCodeThread = useMemo(() => {
    return (
      selectScopedThread(visibleThreads, {
        studioId: 'code',
        workspaceId: activeCodeWorkspaceId,
        preferredThreadId: activeThreadId,
        isolationRef: worktree,
        employeeId: activeEmployeeId,
        roleId: activeEmployeeRoleId,
        employees,
      }) ?? null
    );
  }, [
    visibleThreads,
    activeCodeWorkspaceId,
    activeThreadId,
    activeEmployeeId,
    activeEmployeeRoleId,
    worktree,
    employees,
  ]);

  const callsByThread = useMemo(() => {
    const map = new Map<string, LlmCallTelemetry[]>();
    for (const c of tauriRuntimeCalls) {
      const list = map.get(c.thread_id);
      if (list) list.push(c);
      else map.set(c.thread_id, [c]);
    }
    return map;
  }, [tauriRuntimeCalls]);

  const overviewMetrics = useMemo<OverviewTelemetryModel>(() => {
    if (bridge.mode !== 'tauri') {
      return seedOverview ?? EMPTY_OVERVIEW_MODEL;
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
    seedOverview,
    tauriTelemetry,
    activeTauriThread,
    activeThreadId,
    callsByThread,
    tauriContextByThread,
  ]);

  const quotaMetrics = useMemo<QuotaTelemetryModel>(() => {
    if (bridge.mode !== 'tauri') {
      return seedQuota ?? EMPTY_QUOTA_MODEL;
    }
    return buildTauriQuotaModel(quotaCycles, endpoints);
  }, [bridge.mode, seedQuota, quotaCycles, endpoints]);

  const historyMetrics = useMemo<HistoryTelemetryModel>(() => {
    if (bridge.mode !== 'tauri') return seedHistory ?? EMPTY_HISTORY_MODEL;
    return buildTauriHistoryFixture(tauriTelemetry, {
      threads: tauriThreads,
      calls: tauriRuntimeCalls,
    });
  }, [bridge.mode, seedHistory, tauriTelemetry, tauriThreads, tauriRuntimeCalls]);

  const runningTasks = useMemo<RunningTaskSeed[]>(() => {
    const sourceThreads = bridge.mode === 'tauri' ? visibleTauriThreads : visibleThreads;
    return sourceThreads
      .filter((t) => !t.archived && (t.status === 'running' || t.status === 'blocked'))
      .map((t) => {
        const elapsedSec = Math.max(0, Math.floor((Date.now() - t.updated_at_ms) / 1000));
        const mins = String(Math.floor(elapsedSec / 60)).padStart(2, '0');
        const secs = String(elapsedSec % 60).padStart(2, '0');
        const trackModelOrPool =
          t.track.track === 'adaptive'
            ? (t.track.model ?? t.track.pool_chain[0] ?? '自适应')
            : t.track.track === 'native'
              ? (t.track.model ?? t.track.pool_id)
              : t.track.model;
        return {
          id: t.id,
          title: t.title,
          subtitle: `${humanizeRoleId(t.role_id)} · ${trackModelOrPool}`,
          space: t.studio_id,
          elapsed: `${mins}:${secs}`,
          costUsd: 0,
          state: t.status === 'running' ? 'running' : 'review',
          source:
            t.track.track === 'external_cli'
              ? t.track.backend === 'dsh'
                ? 'dsh'
                : 'codex'
              : 'team',
        };
      });
  }, [bridge.mode, visibleTauriThreads, visibleThreads]);

  const codeScope = useMemo<ScopeBinding>(
    () => ({ kind: 'workspace', id: codeWorkspaceId, tier_id: 'balanced' }),
    [codeWorkspaceId],
  );

  const { videoAccount, videoRun } = useMemo(() => {
    for (const acct of accountsData ?? []) {
      const slot = acct.calendar.find((s) => s.project_id === activeVideoProject.id);
      if (slot) return { videoAccount: acct, videoRun: slot.run ?? undefined };
    }
    return { videoAccount: undefined, videoRun: undefined };
  }, [accountsData, activeVideoProject.id]);

  const currentRun = lastStudio === 'code' ? codeRuns[worktree] : videoRun;
  const resolvedMethodId = currentRun?.method_id ?? activeProjectMethodId ?? null;
  const currentMethod = useMemo(
    () => (resolvedMethodId ? methodsData?.find((m) => m.id === resolvedMethodId) : undefined),
    [methodsData, resolvedMethodId],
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
    for (const item of cleanupItems) {
      if (cleanedSet.has(item.id)) freed += item.bytesMb;
    }
    return Math.max(0, baseCacheBytes - freed);
  }, [baseCacheBytes, cleanupItems, cleanedIds]);

  const poolOptions = useMemo(() => {
    const pools = new Set<string>(Object.keys(poolStrategies));
    for (const ep of endpoints) {
      if (ep.pool_id) pools.add(ep.pool_id);
    }
    for (const route of roleRoutes) {
      if (route.primary_pool_id) pools.add(route.primary_pool_id);
      for (const fallbackId of route.fallback_pool_ids) {
        if (fallbackId) pools.add(fallbackId);
      }
    }
    return Array.from(pools);
  }, [endpoints, poolStrategies, roleRoutes]);

  return {
    approvalCards,
    liveCostUsd,
    pendingCount,
    parallelCount,
    activeTauriThread,
    activeVideoThread,
    activeCodeThread,
    overviewMetrics,
    quotaMetrics,
    historyMetrics,
    runningTasks,
    activeVideoProject,
    codeWorkspaceId,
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
  };
}
