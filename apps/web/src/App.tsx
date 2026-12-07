/**
 * Top-level Meridian workbench shell: orchestrates the 3-column agy-monochrome layout,
 * derived telemetry, Tauri kernel sync, and studio stages.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type {
  ContextBreakdown,
  LlmCallTelemetry,
  PlaybookLaunchRequest,
  PlaybookRun,
  ProfileTierId,
  StudioId,
} from './contracts/os.ts';
import {
  detectBridgeMode,
  getTelemetryOverview,
  launchPlaybookRun,
  listAccounts,
  listAttentionQueue,
  listCliDriverPresets,
  listRoleProfiles,
  listUnifiedMethods,
  setRunTier,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from './lib/bridge.ts';
import { createInitialPreviewState } from './lib/preview-data.ts';
import { formatTimecode } from './lib/telemetry-math.ts';
import { useBridgeQuery } from './lib/use-playbooks.ts';
import {
  createWorkspaceFixtures,
  type CycleRangeId,
  type HistoryPeriodId,
  type HistoryViewId,
  type LiveScopeId,
  type LiveSourceId,
  type RightTabId,
  type SpaceId,
  type VideoCanvasNode,
  type VideoProjectEntry,
  type WorkspaceFixtures,
} from './lib/workspace-fixtures.ts';
import { CenterStageRouter } from './app/CenterStageRouter.tsx';
import { useDerivedTelemetry } from './app/useDerivedTelemetry.ts';
import { useTauriKernelSync } from './app/useTauriKernelSync.ts';
import { useWorkbenchActions } from './app/useWorkbenchActions.ts';
import type { ComposerQueueItem } from './shell/Composer.tsx';
import { LeftRail } from './shell/LeftRail.tsx';
import { RightTelemetryRail, type AssistantMessage } from './shell/RightTelemetryRail.tsx';
import { TitleBar } from './shell/TitleBar.tsx';
import type { BrowserState } from './stages/BrowserTakeoverStage.tsx';
import type { CeoTab } from './stages/CeoInboxStage.tsx';
import type { VideoModeTab } from './studios/video/VideoStudioStage.tsx';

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
  const cliPresets = useBridgeQuery(listCliDriverPresets);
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
  const [expandedProjectIds, setExpandedProjectIds] = useState<string[]>(() =>
    fixture.leftRail.codeProjects.filter((g) => g.defaultExpanded).map((g) => g.id),
  );

  /* ---------- CEO inbox & composers ---------- */
  const [ceoTab, setCeoTab] = useState<CeoTab>('收件箱');
  const [resolvedApprovals, setResolvedApprovals] = useState<Record<string, string>>({});
  const [runningTaskIds, setRunningTaskIds] = useState<string[]>(() =>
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

  /* ---------- browser / code / video ---------- */
  const [browserState, setBrowserState] = useState<BrowserState>('paused_handoff');
  const [captureCount, setCaptureCount] = useState(0);
  const [revertedPaths, setRevertedPaths] = useState<string[]>([]);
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
  const [cleanedIds, setCleanedIds] = useState<string[]>([]);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  useTauriKernelSync({
    bridge,
    activeThreadIdRef,
    tauriThreadsRef,
    setActiveThreadId,
    setTauriTelemetry,
    setTauriThreads,
    setTauriWorkspaces,
    setTauriRuntimeCalls,
    setTauriContextByThread,
    setState,
    setResolvedApprovals,
    setOperationsRevision,
    setCeoLog,
    setCodeLog,
  });

  const isVideo = space === 'video';
  const worktree = activeWorktreeId ?? 'wt-os-pool';

  const {
    pushMessage,
    handleCeoSend,
    handleCodeSend,
    handleResolveApproval,
    handleChangeRoute,
    handleToggleEndpoint,
    handleSimulateCooldown,
    handleChangeStrategy,
    handleAddEndpoint,
    handleAddCliEndpoint,
  } = useWorkbenchActions({
    bridge,
    state,
    setState,
    tauriWorkspaces,
    tauriThreadsRef,
    activeThreadIdRef,
    setActiveThreadId,
    setTauriThreads,
    setTauriTelemetry,
    pendingItems: pending.data,
    setResolvedApprovals,
    refreshOperations,
    model,
    effort,
    route,
    worktree,
    activeWorktreeId,
    codeRuns,
    setCodeRuns,
    setCeoQueue,
    setCodeQueue,
    setCeoLog,
    setCodeLog,
  });

  const derived = useDerivedTelemetry({
    bridge,
    fixture,
    state,
    tauriTelemetry,
    tauriThreads,
    tauriWorkspaces,
    tauriRuntimeCalls,
    tauriContextByThread,
    activeThreadId,
    pendingItems: pending.data,
    resolvedApprovals,
    runningTaskIds,
    focusedVideoNodeId,
    activeVideoProjectId,
    worktree,
    lastStudio,
    codeRuns,
    accountsData: accounts.data,
    methodsData: methods.data,
    cleanedIds,
    refreshTick,
  });

  const launchCodeRun = async (request: PlaybookLaunchRequest) => {
    const run = await launchPlaybookRun(request);
    setCodeRuns((prev) => ({ ...prev, [request.worktree_id]: run }));
    refreshOperations();
  };

  const changeRunTier = async (tier: ProfileTierId | null) => {
    if (!derived.currentRun || !derived.currentStep) return;
    const updated = await setRunTier(derived.currentRun.id, derived.currentStep.owner_role, tier);
    if (lastStudio === 'code') setCodeRuns((prev) => ({ ...prev, [worktree]: updated }));
    refreshOperations();
  };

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

  const handleAssistantSend = (text: string) => {
    const now = Date.now();
    setAssistantMessages((prev) => [
      ...prev,
      { id: `am_u_${now}`, role: 'user', text },
      {
        id: `am_a_${now + 1}`,
        role: 'assistant',
        text: `已带入「${derived.focusedVideoNode.label}」上下文：${derived.focusedVideoNode.summary}。指令已排队至视频导演。`,
      },
    ]);
  };

  const handleFocusNode = (node: VideoCanvasNode) => {
    setFocusedVideoNodeId(node.id);
    if (node.id === 'main_cut') {
      setInspectorParams((prev) => ({
        ...prev,
        duration: formatTimecode(derived.activeVideoProject.durationSec),
      }));
    }
  };

  const crumb = CRUMBS[space];

  return (
    <div className="app-frame">
      <TitleBar
        crumbRoot={crumb.root}
        crumbCurrent={
          isVideo ? derived.activeVideoProject.label : space === 'code' ? worktree : crumb.current
        }
        parallelCount={derived.parallelCount}
        pendingCount={derived.pendingCount}
        costUsd={derived.liveCostUsd}
        theme={theme}
        rightCollapsed={rightCollapsed}
        onToggleTheme={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
        onToggleRight={() => setRightCollapsed((v) => !v)}
        onOpenInbox={() => {
          setCeoTab('收件箱');
          selectSpace('ceo');
        }}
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
          cacheBytes={derived.cacheBytes}
          pendingCount={derived.pendingCount}
          onSelectSpace={selectSpace}
          onSelectWorktree={handleSelectWorktree}
          onSelectVideoProject={handleSelectVideoProject}
          onToggleProject={handleToggleProject}
          onToggleCompact={() => setLeftCompact((v) => !v)}
          onNewVideoProject={() => selectSpace('video')}
          onNewWorktree={() => selectSpace('code')}
        />

        <CenterStageRouter
          space={space}
          fixture={fixture}
          state={state}
          theme={theme}
          ceoTab={ceoTab}
          setCeoTab={setCeoTab}
          approvalCards={derived.approvalCards}
          accountsData={accounts.data ?? []}
          accountError={accounts.error}
          inboxError={pending.error}
          methodsData={methods.data ?? []}
          profilesData={profiles.data ?? []}
          catalogError={methods.error}
          rolesError={methods.error || accounts.error || profiles.error}
          playbookError={methods.error || accounts.error || derived.bindings.error}
          resolvedApprovals={resolvedApprovals}
          runningTaskIds={runningTaskIds}
          setRunningTaskIds={setRunningTaskIds}
          ceoQueue={ceoQueue}
          setCeoQueue={setCeoQueue}
          codeQueue={codeQueue}
          setCodeQueue={setCodeQueue}
          model={model}
          setModel={setModel}
          effort={effort}
          setEffort={setEffort}
          route={route}
          setRoute={setRoute}
          parallelCount={derived.parallelCount}
          pendingCount={derived.pendingCount}
          liveCostUsd={derived.liveCostUsd}
          browserState={browserState}
          setBrowserState={setBrowserState}
          captureCount={captureCount}
          setCaptureCount={setCaptureCount}
          worktree={worktree}
          codeScope={derived.codeScope}
          codeRuns={codeRuns}
          worktreeDiffs={derived.worktreeDiffs}
          revertedPaths={revertedPaths}
          setRevertedPaths={setRevertedPaths}
          activeVideoProject={derived.activeVideoProject}
          videoMode={videoMode}
          setVideoMode={setVideoMode}
          focusedVideoNodeId={focusedVideoNodeId}
          zoomPct={zoomPct}
          setZoomPct={setZoomPct}
          drawerCollapsed={drawerCollapsed}
          setDrawerCollapsed={setDrawerCollapsed}
          videoFrozen={!!derived.videoAccount?.frozen}
          videoRun={derived.videoRun}
          currentMethod={derived.currentMethod}
          currentVersion={derived.currentVersion}
          bindingsData={derived.bindings.data}
          poolOptions={derived.poolOptions}
          cliPresets={cliPresets.data}
          cleanedIds={cleanedIds}
          setCleanedIds={setCleanedIds}
          cacheBytes={derived.cacheBytes}
          ceoLog={ceoLog}
          codeLog={codeLog}
          onRefreshOperations={refreshOperations}
          onSelectSpace={selectSpace}
          onResolveApproval={handleResolveApproval}
          onCeoSend={handleCeoSend}
          onCodeSend={handleCodeSend}
          onLaunchCodeRun={launchCodeRun}
          onPushMessage={pushMessage}
          onFocusVideoNode={handleFocusNode}
          onChangeRoute={handleChangeRoute}
          onToggleEndpoint={handleToggleEndpoint}
          onSimulateCooldown={handleSimulateCooldown}
          onChangeStrategy={handleChangeStrategy}
          onAddEndpoint={handleAddEndpoint}
          onAddCliEndpoint={handleAddCliEndpoint}
          onChangeTheme={setTheme}
        />

        <RightTelemetryRail
          playbookRun={derived.currentRun}
          methodTitle={derived.currentMethod?.title}
          stepTitle={derived.currentStep?.title}
          binding={derived.currentBinding}
          contextLabel={lastStudio === 'code' ? worktree : derived.activeVideoProject.label}
          freeModel={model}
          bindingError={
            methods.error ||
            derived.bindings.error ||
            (lastStudio === 'video' ? accounts.error : undefined)
          }
          onChangeRunTier={changeRunTier}
          fixture={fixture}
          activeTab={rtab}
          isVideo={isVideo}
          isTauriMode={bridge.mode === 'tauri'}
          lang={lang}
          overview={derived.overviewMetrics}
          history={derived.tauriHistoryMetrics}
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
          focusedVideoNode={derived.focusedVideoNode}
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
          onAssistantSuggestion={(text) =>
            setAssistantQueue((prev) => [...prev, { id: `aq_${Date.now()}`, text }])
          }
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
