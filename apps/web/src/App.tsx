import { useEffect, useMemo, useState } from 'react';
import type { PoolEndpoint, RoutingStrategy, RoleRoute } from './contracts/os.ts';
import { detectBridgeMode } from './lib/bridge.ts';
import { createInitialPreviewState } from './lib/preview-data.ts';
import { summarizeCostAttribution } from './lib/telemetry-math.ts';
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
import { BrowserTakeoverStage, type BrowserState } from './stages/BrowserTakeoverStage.tsx';
import { CeoInboxStage } from './stages/CeoInboxStage.tsx';
import { CleanupStage, EnginesStage, RolesStage } from './stages/SystemStages.tsx';
import { CodeStudioStage } from './studios/code/CodeStudioStage.tsx';
import { VideoStudioStage, type VideoModeTab } from './studios/video/VideoStudioStage.tsx';
import type { ComposerQueueItem } from './shell/Composer.tsx';
import { LeftRail } from './shell/LeftRail.tsx';
import { RightTelemetryRail, type AssistantMessage } from './shell/RightTelemetryRail.tsx';
import { TitleBar } from './shell/TitleBar.tsx';

const CRUMBS: Record<SpaceId, { root: string; current: string }> = {
  ceo: { root: 'Meridian', current: 'CEO 部门 · 收件箱' },
  code: { root: '代码开发', current: 'Meridian · wt-os-pool' },
  video: { root: '视频生产', current: '春季发布会 60s' },
  browser: { root: 'CEO 部门', current: '实时浏览器接管' },
  roles: { root: 'Meridian', current: '分工矩阵' },
  engines: { root: 'Meridian', current: '引擎与算力' },
  cleanup: { root: 'Meridian', current: '清理与缓存' },
};

export function App() {
  const bridge = detectBridgeMode();
  const [fixture] = useState<WorkspaceFixtures>(() => createWorkspaceFixtures());
  const [state, setState] = useState(() => createInitialPreviewState());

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
  const [activeVideoProjectId, setActiveVideoProjectId] = useState<string>(
    fixture.video.projectId,
  );
  const [expandedProjectIds, setExpandedProjectIds] = useState<string[]>(
    fixture.leftRail.codeProjects.filter((g) => g.defaultExpanded).map((g) => g.id),
  );

  /* ---------- CEO inbox ---------- */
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
    duration: '00:08.0',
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

  const isVideo = space === 'video';

  /* ---------- derived telemetry ---------- */
  const attribution = useMemo(
    () => summarizeCostAttribution(state.llmCalls, state.mediaJobs, 'all'),
    [state.llmCalls, state.mediaJobs, refreshTick],
  );
  const liveCostUsd = attribution.company.total_cost_usd + 0.76;
  const pendingCount = fixture.ceo.approvals.length - Object.keys(resolvedApprovals).length;
  const parallelCount = runningTaskIds.length;

  const focusedVideoNode: VideoCanvasNode =
    fixture.video.nodes.find((n) => n.id === focusedVideoNodeId) ?? fixture.video.nodes[0];
  const activeVideoProject: VideoProjectEntry =
    fixture.leftRail.videoProjects.find((p) => p.id === activeVideoProjectId) ??
    fixture.leftRail.videoProjects[0];

  const cacheBytes =
    fixture.leftRail.cacheBytes -
    fixture.cleanup
      .filter((c) => cleanedIds.includes(c.id))
      .reduce((sum, c) => sum + c.bytesMb, 0);

  /* ---------- navigation ---------- */
  const selectSpace = (next: SpaceId) => {
    setSpace(next);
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

  const handleCeoSend = (text: string) => {
    pushMessage('ceo', `已派发 · ${model} · ${effort} · ${route} · ${text}`);
    setCeoQueue((prev) => prev.slice(1));
  };

  const handleCodeSend = (text: string) => {
    pushMessage('code', `已派发至 ${activeWorktreeId ?? 'wt-os-pool'} · ${model} · ${text}`);
    setCodeQueue((prev) => prev.slice(1));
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
      setInspectorParams((prev) => ({ ...prev, duration: '00:08.0' }));
    }
  };

  const handleTriggerExport = () => {
    setState((prev) => {
      if (prev.renderActive < prev.renderLimit) {
        return { ...prev, renderActive: prev.renderActive + 1 };
      }
      return { ...prev, renderQueued: prev.renderQueued + 1 };
    });
  };

  /* ---------- systems ---------- */
  const handleChangeRoute = (roleId: string, poolId: string) => {
    if (!poolId) return;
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
              studio_id: 'code' as const,
              primary_pool_id: poolId,
              fallback_pool_ids: [],
            },
          ];
      return { ...prev, roleRoutes };
    });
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
        crumbCurrent={crumb.current}
        parallelCount={parallelCount}
        pendingCount={pendingCount}
        costUsd={liveCostUsd}
        theme={theme}
        rightCollapsed={rightCollapsed}
        onToggleTheme={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
        onToggleRight={() => setRightCollapsed((v) => !v)}
        onOpenInbox={() => selectSpace('ceo')}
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
              fixture={fixture.ceo}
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
              onResolveApproval={(id, decision) =>
                setResolvedApprovals((prev) => ({ ...prev, [id]: decision }))
              }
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
              fixture={fixture.code}
              diffs={fixture.codeDiffs}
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
              fixture={fixture.video}
              project={activeVideoProject}
              mode={videoMode}
              focusedNodeId={focusedVideoNodeId}
              zoomPct={zoomPct}
              drawerCollapsed={drawerCollapsed}
              renderLimit={state.renderLimit}
              renderActive={state.renderActive}
              renderQueued={state.renderQueued}
              leases={state.leases}
              onChangeMode={setVideoMode}
              onFocusNode={handleFocusNode}
              onChangeZoom={setZoomPct}
              onToggleDrawer={() => setDrawerCollapsed((v) => !v)}
              onTriggerExport={handleTriggerExport}
            />
          )}

          {space === 'roles' && (
            <RolesStage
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

          {(ceoLog.length > 0 || codeLog.length > 0) && (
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
          fixture={fixture}
          activeTab={rtab}
          isVideo={isVideo}
          lang={lang}
          overview={fixture.overview}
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
          onRefresh={() => setRefreshTick((n) => n + 1)}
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
