import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type {
  AttentionItem,
  ContextBreakdown,
  ExecutionTrack,
  LlmCallTelemetry,
  PoolEndpoint,
  RoleRoute,
  RoutingStrategy,
  StudioId,
  PlaybookLaunchRequest, PlaybookRun, ProfileTierId, ScopeBinding,
} from './contracts/os.ts';
import {
  buildTauriHistoryFixture,
  buildTauriOverviewFixture,
  createThread,
  deriveTauriCostMetrics,
  detectBridgeMode,
  fetchBootstrapState,
  getTelemetryOverview,
  listAttentionQueue,
  launchPlaybookRun, listAccounts, listRoleProfiles, listUnifiedMethods, setRunTier,
  mapAttentionToApprovalCards,
  resolveAttentionItem,
  sendTurn,
  setRoleRoute,
  subscribeKernelEvent,
  type RuntimeEvent,
  type TauriHistoryFixture,
  type TauriOverviewFixture,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from './lib/bridge.ts';
import { createInitialPreviewState } from './lib/preview-data.ts';
import { useBridgeQuery, useStepBindings } from './lib/use-playbooks.ts';
import { formatTimecode, summarizeCostAttribution } from './lib/telemetry-math.ts';
import {
  createWorkspaceFixtures,
  type CycleRangeId,
  type HistoryPeriodId,
  type HistoryViewId,
  type LiveScopeId,
  type LiveSourceId,
  type OverviewFixture,
  type RightTabId,
  type SpaceId,
  type VideoCanvasNode,
  type VideoProjectEntry,
  type WorkspaceFixtures,
} from './lib/workspace-fixtures.ts';
import { BrowserTakeoverStage, type BrowserState } from './stages/BrowserTakeoverStage.tsx';
import { CeoInboxStage, type CeoTab } from './stages/CeoInboxStage.tsx';
import { CleanupStage, EnginesStage, RolesStage } from './stages/SystemStages.tsx';
import { CodeStudioStage } from './studios/code/CodeStudioStage.tsx';
import { VideoStudioStage, type VideoModeTab } from './studios/video/VideoStudioStage.tsx';
import type { ComposerQueueItem } from './shell/Composer.tsx';
import { LeftRail } from './shell/LeftRail.tsx';
import { RightTelemetryRail, type AssistantMessage } from './shell/RightTelemetryRail.tsx';
import { TitleBar } from './shell/TitleBar.tsx';

const CRUMBS: Record<SpaceId, { root: string; current: string }> = {
  ceo: { root: 'Meridian', current: '总览' },
  code: { root: '代码开发', current: 'Meridian · wt-os-pool' },
  video: { root: '视频生产', current: '春季发布会 60s' },
  browser: { root: 'CEO 部门', current: '实时浏览器接管' },
  roles: { root: 'Meridian', current: '组织与做法' },
  engines: { root: 'Meridian', current: '模型池' },
  settings: { root: 'Meridian', current: '设置' },
  cleanup: { root: 'Meridian', current: '清理与缓存' },
};

export function App() {
  const bridge = useMemo(() => detectBridgeMode(), []);
  const [fixture] = useState<WorkspaceFixtures>(() => createWorkspaceFixtures());
  const [state, setState] = useState(() => createInitialPreviewState());
  const [tauriTelemetry, setTauriTelemetry] = useState<TelemetryOverview | null>(null);
  const [operationsRevision, setOperationsRevision] = useState(0);
  const refreshOperations = () => setOperationsRevision((n) => n + 1);
  const methods = useBridgeQuery(listUnifiedMethods, operationsRevision);
  const accounts = useBridgeQuery(listAccounts, operationsRevision);
  const profiles = useBridgeQuery(listRoleProfiles);
  const readPending = useCallback(() => listAttentionQueue(false), []);
  const pending = useBridgeQuery(readPending, operationsRevision);
  const [tauriThreads, setTauriThreads] = useState<ThreadSummary[] | null>(null);
  const [tauriWorkspaces, setTauriWorkspaces] = useState<WorkspaceSummary[]>([]);
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [tauriRuntimeCalls, setTauriRuntimeCalls] = useState<LlmCallTelemetry[]>([]);
  const [tauriContextByThread, setTauriContextByThread] = useState<
    Record<string, ContextBreakdown>
  >({});
  const activeThreadIdRef = useRef<string | null>(null);
  const tauriThreadsRef = useRef<ThreadSummary[] | null>(null);
  activeThreadIdRef.current = activeThreadId;
  tauriThreadsRef.current = tauriThreads;

  /* ---------- shell state ---------- */
  const [theme, setTheme] = useState<'dark' | 'light'>('dark');
  const [space, setSpace] = useState<SpaceId>('ceo');
  const [rtab, setRtab] = useState<RightTabId>('overview');
  const [rightCollapsed, setRightCollapsed] = useState(false);
  const [leftCompact, setLeftCompact] = useState(false);
  const [lang, setLang] = useState<'en' | 'zh'>('zh');
  const [refreshTick, setRefreshTick] = useState(0);

  /* ---------- left rail ---------- */
  const [activeWorktreeId, setActiveWorktreeId] = useState<string | null>('wt-os-pool');
  const [lastStudio, setLastStudio] = useState<StudioId>('video');
  const [codeRuns, setCodeRuns] = useState<Record<string, PlaybookRun>>({});
  const [activeVideoProjectId, setActiveVideoProjectId] = useState<string>(
    fixture.video.projectId,
  );
  const [expandedProjectIds, setExpandedProjectIds] = useState<string[]>(
    fixture.leftRail.codeProjects.filter((g) => g.defaultExpanded).map((g) => g.id),
  );

  /* ---------- CEO inbox ---------- */
  const [ceoTab, setCeoTab] = useState<CeoTab>('收件箱');
  const [resolvedApprovals, setResolvedApprovals] = useState<Record<string, string>>({});
  const [runningTaskIds, setRunningTaskIds] = useState<string[]>(
    fixture.ceo.running.filter((t) => t.state === 'running').map((t) => t.id),
  );
  const [ceoQueue, setCeoQueue] = useState<ComposerQueueItem[]>([
    { id: 'q_seed', text: fixture.ceo.queueSeed },
  ]);
  const [codeQueue, setCodeQueue] = useState<ComposerQueueItem[]>([]);
  const [assistantQueue, setAssistantQueue] = useState<ComposerQueueItem[]>([]);
  const [model, setModel] = useState('gpt-5.4');
  const [effort, setEffort] = useState('High');
  const [route, setRoute] = useState('@自动矩阵');
  const [ceoLog, setCeoLog] = useState<string[]>([]);
  const [codeLog, setCodeLog] = useState<string[]>([]);

  /* ---------- browser ---------- */
  const [browserState, setBrowserState] = useState<BrowserState>('paused_handoff');
  const [captureCount, setCaptureCount] = useState(0);

  /* ---------- code studio ---------- */
  const [revertedPaths, setRevertedPaths] = useState<string[]>([]);

  /* ---------- video studio ---------- */
  const [videoMode, setVideoMode] = useState<VideoModeTab>('canvas');
  const [focusedVideoNodeId, setFocusedVideoNodeId] = useState<string>('main_cut');
  const [zoomPct, setZoomPct] = useState(63);
  const [drawerCollapsed, setDrawerCollapsed] = useState(false);
  const [inspectorParams, setInspectorParams] = useState<Record<string, string>>({
    resolution: '1920 × 1080',
    fps: '30 fps',
    duration: formatTimecode(fixture.leftRail.videoProjects[0].durationSec),
    audio: '48 kHz 双声道',
  });
  const [assistantMessages, setAssistantMessages] = useState<AssistantMessage[]>([]);

  /* ---------- right rail: quota / history / live ---------- */
  const [quotaAccountId, setQuotaAccountId] = useState(fixture.quota.accounts[0].id);
  const [autoWake, setAutoWake] = useState<Record<string, boolean>>({});
  const [cycleRange, setCycleRange] = useState<CycleRangeId>('month');
  const [drillColumnId, setDrillColumnId] = useState<string | null>(null);
  const [ctxExpanded, setCtxExpanded] = useState(false);
  const [historyView, setHistoryView] = useState<HistoryViewId>('totals');
  const [historyPeriod, setHistoryPeriod] = useState<HistoryPeriodId>('30d');
  const [priceSynced, setPriceSynced] = useState(false);
  const [liveScope, setLiveScope] = useState<LiveScopeId>('all');
  const [liveSource, setLiveSource] = useState<LiveSourceId>('all');
  const [liveSearch, setLiveSearch] = useState('');
  const [stoppedSessionIds, setStoppedSessionIds] = useState<string[]>([]);
  const [confirmStopId, setConfirmStopId] = useState<string | null>(null);

  /* ---------- system stages ---------- */
  const [cleanedIds, setCleanedIds] = useState<string[]>([]);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  useEffect(() => {
    if (bridge.mode !== 'tauri') return;

    let cancelled = false;

    void fetchBootstrapState()
      .then((boot) => {
        if (cancelled) return;
        setTauriTelemetry(boot.telemetry);
        setTauriThreads(boot.threads);
        setTauriWorkspaces(boot.workspaces);
        const initialThreadId =
          activeThreadIdRef.current ??
          boot.threads.find((t) => !t.archived)?.id ??
          boot.threads[0]?.id ??
          null;
        if (initialThreadId && !activeThreadIdRef.current) {
          activeThreadIdRef.current = initialThreadId;
          setActiveThreadId(initialThreadId);
        }
        if (initialThreadId) {
          void getTelemetryOverview(initialThreadId)
            .then((scoped) => {
              if (!cancelled) setTauriTelemetry(scoped);
            })
            .catch(() => {});
        }
        setState((prev) => ({
          ...prev,
          endpoints: boot.pool_endpoints,
          roleRoutes: boot.role_routes.map((r) => ({
            role_id: r.role_id,
            studio_id: r.studio_id === 'code' ? 'code' : 'video',
            primary_pool_id: r.primary_pool_id,
            fallback_pool_ids: r.fallback_pool_ids,
          })),
          quotaCycles: boot.telemetry.quota_cycles,
        }));
      })
      .catch((err) => {
        if (!cancelled) {
          const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
          setCeoLog((prev) => [
            ...prev,
            `${stamp} · Tauri 初始化拉取失败: ${err instanceof Error ? err.message : String(err)}`,
          ]);
        }
      });

    const unsubAttention = subscribeKernelEvent<AttentionItem | Record<string, unknown> | null>(
      'os://attention-updated',
      (payload) => {
        if (cancelled) return;
        const maybeItem =
          payload && typeof payload === 'object' ? (payload as Partial<AttentionItem>) : null;
        if (maybeItem?.id && maybeItem.status === 'pending') {
          const pendingId = maybeItem.id;
          setResolvedApprovals((prev) => {
            if (!(pendingId in prev)) return prev;
            const next = { ...prev };
            delete next[pendingId];
            return next;
          });
        }
        setOperationsRevision((n) => n + 1);
      },
    );

    const unsubTelemetry = subscribeKernelEvent<Partial<TelemetryOverview> | null>(
      'os://telemetry-updated',
      (payload) => {
        if (cancelled) return;
        const currentThreadId = activeThreadIdRef.current;
        const hasSessionMetrics =
          payload &&
          typeof payload === 'object' &&
          (payload.session_cost_usd !== undefined ||
            payload.session_output_tokens !== undefined ||
            payload.session_llm_call_count !== undefined);
        if (
          payload &&
          typeof payload === 'object' &&
          typeof payload.total_cost_usd === 'number' &&
          typeof payload.total_output_tokens === 'number' &&
          typeof payload.total_reasoning_tokens === 'number' &&
          (!currentThreadId || hasSessionMetrics)
        ) {
          setTauriTelemetry(payload as TelemetryOverview);
        } else {
          void getTelemetryOverview(currentThreadId)
            .then((next) => {
              if (!cancelled) setTauriTelemetry(next);
            })
            .catch(() => {});
        }
      },
    );

    const unsubRuntime = subscribeKernelEvent<RuntimeEvent>(
      'os://runtime-event',
      (evt) => {
        if (cancelled || !evt || typeof evt !== 'object' || typeof evt.type !== 'string') return;
        const evtThreadId =
          evt.type === 'usage_recorded' ? evt.call.thread_id : evt.thread_id;
        const threadMatch = (tauriThreadsRef.current ?? []).find((t) => t.id === evtThreadId);
        const logTarget: 'ceo' | 'code' = threadMatch?.studio_id === 'code' ? 'code' : 'ceo';
        const appendLog = (msg: string) => {
          const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
          const entry = `${stamp} · ${msg}`;
          if (logTarget === 'code') setCodeLog((prev) => [...prev, entry]);
          else setCeoLog((prev) => [...prev, entry]);
        };

        switch (evt.type) {
          case 'turn_started':
            appendLog(`Turn 已启动 · ${evt.thread_id} (${evt.turn_id})`);
            setTauriThreads((prev) =>
              prev
                ? prev.map((t) =>
                    t.id === evt.thread_id ? { ...t, status: 'running', updated_at_ms: Date.now() } : t,
                  )
                : prev,
            );
            break;
          case 'context_snapshot':
            setTauriContextByThread((prev) => ({ ...prev, [evt.thread_id]: evt.breakdown }));
            return;
          case 'stream_delta':
            return;
          case 'tool_call_started':
            appendLog(`工具执行中 · ${evt.tool}`);
            break;
          case 'tool_call_finished':
            appendLog(`工具${evt.ok ? '完成' : '失败'} · ${evt.tool} (${evt.duration_ms}ms)`);
            break;
          case 'approval_requested':
            appendLog(`等待人工审批 · ${evt.tool} (${evt.attention_id})`);
            break;
          case 'ask_user_requested':
            appendLog(`等待人工确认 · ${evt.attention_id}`);
            break;
          case 'pool_failover':
            appendLog(`算力池切换 · ${evt.from_endpoint} → ${evt.to_endpoint} (${evt.reason})`);
            break;
          case 'usage_recorded':
            setTauriRuntimeCalls((prev) =>
              prev.some((c) => c.dedupe_key === evt.call.dedupe_key) ? prev : [...prev, evt.call],
            );
            appendLog(
              `用量记账 · ${evt.call.model} · 输出 ${evt.call.output_tokens} / 思考 ${evt.call.reasoning_tokens}`,
            );
            break;
          case 'turn_completed':
            appendLog(`Turn 已结束 · ${evt.turn_id} (${evt.status})`);
            setTauriThreads((prev) =>
              prev
                ? prev.map((t) =>
                    t.id === evt.thread_id
                      ? {
                          ...t,
                          status:
                            evt.status === 'completed'
                              ? 'done'
                              : evt.status === 'failed'
                                ? 'error'
                                : 'idle',
                          active_leaf_id: evt.node_id || t.active_leaf_id,
                          updated_at_ms: Date.now(),
                        }
                      : t,
                  )
                : prev,
            );
            break;
        }

        const refreshThreadId = activeThreadIdRef.current ?? evtThreadId;
        void getTelemetryOverview(refreshThreadId)
          .then((next) => {
            if (!cancelled) setTauriTelemetry(next);
          })
          .catch(() => {});
      },
    );

    return () => {
      cancelled = true;
      unsubAttention();
      unsubTelemetry();
      unsubRuntime();
    };
  }, [bridge.mode]);

  const isVideo = space === 'video';

  /* ---------- derived telemetry ---------- */
  const attribution = useMemo(
    () => summarizeCostAttribution(state.llmCalls, state.mediaJobs, 'all'),
    [state.llmCalls, state.mediaJobs, refreshTick],
  );
  const tauriMetrics = useMemo(
    () => (tauriTelemetry ? deriveTauriCostMetrics(tauriTelemetry) : null),
    [tauriTelemetry],
  );
  const approvalCards = useMemo(
    () => mapAttentionToApprovalCards(pending.data ?? []),
    [pending.data],
  );

  const liveCostUsd =
    bridge.mode === 'tauri'
      ? (tauriMetrics?.liveCostUsd ?? 0)
      : attribution.company.total_cost_usd + 0.76;
  const pendingCount = approvalCards.filter((card) => !resolvedApprovals[card.id]).length;
  const parallelCount =
    bridge.mode === 'tauri'
      ? (tauriThreads ?? []).filter((t) => t.status === 'running' && !t.archived).length
      : runningTaskIds.length;

  const activeTauriThread = useMemo(() => {
    if (bridge.mode !== 'tauri' || !tauriThreads || tauriThreads.length === 0) return null;
    if (activeThreadId) {
      const matched = tauriThreads.find((t) => t.id === activeThreadId && !t.archived);
      if (matched) return matched;
    }
    return tauriThreads.find((t) => !t.archived) ?? tauriThreads[0] ?? null;
  }, [bridge.mode, tauriThreads, activeThreadId]);

  const overviewMetrics = useMemo<OverviewFixture | TauriOverviewFixture>(() => {
    if (bridge.mode !== 'tauri') {
      return fixture.overview;
    }
    const scopedThreadId = activeTauriThread?.id ?? activeThreadId;
    const threadCalls = scopedThreadId
      ? tauriRuntimeCalls.filter((c) => c.thread_id === scopedThreadId)
      : [];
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
    tauriRuntimeCalls,
    tauriContextByThread,
  ]);

  const tauriHistoryMetrics = useMemo<TauriHistoryFixture | undefined>(() => {
    if (bridge.mode !== 'tauri') {
      return undefined;
    }
    return buildTauriHistoryFixture(tauriTelemetry, {
      threads: tauriThreads,
      calls: tauriRuntimeCalls,
    });
  }, [bridge.mode, tauriTelemetry, tauriThreads, tauriRuntimeCalls]);

  const focusedVideoNode: VideoCanvasNode =
    fixture.video.nodes.find((n) => n.id === focusedVideoNodeId) ?? fixture.video.nodes[0];
  const activeVideoProject: VideoProjectEntry =
    fixture.leftRail.videoProjects.find((p) => p.id === activeVideoProjectId) ??
    fixture.leftRail.videoProjects[0];
  const worktree = activeWorktreeId ?? 'wt-os-pool';
  const codeWorkspaceId = tauriWorkspaces.find((ws) => ws.studio_id === 'code')?.id ?? 'ws_code_meridian';
  const codeScope = useMemo<ScopeBinding>(() => ({ kind: 'workspace', id: codeWorkspaceId, tier_id: 'balanced' }), [codeWorkspaceId]);
  const videoAccount = accounts.data?.find((a) => a.calendar.some((s) => s.project_id === activeVideoProject.id));
  const videoRun = videoAccount?.calendar.find((s) => s.project_id === activeVideoProject.id)?.run;
  const currentRun = lastStudio === 'code' ? codeRuns[worktree] : videoRun;
  const currentMethod = methods.data?.find((m) => m.id === currentRun?.method_id);
  const currentVersion = currentMethod?.versions.find((v) => v.version === currentRun?.version);
  const currentStep = currentVersion?.steps.find((s) => s.id === currentRun?.step_id);
  const bindings = useStepBindings(currentMethod?.id, currentVersion, currentRun?.scope, currentRun?.run_override);
  const currentBinding = currentStep && bindings.data?.[currentStep.id];

  const launchCodeRun = async (request: PlaybookLaunchRequest) => {
    const run = await launchPlaybookRun(request);
    setCodeRuns((prev) => ({ ...prev, [request.worktree_id]: run }));
    refreshOperations();
  };
  const changeRunTier = async (tier: ProfileTierId | null) => {
    if (!currentRun || !currentStep) return;
    const updated = await setRunTier(currentRun.id, currentStep.owner_role, tier);
    if (lastStudio === 'code') setCodeRuns((prev) => ({ ...prev, [worktree]: updated }));
    refreshOperations();
  };

  const cacheBytes =
    fixture.leftRail.cacheBytes -
    fixture.cleanup
      .filter((c) => cleanedIds.includes(c.id))
      .reduce((sum, c) => sum + c.bytesMb, 0);

  /* ---------- navigation ---------- */
  const selectSpace = (next: SpaceId) => {
    setSpace(next);
    if (next === 'video' || next === 'code') setLastStudio(next);
    // Video space auto-folds the left rail to the 48px icon strip (manual toggle still wins).
    setLeftCompact(next === 'video');
    if (next === 'video') {
      if (rtab !== 'assistant' && rtab !== 'inspector') setRtab('assistant');
    } else if (rtab === 'assistant' || rtab === 'inspector') {
      setRtab('overview');
    }
  };

  const handleSelectWorktree = (worktreeId: string, target: SpaceId) => {
    setActiveWorktreeId(worktreeId);
    selectSpace(target);
  };

  const handleSelectVideoProject = (project: VideoProjectEntry) => {
    setActiveVideoProjectId(project.id);
    setFocusedVideoNodeId('main_cut');
    setInspectorParams((prev) => ({ ...prev, duration: formatTimecode(project.durationSec) }));
    selectSpace('video');
  };

  const handleToggleProject = (projectId: string) => {
    setExpandedProjectIds((prev) =>
      prev.includes(projectId) ? prev.filter((id) => id !== projectId) : [...prev, projectId],
    );
  };

  const handleToggleLeftCompact = () => {
    setLeftCompact((v) => !v);
  };

  /* ---------- queue / send ---------- */
  const pushMessage = (target: 'ceo' | 'code', text: string) => {
    const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
    const entry = `${stamp} · ${text}`;
    if (target === 'ceo') setCeoLog((prev) => [...prev, entry]);
    else setCodeLog((prev) => [...prev, entry]);
  };

  const dispatchTauriTurn = async (
    target: 'ceo' | 'code',
    studioId: StudioId,
    roleId: string,
    title: string,
    text: string,
    focusJson: Record<string, unknown>,
  ) => {
    try {
      const currentList = tauriThreadsRef.current ?? [];
      const currentActive = currentList.find(
        (t) => t.id === activeThreadIdRef.current && !t.archived && t.studio_id === studioId,
      );
      const existing =
        currentActive ??
        currentList.find((t) => !t.archived && t.studio_id === studioId) ??
        null;

      let threadId = existing?.id ?? null;
      if (!threadId) {
        const ws =
          tauriWorkspaces.find((w) => w.studio_id === studioId) ?? tauriWorkspaces[0];
        if (!ws) {
          throw new Error(`未找到 ${studioId} 工作区，请先初始化工作区后再派发任务`);
        }
        const routeEntry = state.roleRoutes.find((r) => r.role_id === roleId);
        const poolId =
          routeEntry?.primary_pool_id ??
          state.endpoints.find((e) => e.enabled)?.pool_id ??
          'pool_api_sticky';
        const track: ExecutionTrack = {
          track: 'native',
          pool_id: poolId,
          model,
          reasoning_effort: effort ? effort.toLowerCase() : null,
        };
        const handle = await createThread({
          workspace_id: ws.id,
          studio_id: studioId,
          role_id: roleId,
          title,
          track,
        });
        threadId = handle.thread_id;
        const now = Date.now();
        const createdSummary: ThreadSummary = {
          id: handle.thread_id,
          workspace_id: ws.id,
          studio_id: studioId,
          parent_thread_id: null,
          role_id: roleId,
          title,
          active_leaf_id: handle.active_leaf_id,
          track: handle.track,
          ext_session_id: null,
          isolation_ref: null,
          status: 'idle',
          archived: false,
          created_at_ms: now,
          updated_at_ms: now,
        };
        setTauriThreads((prev) => [createdSummary, ...(prev ?? [])]);
      }

      activeThreadIdRef.current = threadId;
      setActiveThreadId(threadId);

      const res = await sendTurn(threadId, {
        text,
        image_paths: [],
        focus_json: focusJson,
      });
      setTauriThreads((prev) =>
        prev
          ? prev.map((t) =>
              t.id === res.thread_id
                ? {
                    ...t,
                    status: 'running',
                    active_leaf_id: res.user_node_id,
                    updated_at_ms: Date.now(),
                  }
                : t,
            )
          : prev,
      );
      pushMessage(
        target,
        `已派发至内核线程 ${res.thread_id} (Turn #${res.turn_seq}) · ${model} · ${text}`,
      );
      void getTelemetryOverview(res.thread_id).then(setTauriTelemetry).catch(() => {});
      return true;
    } catch (err) {
      pushMessage(
        target,
        `派发失败: ${err instanceof Error ? err.message : String(err)}`,
      );
      return false;
    }
  };

  const handleCeoSend = (text: string) => {
    setCeoQueue((prev) => prev.slice(1));
    if (bridge.mode === 'tauri') {
      const studioId: StudioId = route.includes('代码') ? 'code' : 'video';
      const roleId = route.includes('代码')
        ? 'rust_architect'
        : route.includes('配音')
          ? 'voice_actor'
          : 'video_director';
      void dispatchTauriTurn('ceo', studioId, roleId, `CEO · ${text.slice(0, 24)}`, text, {
        route,
        model,
        effort,
        source: 'ceo_inbox',
      });
      return;
    }
    pushMessage('ceo', `已派发 · ${model} · ${effort} · ${route} · ${text}`);
  };

  const handleCodeSend = async (text: string) => {
    const previousRun = codeRuns[worktree];
    if (bridge.mode === 'tauri') {
      const worktreeLabel = activeWorktreeId ?? 'wt-os-pool';
      const sent = await dispatchTauriTurn('code', 'code', 'rust_architect', `Code · ${worktreeLabel}`, text, {
        worktree: worktreeLabel,
        model,
        effort,
        source: 'code_studio',
      });
      if (!sent) return false;
    } else {
      pushMessage('code', `已派发至 ${worktree} · ${model} · ${text}`);
    }
    setCodeQueue((prev) => prev.slice(1));
    setCodeRuns((prev) => {
      if (!previousRun || prev[worktree]?.id !== previousRun.id) return prev;
      const next = { ...prev };
      delete next[worktree];
      return next;
    });
    return true;
  };

  /* ---------- assistant ---------- */
  const handleAssistantSend = (text: string) => {
    const now = Date.now();
    setAssistantMessages((prev) => [
      ...prev,
      { id: `am_u_${now}`, role: 'user', text },
      {
        id: `am_a_${now + 1}`,
        role: 'assistant',
        text: `已带入「${focusedVideoNode.label}」上下文：${focusedVideoNode.summary}。指令已排队至视频导演。`,
      },
    ]);
  };

  const handleAssistantSuggestion = (text: string) => {
    setAssistantQueue((prev) => [...prev, { id: `aq_${Date.now()}`, text }]);
  };

  /* ---------- video ---------- */
  const handleFocusNode = (node: VideoCanvasNode) => {
    setFocusedVideoNodeId(node.id);
    if (node.id === 'main_cut') {
      setInspectorParams((prev) => ({ ...prev, duration: formatTimecode(activeVideoProject.durationSec) }));
    }
  };

  /* ---------- systems ---------- */
  const handleResolveApproval = (
    id: string,
    decision: string,
    resolutionPayload?: Record<string, unknown>,
  ) => {
    setResolvedApprovals((prev) => ({ ...prev, [id]: decision }));
    const targetItem = pending.data?.find((item) => item.id === id);
    const resolution = {
      approved: resolutionPayload?.approved ?? true,
      verified: resolutionPayload?.verified ?? true,
      decision,
      kind: targetItem?.kind ?? 'approval',
      resolved_by: 'ceo_human',
      ...resolutionPayload,
    };

    void resolveAttentionItem(id, resolution)
      .then(refreshOperations)
      .catch((err) => {
        setResolvedApprovals((prev) => {
          const next = { ...prev };
          delete next[id];
          return next;
        });
        pushMessage(
          'ceo',
          `处置审批 ${id} 失败: ${err instanceof Error ? err.message : String(err)}`,
        );
      });
  };

  const handleChangeRoute = (roleId: string, poolId: string) => {
    if (!poolId) return;
    const existingRoute = state.roleRoutes.find((r: RoleRoute) => r.role_id === roleId);
    const studioId: StudioId =
      existingRoute?.studio_id ??
      (roleId === 'video_director' || roleId === 'voice_actor' || roleId.startsWith('video')
        ? 'video'
        : 'code');
    const fallbackPoolIds = existingRoute?.fallback_pool_ids ?? [];

    setState((prev) => {
      const exists = prev.roleRoutes.some((r: RoleRoute) => r.role_id === roleId);
      const roleRoutes = exists
        ? prev.roleRoutes.map((r: RoleRoute) =>
            r.role_id === roleId ? { ...r, primary_pool_id: poolId } : r,
          )
        : [
            ...prev.roleRoutes,
            {
              role_id: roleId,
              studio_id: studioId,
              primary_pool_id: poolId,
              fallback_pool_ids: fallbackPoolIds,
            },
          ];
      return { ...prev, roleRoutes };
    });

    if (bridge.mode === 'tauri') {
      void setRoleRoute({
        role_id: roleId,
        studio_id: studioId,
        primary_pool_id: poolId,
        fallback_pool_ids: fallbackPoolIds,
      })
        .then((saved) => {
          setState((prev) => {
            const exists = prev.roleRoutes.some((r: RoleRoute) => r.role_id === saved.role_id);
            const normalized: RoleRoute = {
              role_id: saved.role_id,
              studio_id: saved.studio_id === 'code' ? 'code' : 'video',
              primary_pool_id: saved.primary_pool_id,
              fallback_pool_ids: saved.fallback_pool_ids,
            };
            const roleRoutes = exists
              ? prev.roleRoutes.map((r: RoleRoute) =>
                  r.role_id === saved.role_id ? normalized : r,
                )
              : [...prev.roleRoutes, normalized];
            return { ...prev, roleRoutes };
          });
        })
        .catch((err) => {
          pushMessage(
            'ceo',
            `更新角色路由 ${roleId} 失败: ${err instanceof Error ? err.message : String(err)}`,
          );
        });
    }
  };

  const handleToggleEndpoint = (id: string) => {
    setState((prev) => ({
      ...prev,
      endpoints: prev.endpoints.map((ep: PoolEndpoint) =>
        ep.id === id ? { ...ep, enabled: !ep.enabled } : ep,
      ),
    }));
  };

  const handleSimulateCooldown = (id: string) => {
    setState((prev) => ({
      ...prev,
      endpoints: prev.endpoints.map((ep: PoolEndpoint) => {
        if (ep.id !== id) return ep;
        const active = !!ep.cooldown_until_ms && ep.cooldown_until_ms > Date.now();
        return {
          ...ep,
          cooldown_until_ms: active ? null : Date.now() + 60_000,
          cooldown_reason: active ? null : '429 rate limit',
        };
      }),
    }));
  };

  const handleChangeStrategy = (poolId: string, strategy: RoutingStrategy) => {
    setState((prev) => ({
      ...prev,
      poolStrategies: { ...prev.poolStrategies, [poolId]: strategy },
    }));
  };

  const handleAddEndpoint = (baseUrl: string, modelName: string) => {
    setState((prev) => ({
      ...prev,
      endpoints: [
        ...prev.endpoints,
        {
          id: `ep_custom_${Date.now().toString().slice(-4)}`,
          pool_id: 'pool_api_sticky',
          endpoint_kind: {
            kind: 'llm_api',
            protocol: 'openai_completions',
            base_url: baseUrl,
          },
          credential_ref: 'keychain:meridian/custom',
          models: [modelName],
          weight: 80,
          max_concurrency: 4,
          enabled: true,
          active_permits: 0,
          avg_latency_ms: 400,
        },
      ],
    }));
  };

  const poolOptions = Array.from(new Set(state.endpoints.map((e) => e.pool_id)));

  const crumb = CRUMBS[space];

  return (
    <div className="app-frame">
      <TitleBar
        crumbRoot={crumb.root}
        crumbCurrent={isVideo ? activeVideoProject.label : space === 'code' ? worktree : crumb.current}
        parallelCount={parallelCount}
        pendingCount={pendingCount}
        costUsd={liveCostUsd}
        theme={theme}
        rightCollapsed={rightCollapsed}
        onToggleTheme={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
        onToggleRight={() => setRightCollapsed((v) => !v)}
        onOpenInbox={() => { setCeoTab('收件箱'); selectSpace('ceo'); }}
      />

      <div
        className={[
          'workspace-grid',
          isVideo ? 'is-video' : '',
          !leftCompact ? 'left-expanded' : '',
          rightCollapsed ? 'right-collapsed' : '',
        ]
          .filter(Boolean)
          .join(' ')}
      >
        <LeftRail
          fixture={fixture.leftRail}
          activeSpace={space}
          activeWorktreeId={activeWorktreeId}
          activeVideoProjectId={activeVideoProjectId}
          compact={leftCompact}
          expandedProjectIds={expandedProjectIds}
          cacheBytes={cacheBytes}
          pendingCount={pendingCount}
          onSelectSpace={selectSpace}
          onSelectWorktree={handleSelectWorktree}
          onSelectVideoProject={handleSelectVideoProject}
          onToggleProject={handleToggleProject}
          onToggleCompact={handleToggleLeftCompact}
          onNewVideoProject={() => selectSpace('video')}
          onNewWorktree={() => selectSpace('code')}
        />

        <main className="center-stage">
          {space === 'ceo' && (
            <CeoInboxStage
              tab={ceoTab}
              onChangeTab={setCeoTab}
              fixture={fixture.ceo}
              approvals={approvalCards}
              accounts={accounts.data ?? []}
              accountError={accounts.error}
              inboxError={pending.error}
              onAccountsChanged={refreshOperations}
              resolvedApprovals={resolvedApprovals}
              runningTaskIds={runningTaskIds}
              queue={ceoQueue}
              model={model}
              effort={effort}
              route={route}
              modelOptions={fixture.modelOptions}
              effortOptions={fixture.effortOptions}
              routeOptions={fixture.routeOptions}
              parallelCount={parallelCount}
              pendingCount={pendingCount}
              liveCostUsd={liveCostUsd}
              onResolveApproval={handleResolveApproval}
              onOpenSpace={selectSpace}
              onToggleRunning={(id) =>
                setRunningTaskIds((prev) =>
                  prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
                )
              }
              onSend={handleCeoSend}
              onAddQueue={(text) =>
                setCeoQueue((prev) => [...prev, { id: `cq_${Date.now()}`, text }])
              }
              onRemoveQueue={(id) => setCeoQueue((prev) => prev.filter((q) => q.id !== id))}
              onChangeModel={setModel}
              onChangeEffort={setEffort}
              onChangeRoute={setRoute}
            />
          )}

          {space === 'browser' && (
            <BrowserTakeoverStage
              fixture={fixture.ceo.browser}
              state={browserState}
              captureCount={captureCount}
              onChangeState={setBrowserState}
              onContinue={() => setBrowserState('agent')}
              onCapture={() => setCaptureCount((n) => n + 1)}
              onOpenSpace={selectSpace}
            />
          )}

          {space === 'code' && (
            <CodeStudioStage
              key={worktree}
              worktree={worktree}
              scope={codeScope}
              methods={methods.data ?? []}
              catalogError={methods.error}
              run={codeRuns[worktree]}
              onLaunch={launchCodeRun}
              fixture={fixture.code}
              diffs={fixture.codeDiffs.filter((file) => file.worktree_id === worktree)}
              revertedPaths={revertedPaths}
              queue={codeQueue}
              model={model}
              effort={effort}
              route={route}
              modelOptions={fixture.modelOptions}
              effortOptions={fixture.effortOptions}
              routeOptions={fixture.routeOptions}
              onRevertFile={(p) => setRevertedPaths((prev) => [...prev, p])}
              onRestoreFile={(p) => setRevertedPaths((prev) => prev.filter((x) => x !== p))}
              onMergeFile={(p) => pushMessage('code', `已合入主分支 · ${p}`)}
              onSend={handleCodeSend}
              onAddQueue={(text) =>
                setCodeQueue((prev) => [...prev, { id: `kq_${Date.now()}`, text }])
              }
              onRemoveQueue={(id) => setCodeQueue((prev) => prev.filter((q) => q.id !== id))}
              onChangeModel={setModel}
              onChangeEffort={setEffort}
              onChangeRoute={setRoute}
            />
          )}

          {space === 'video' && (
            <VideoStudioStage
              key={activeVideoProject.id}
              fixture={fixture.video}
              project={activeVideoProject}
              mode={videoMode}
              focusedNodeId={focusedVideoNodeId}
              zoomPct={zoomPct}
              drawerCollapsed={drawerCollapsed}
              frozen={!!videoAccount?.frozen}
              run={videoRun}
              method={currentMethod}
              version={currentVersion}
              bindings={bindings.data}
              playbookError={methods.error || accounts.error || bindings.error}
              leases={state.leases}
              onChangeMode={setVideoMode}
              onFocusNode={handleFocusNode}
              onChangeZoom={setZoomPct}
              onToggleDrawer={() => setDrawerCollapsed((v) => !v)}
            />
          )}

          {space === 'roles' && (
            <RolesStage
              methods={methods.data ?? []}
              accounts={accounts.data ?? []}
              profiles={profiles.data ?? []}
              error={methods.error || accounts.error || profiles.error}
              onChange={refreshOperations}
              roles={fixture.roles}
              routes={state.roleRoutes}
              onChangeRoute={handleChangeRoute}
              poolOptions={poolOptions}
            />
          )}

          {space === 'engines' && (
            <EnginesStage
              endpoints={state.endpoints}
              strategies={state.poolStrategies}
              onToggleEndpoint={handleToggleEndpoint}
              onSimulateCooldown={handleSimulateCooldown}
              onChangeStrategy={handleChangeStrategy}
              onAddEndpoint={handleAddEndpoint}
            />
          )}

          {space === 'cleanup' && (
            <CleanupStage
              items={fixture.cleanup}
              cleanedIds={cleanedIds}
              onClean={(id) => setCleanedIds((prev) => [...prev, id])}
            />
          )}

          {space === 'settings' && <section className="space-view">
            <div className="detail-bar"><div className="detail-bar-inner"><span className="detail-bar-title">设置</span></div></div>
            <div className="detail-scroll"><div className="detail-stream-col">
              <label className="ops-line">外观<select value={theme} onChange={(e) => setTheme(e.target.value as typeof theme)}>
                <option value="dark">深色</option><option value="light">浅色</option></select></label>
              <div className="ops-line"><span>本地缓存 · {cacheBytes} MB</span><button className="btn-xs" onClick={() => selectSpace('cleanup')}>清理与缓存</button></div>
            </div></div>
          </section>}

          {((space === 'ceo' && ceoLog.length > 0) || (space === 'code' && codeLog.length > 0)) && (
            <div
              className="mono"
              style={{
                flex: 'none',
                borderTop: '1px solid var(--line)',
                padding: '5px 20px',
                fontSize: 11,
                color: 'var(--dim)',
                maxHeight: 54,
                overflowY: 'auto',
              }}
            >
              {(space === 'code' ? codeLog : ceoLog).slice(-3).map((line, i) => (
                <div key={i}>{line}</div>
              ))}
            </div>
          )}
        </main>

        <RightTelemetryRail
          playbookRun={currentRun}
          methodTitle={currentMethod?.title}
          stepTitle={currentStep?.title}
          binding={currentBinding}
          contextLabel={lastStudio === 'code' ? worktree : activeVideoProject.label}
          freeModel={model}
          bindingError={methods.error || bindings.error || (lastStudio === 'video' ? accounts.error : undefined)}
          onChangeRunTier={changeRunTier}
          fixture={fixture}
          activeTab={rtab}
          isVideo={isVideo}
          isTauriMode={bridge.mode === 'tauri'}
          lang={lang}
          overview={overviewMetrics}
          history={tauriHistoryMetrics}
          quota={fixture.quota}
          quotaAccountId={quotaAccountId}
          autoWake={autoWake}
          cycleRange={cycleRange}
          drillColumnId={drillColumnId}
          ctxExpanded={ctxExpanded}
          historyView={historyView}
          historyPeriod={historyPeriod}
          priceSynced={priceSynced}
          liveScope={liveScope}
          liveSource={liveSource}
          liveSearch={liveSearch}
          stoppedSessionIds={stoppedSessionIds}
          confirmStopId={confirmStopId}
          focusedVideoNode={focusedVideoNode}
          inspectorParams={inspectorParams}
          assistantMessages={assistantMessages}
          assistantQueue={assistantQueue}
          onSelectTab={setRtab}
          onToggleLang={setLang}
          onRefresh={() => {
            refreshOperations();
            setRefreshTick((n) => n + 1);
            if (bridge.mode === 'tauri') {
              void getTelemetryOverview(activeThreadIdRef.current)
                .then(setTauriTelemetry)
                .catch(() => {});
            }
          }}
          onSelectAccount={setQuotaAccountId}
          onToggleWake={(poolId) =>
            setAutoWake((prev) => ({ ...prev, [poolId]: !prev[poolId] }))
          }
          onChangeCycleRange={(r) => {
            setCycleRange(r);
            setDrillColumnId(null);
          }}
          onDrill={setDrillColumnId}
          onToggleCtx={() => setCtxExpanded((v) => !v)}
          onChangeHistoryView={setHistoryView}
          onChangeHistoryPeriod={setHistoryPeriod}
          onSyncPrice={() => setPriceSynced(true)}
          onChangeLiveScope={setLiveScope}
          onChangeLiveSource={setLiveSource}
          onChangeLiveSearch={setLiveSearch}
          onAskStop={setConfirmStopId}
          onConfirmStop={(id) => {
            setStoppedSessionIds((prev) => [...prev, id]);
            setConfirmStopId(null);
          }}
          onOpenSpace={selectSpace}
          onDirectRun={() => {
            setStoppedSessionIds([]);
            setConfirmStopId(null);
          }}
          onAssistantSend={handleAssistantSend}
          onAssistantSuggestion={handleAssistantSuggestion}
          onRemoveAssistantQueue={(id) =>
            setAssistantQueue((prev) => prev.filter((q) => q.id !== id))
          }
          onChangeInspectorParam={(key, value) =>
            setInspectorParams((prev) => ({ ...prev, [key]: value }))
          }
        />
      </div>

      <span className="sr-only" aria-live="polite">
        {bridge.kernelConnected ? 'Tauri 内核已连接' : '预览模式'}
      </span>
    </div>
  );
}
