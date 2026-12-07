/**
 * Unified Workbench Context: composes shell navigation, persisted preferences,
 * Tauri kernel live sync or external-seed hydration, pi thread tree / live streaming,
 * CodeStudioPort, VideoFocusSelection + pendingInspectorPatch, and derived telemetry.
 */
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type ReactNode,
  type SetStateAction,
} from 'react';
import type {
  CeoViewData,
  CleanupItemViewData,
  CliDriverPreset,
  CodeProjectGroup,
  ContextBreakdown,
  LiveSessionViewData,
  LlmCallTelemetry,
  McnAccount,
  MediaJobTelemetry,
  PlaybookLaunchRequest,
  PlaybookRun,
  PoolEndpoint,
  ProfileTierId,
  QuotaCycleSnapshot,
  RightTabId,
  RoleProfile,
  RoleRoute,
  RoleViewData,
  RoutingStrategy,
  SpaceId,
  StudioId,
  StudioSessionCtx,
  ThreadNode,
  ThreadRecord,
  UnifiedMethod,
  VideoProjectEntry,
  WorkflowRecord,
} from '../contracts/os.ts';
import type { VideoFocusSelection, VideoModeTab } from '../contracts/video-studio.ts';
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
  type RuntimeBridgeInfo,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../lib/bridge.ts';
import {
  hydrateRelativeTimestamp,
  loadCodeWorkspacesSeed,
  loadShellTelemetrySeed,
  loadVideoWorkspacesSeed,
  type WorktreeSeedContext,
} from '../lib/external-seeds.ts';
import type { Locale } from '../lib/i18n.ts';
import {
  DEFAULT_EFFORT,
  DEFAULT_MODEL,
  DEFAULT_RIGHT_TAB,
  DEFAULT_ROUTE,
  DEFAULT_SPACE,
  DEFAULT_VIDEO_MODE,
  EFFORT_OPTIONS,
  MODEL_OPTIONS,
  ROUTE_OPTIONS,
} from '../lib/studio-options.ts';
import { formatTimecode } from '../lib/telemetry-math.ts';
import {
  EMPTY_HISTORY_MODEL,
  EMPTY_OVERVIEW_MODEL,
  EMPTY_QUOTA_MODEL,
  type HistoryTelemetryModel,
  type OverviewTelemetryModel,
  type QuotaTelemetryModel,
  type ThreadTurnMessage,
} from '../lib/telemetry-models.ts';
import { useBridgeQuery } from '../lib/use-playbooks.ts';
import type { ComposerQueueItem } from '../shell/Composer.tsx';
import type { AssistantMessage } from '../shell/right-rail/formatters.ts';
import type { BrowserMode } from '../lib/bridge.ts';
import {
  createCodeStudioPort,
  type CodeStudioPort,
} from '../studios/code/ports/codeStudioPort.ts';
import { useDerivedTelemetry } from './useDerivedTelemetry.ts';
import { useLocalPreference } from './useLocalPreference.ts';
import { useTauriKernelSync } from './useTauriKernelSync.ts';
import { useWorkbenchActions } from './useWorkbenchActions.ts';

const EMPTY_CEO_VIEW_DATA: CeoViewData = {
  subtitle: '需要你拍板的事项、进行中的任务与全局派活',
  approvals: [],
  browser: {
    sessionLabel: '未配置接管会话',
    url: '',
    bannerText: '当前暂无需要人工登录或二次验证的网页会话',
    pageTitle: '浏览器协助视口',
    pageDetail: '',
    cursorLabel: '空闲',
    metrics: [],
    confirmTitle: '',
    confirmDetail: '',
  },
  running: [],
  dock: [],
  queueSeed: '',
};

const DEFAULT_VIDEO_WORKFLOW: WorkflowRecord = {
  workspace_id: 'ws_vid_mv',
  studio_id: 'video',
  method_id: 'method_video_launch',
  active_phase: 'rough_cut',
  high_water_phase: 'rough_cut',
  ready_turn_seq: 1,
  current_turn_seq: 2,
  steps: [
    { id: 'st_script', title: '脚本定稿', phase: 'script', status: 'done' },
    { id: 'st_voice', title: '旁白配音', phase: 'voice', status: 'done' },
    { id: 'st_rough', title: '粗剪合片', phase: 'rough_cut', status: 'in_progress' },
    { id: 'st_export', title: '最终导出', phase: 'final_export', status: 'pending' },
  ],
  gates: [
    { phase: 'rough_cut', required_packs: ['voice', 'composition'], human_confirm: true },
  ],
};

function nodesToTurnMessages(threadId: string, nodes: ThreadNode[]): ThreadTurnMessage[] {
  return nodes
    .filter((n) => n.thread_id === threadId)
    .sort((a, b) => a.turn_seq - b.turn_seq || a.created_at_ms - b.created_at_ms)
    .map((n) => ({
      id: n.id,
      threadId: n.thread_id,
      nodeId: n.id,
      role: n.payload.role,
      text: n.payload.text,
      workedSteps: n.payload.worked_steps ?? [],
      focusLabel: n.payload.focus_label,
      trackLabel: n.payload.track_label,
      costUsd: n.payload.cost_usd,
      tokensSummary: n.payload.tokens_summary,
      streaming: false,
      status: 'completed',
      createdAtMs: n.created_at_ms,
    }));
}

export interface WorkbenchContextValue {
  bridge: RuntimeBridgeInfo;
  codePort: CodeStudioPort;

  /* Preferences & Shell */
  lang: Locale;
  setLang: (next: Locale) => void;
  space: SpaceId;
  selectSpace: (next: SpaceId) => void;
  rtab: RightTabId;
  setRtab: (tab: RightTabId) => void;
  openRightTab: (tab: RightTabId) => void;
  videoRightMode: 'creation' | 'telemetry';
  setVideoRightMode: (mode: 'creation' | 'telemetry') => void;
  leftCompact: boolean;
  setLeftCompact: (next: boolean | ((prev: boolean) => boolean)) => void;
  rightCollapsed: boolean;
  setRightCollapsed: (next: boolean | ((prev: boolean) => boolean)) => void;
  videoAutoCompact: boolean;
  setVideoAutoCompact: (next: boolean | ((prev: boolean) => boolean)) => void;
  paletteOpen: boolean;
  setPaletteOpen: Dispatch<SetStateAction<boolean>>;

  /* Dynamic Left Rail Catalog */
  videoProjects: VideoProjectEntry[];
  codeProjects: CodeProjectGroup[];
  activeVideoProjectId: string;
  activeWorktreeId: string | null;
  worktree: string;
  expandedProjectIds: string[];
  handleSelectVideoProject: (project: VideoProjectEntry) => void;
  handleSelectWorktree: (worktreeId: string, target: SpaceId) => void;
  handleToggleProject: (projectId: string) => void;
  createVideoProject: (label: string) => void;
  createWorktree: (label: string, groupId?: string) => void;

  /* Operations & Kernel */
  endpoints: PoolEndpoint[];
  roleRoutes: RoleRoute[];
  poolStrategies: Record<string, RoutingStrategy>;
  quotaCycles: QuotaCycleSnapshot[];
  accountsData: McnAccount[];
  accountError?: string;
  inboxError?: string;
  methodsData: UnifiedMethod[];
  profilesData: RoleProfile[];
  catalogError?: string;
  rolesError?: string;
  playbookError?: string;
  cliPresets?: CliDriverPreset[];
  tauriThreads: ThreadSummary[] | null;
  threads: ThreadRecord[];
  branchLeavesByThread: Record<string, string[]>;
  activeThreadId: string | null;
  selectThread: (threadId: string, studioId?: StudioId | SpaceId) => void;
  forkThread: (threadId: string, fromNodeId: string, title?: string) => Promise<ThreadRecord | null>;
  switchBranch: (threadId: string, leafNodeId: string) => Promise<void>;
  steerTurn: (threadId: string, text: string) => Promise<boolean>;
  cancelTurn: (threadId: string) => Promise<void>;
  registerWorkspace: (
    studioId: StudioId,
    rootPath: string,
    displayName?: string,
  ) => Promise<WorkspaceSummary | null>;
  refreshOperations: () => void;
  refreshTelemetry: () => void;

  /* CEO, Browser, Code, Video & Cleanup */
  ceoViewData: CeoViewData;
  rolesCatalog: RoleViewData[];
  cleanupItems: CleanupItemViewData[];
  liveSessions: LiveSessionViewData[];
  worktreeSeedContexts: Record<string, WorktreeSeedContext>;
  modelOptions: string[];
  effortOptions: string[];
  routeOptions: string[];

  ceoTab: CeoTab;
  setCeoTab: (tab: CeoTab) => void;
  resolvedApprovals: Record<string, string>;
  runningTaskIds: string[];
  setRunningTaskIds: Dispatch<SetStateAction<string[]>>;
  ceoQueue: ComposerQueueItem[];
  setCeoQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  codeQueue: ComposerQueueItem[];
  setCodeQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  model: string;
  setModel: (v: string) => void;
  effort: string;
  setEffort: (v: string) => void;
  route: string;
  setRoute: (v: string) => void;
  ceoLog: string[];
  codeLog: string[];
  clearLogs: (target: 'ceo' | 'code') => void;
  codeMessages: ThreadTurnMessage[];
  codeSessionCtx: StudioSessionCtx;
  videoSessionCtx: StudioSessionCtx;

  browserState: BrowserMode;
  setBrowserState: (s: BrowserMode) => void;
  captureCount: number;
  setCaptureCount: Dispatch<SetStateAction<number>>;

  codeRuns: Record<string, PlaybookRun>;
  videoMode: VideoModeTab;
  setVideoMode: (m: VideoModeTab) => void;
  videoFocusSelection: VideoFocusSelection | null;
  setVideoFocusSelection: (selection: VideoFocusSelection | null) => void;
  pendingInspectorPatch: Record<string, string> | null;
  clearPendingInspectorPatch: () => void;
  patchVideoInspector: (patch: Record<string, string>) => void;
  videoWorkflow: WorkflowRecord | null;
  approveVideoPhaseGate: (nextPhase: string) => Promise<void>;
  inspectorParams: Record<string, string>;
  setInspectorParam: (key: string, value: string) => void;
  assistantMessages: AssistantMessage[];
  clearAssistantMessages: () => void;
  assistantQueue: ComposerQueueItem[];
  setAssistantQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  handleAssistantSend: (text: string, focus?: VideoFocusSelection | null) => Promise<boolean>;

  cleanedIds: string[];
  setCleanedIds: Dispatch<SetStateAction<string[]>>;
  lastStudio: StudioId;

  /* Actions & Derived */
  actions: ReturnType<typeof useWorkbenchActions>;
  derived: ReturnType<typeof useDerivedTelemetry>;
  launchCodeRun: (request: PlaybookLaunchRequest) => Promise<void>;
  changeRunTier: (tier: ProfileTierId | null) => Promise<void>;
}

export type CeoTab = '收件箱' | '账号产线' | '部门日报';

const WorkbenchContext = createContext<WorkbenchContextValue | null>(null);

export function WorkbenchProvider({ children }: { children: ReactNode }) {
  const bridge = useMemo(() => detectBridgeMode(), []);
  const [tauriTelemetry, setTauriTelemetry] = useState<TelemetryOverview | null>(null);
  const [operationsRevision, setOperationsRevision] = useState(0);
  const refreshOperations = useCallback(() => setOperationsRevision((n) => n + 1), []);

  const methods = useBridgeQuery(listUnifiedMethods, operationsRevision);
  const accounts = useBridgeQuery(listAccounts, operationsRevision);
  const profiles = useBridgeQuery(listRoleProfiles);
  const cliPresets = useBridgeQuery(listCliDriverPresets);
  const readPending = useCallback(() => listAttentionQueue(false), []);
  const pending = useBridgeQuery(readPending, operationsRevision);

  /* ---------- Runtime State (hydrated via Tauri IPC or external JSON seeds) ---------- */
  const [endpoints, setEndpoints] = useState<PoolEndpoint[]>([]);
  const [roleRoutes, setRoleRoutes] = useState<RoleRoute[]>([]);
  const [poolStrategies, setPoolStrategies] = useState<Record<string, RoutingStrategy>>({});
  const [quotaCycles, setQuotaCycles] = useState<QuotaCycleSnapshot[]>([]);
  const [threads, setThreads] = useState<ThreadRecord[]>([]);
  const [threadNodes, setThreadNodes] = useState<ThreadNode[]>([]);
  const [branchLeavesByThread, setBranchLeavesByThread] = useState<Record<string, string[]>>({});
  const [messagesByThread, setMessagesByThread] = useState<Record<string, ThreadTurnMessage[]>>({});
  const [llmCalls, setLlmCalls] = useState<LlmCallTelemetry[]>([]);
  const [mediaJobs, setMediaJobs] = useState<MediaJobTelemetry[]>([]);

  const [ceoViewData, setCeoViewData] = useState<CeoViewData>(EMPTY_CEO_VIEW_DATA);
  const [rolesCatalog, setRolesCatalog] = useState<RoleViewData[]>([]);
  const [cleanupItems, setCleanupItems] = useState<CleanupItemViewData[]>([]);
  const [baseCacheBytes, setBaseCacheBytes] = useState<number>(0);
  const [liveSessions, setLiveSessions] = useState<LiveSessionViewData[]>([]);
  const [seedOverview, setSeedOverview] = useState<OverviewTelemetryModel>(EMPTY_OVERVIEW_MODEL);
  const [seedQuota, setSeedQuota] = useState<QuotaTelemetryModel>(EMPTY_QUOTA_MODEL);
  const [seedHistory, setSeedHistory] = useState<HistoryTelemetryModel>(EMPTY_HISTORY_MODEL);
  const [worktreeSeedContexts, setWorktreeSeedContexts] = useState<
    Record<string, WorktreeSeedContext>
  >({});

  const [tauriThreads, setTauriThreads] = useState<ThreadSummary[] | null>(null);
  const [tauriWorkspaces, setTauriWorkspaces] = useState<WorkspaceSummary[]>([]);
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [tauriRuntimeCalls, setTauriRuntimeCalls] = useState<LlmCallTelemetry[]>([]);
  const [tauriContextByThread, setTauriContextByThread] = useState<
    Record<string, ContextBreakdown>
  >({});
  const activeThreadIdRef = useRef<string | null>(null);
  const tauriThreadsRef = useRef<ThreadSummary[] | null>(null);
  const messagesByThreadRef = useRef<Record<string, ThreadTurnMessage[]>>({});
  activeThreadIdRef.current = activeThreadId;
  tauriThreadsRef.current = tauriThreads;
  messagesByThreadRef.current = messagesByThread;

  /* ---------- Persisted shell preferences ---------- */
  const [lang, setLang] = useLocalPreference<Locale>('lang', 'zh');
  const [rightCollapsed, setRightCollapsed] = useLocalPreference<boolean>('rightCollapsed', false);
  const [videoAutoCompact, setVideoAutoCompact] = useLocalPreference<boolean>(
    'videoAutoCompact',
    true,
  );
  const [expandedProjectIds, setExpandedProjectIds] = useLocalPreference<string[]>(
    'expandedProjectIds',
    ['pg-meridian'],
  );

  const [space, setSpace] = useState<SpaceId>(DEFAULT_SPACE);
  const [rtab, setRtab] = useState<RightTabId>(DEFAULT_RIGHT_TAB);
  const [videoRightMode, setVideoRightMode] = useState<'creation' | 'telemetry'>('creation');
  const [leftCompact, setLeftCompact] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [refreshTick, setRefreshTick] = useState(0);

  /* ---------- Dynamic project catalog ---------- */
  const [videoProjects, setVideoProjects] = useState<VideoProjectEntry[]>([]);
  const [codeProjects, setCodeProjects] = useState<CodeProjectGroup[]>([]);
  const [activeWorktreeId, setActiveWorktreeId] = useState<string | null>(null);
  const [lastStudio, setLastStudio] = useState<StudioId>('video');
  const [codeRuns, setCodeRuns] = useState<Record<string, PlaybookRun>>({});
  const [activeVideoProjectId, setActiveVideoProjectId] = useState<string>('');
  const activeVideoProjectIdRef = useRef(activeVideoProjectId);
  activeVideoProjectIdRef.current = activeVideoProjectId;

  /* ---------- CEO inbox & composers ---------- */
  const [ceoTab, setCeoTab] = useState<CeoTab>('收件箱');
  const [resolvedApprovals, setResolvedApprovals] = useState<Record<string, string>>({});
  const [runningTaskIds, setRunningTaskIds] = useState<string[]>([]);
  const [ceoQueue, setCeoQueue] = useState<ComposerQueueItem[]>([]);
  const [codeQueue, setCodeQueue] = useState<ComposerQueueItem[]>([]);
  const [assistantQueue, setAssistantQueue] = useState<ComposerQueueItem[]>([]);
  const [model, setModel] = useState(DEFAULT_MODEL);
  const [effort, setEffort] = useState(DEFAULT_EFFORT);
  const [route, setRoute] = useState(DEFAULT_ROUTE);
  const [ceoLog, setCeoLog] = useState<string[]>([]);
  const [codeLog, setCodeLog] = useState<string[]>([]);

  /* ---------- Browser / Video / Cleanup ---------- */
  const [browserState, setBrowserState] = useState<BrowserMode>('paused_handoff');
  const [captureCount, setCaptureCount] = useState(0);
  const [videoMode, setVideoMode] = useState<VideoModeTab>(DEFAULT_VIDEO_MODE);
  const [videoFocusSelection, setVideoFocusSelection] = useState<VideoFocusSelection | null>(null);
  const [pendingInspectorPatch, setPendingInspectorPatch] = useState<Record<string, string> | null>(
    null,
  );
  const [videoWorkflow, setVideoWorkflow] = useState<WorkflowRecord | null>(null);
  const [inspectorParams, setInspectorParams] = useState<Record<string, string>>({
    resolution: '1920 × 1080',
    fps: '30 fps',
    duration: '00:00.0',
    audio: '48 kHz 双声道',
  });
  const [cleanedIds, setCleanedIds] = useState<string[]>([]);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', 'dark');
  }, []);

  // Hydrate standalone browser preview cleanly from external JSON seeds.
  useEffect(() => {
    if (bridge.mode === 'tauri') return;
    let cancelled = false;
    const now = Date.now();

    void Promise.all([
      loadShellTelemetrySeed(),
      loadVideoWorkspacesSeed(),
      loadCodeWorkspacesSeed(),
    ])
      .then(([shellSeed, videoSeed, codeSeed]) => {
        if (cancelled) return;
        setEndpoints(shellSeed.endpoints);
        setRoleRoutes(shellSeed.roleRoutes);
        setPoolStrategies(shellSeed.poolStrategies);
        setBaseCacheBytes(shellSeed.leftRail.cacheBytes);
        setCeoViewData(shellSeed.ceo);
        setRolesCatalog(shellSeed.roles);
        setCleanupItems(shellSeed.cleanup);
        setLiveSessions(shellSeed.live);
        setSeedOverview(shellSeed.overview as unknown as OverviewTelemetryModel);
        setSeedQuota(shellSeed.quota as unknown as QuotaTelemetryModel);
        setSeedHistory(shellSeed.history as unknown as HistoryTelemetryModel);
        setRunningTaskIds(
          shellSeed.ceo.running.filter((t) => t.state === 'running').map((t) => t.id),
        );
        if (shellSeed.ceo.queueSeed) {
          setCeoQueue([{ id: 'q_seed', text: shellSeed.ceo.queueSeed }]);
        }

        const hydratedThreads: ThreadRecord[] = shellSeed.threads.map((th) => {
          const ts = hydrateRelativeTimestamp(now, th.offsetMinutes);
          return {
            id: th.id,
            workspace_id: th.workspace_id,
            studio_id: th.studio_id,
            parent_thread_id: th.parent_thread_id,
            role_id: th.role_id,
            title: th.title,
            active_leaf_id: th.active_leaf_id,
            track: th.track,
            ext_session_id: th.ext_session_id,
            isolation_ref: th.isolation_ref,
            status: th.status,
            archived: th.archived,
            created_at_ms: ts,
            updated_at_ms: ts,
          };
        });
        const hydratedNodes: ThreadNode[] = shellSeed.threadNodes.map((n) => ({
          id: n.id,
          thread_id: n.thread_id,
          parent_node_id: n.parent_node_id,
          turn_seq: n.turn_seq,
          kind: n.kind,
          payload: n.payload,
          created_at_ms: hydrateRelativeTimestamp(now, n.offsetMinutes),
        }));
        const msgMap: Record<string, ThreadTurnMessage[]> = {};
        const leafMap: Record<string, string[]> = {};
        for (const th of hydratedThreads) {
          msgMap[th.id] = nodesToTurnMessages(th.id, hydratedNodes);
          const thNodes = hydratedNodes.filter((n) => n.thread_id === th.id);
          const parentSet = new Set(
            thNodes.map((n) => n.parent_node_id).filter((id): id is string => Boolean(id)),
          );
          leafMap[th.id] = thNodes.filter((n) => !parentSet.has(n.id)).map((n) => n.id);
        }
        setThreads(hydratedThreads);
        setThreadNodes(hydratedNodes);
        setBranchLeavesByThread(leafMap);
        setMessagesByThread(msgMap);
        setActiveThreadId((prev) => prev ?? hydratedThreads[0]?.id ?? null);

        setLlmCalls(
          shellSeed.llmCalls.map((c) => ({
            ...c,
            created_at_ms: hydrateRelativeTimestamp(now, c.offsetMinutes),
          })),
        );
        setMediaJobs(
          shellSeed.mediaJobs.map((j) => {
            const ts = hydrateRelativeTimestamp(now, j.offsetMinutes);
            return {
              ...j,
              created_at_ms: ts,
              finished_at_ms: j.status === 'completed' ? ts + (j.duration_ms ?? 0) : null,
            };
          }),
        );

        setVideoProjects(videoSeed.projects);
        const firstVideo = videoSeed.projects[0];
        if (firstVideo) {
          setActiveVideoProjectId((prev) => prev || firstVideo.id);
          setInspectorParams((prev) => ({
            ...prev,
            duration: formatTimecode(firstVideo.durationSec),
          }));
          setVideoWorkflow({ ...DEFAULT_VIDEO_WORKFLOW, workspace_id: firstVideo.workspaceId ?? 'ws_vid_mv' });
        }

        setCodeProjects(codeSeed.codeProjects);
        setWorktreeSeedContexts(codeSeed.worktreeContexts);
        const firstWt = codeSeed.codeProjects[0]?.worktrees[0]?.id ?? null;
        if (firstWt) {
          setActiveWorktreeId((prev) => prev ?? firstWt);
        }
      })
      .catch((err) => {
        if (!cancelled) {
          const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
          setCeoLog((prev) => [
            ...prev,
            `${stamp} · 外部种子加载失败: ${err instanceof Error ? err.message : String(err)}`,
          ]);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [bridge.mode]);

  // Project live Tauri workspaces into LeftRail videoProjects / codeProjects when connected.
  useEffect(() => {
    if (bridge.mode !== 'tauri' || tauriWorkspaces.length === 0) return;

    const vidWs = tauriWorkspaces.filter((w) => w.studio_id === 'video');
    if (vidWs.length > 0) {
      setVideoProjects((prev) => {
        if (prev.length > 0) return prev;
        return vidWs.map((w) => ({
          id: w.id,
          label: w.display_name,
          meta: '00:00',
          pulsing: (tauriThreads ?? []).some((t) => t.workspace_id === w.id && t.status === 'running'),
          subtitle: w.root_path,
          durationSec: 0,
          workspaceId: w.id,
          rootPath: w.root_path,
          shots: [],
        }));
      });
      setActiveVideoProjectId((prev) => prev || vidWs[0]!.id);
    }

    const codeWs = tauriWorkspaces.filter((w) => w.studio_id === 'code');
    if (codeWs.length > 0) {
      const projectedGroups = codeWs.map((w) => {
        const wsThreads = (tauriThreads ?? []).filter(
          (t) => !t.archived && t.workspace_id === w.id && t.studio_id === 'code',
        );
        const worktrees =
          wsThreads.length > 0
            ? wsThreads.map((t) => ({
                id: t.isolation_ref ?? t.id,
                label: t.title,
                space: 'code' as const,
                status:
                  t.status === 'running'
                    ? ('running' as const)
                    : t.status === 'blocked'
                      ? ('review' as const)
                      : ('idle' as const),
                stat: t.status,
                branch: t.isolation_ref ?? undefined,
                rootPath: w.root_path,
              }))
            : [
                {
                  id: `wt-${w.id}`,
                  label: 'main',
                  space: 'code' as const,
                  status: 'idle' as const,
                  stat: '就绪',
                  rootPath: w.root_path,
                },
              ];
        return {
          id: w.id,
          label: w.display_name,
          count: worktrees.length,
          defaultExpanded: true,
          workspaceId: w.id,
          rootPath: w.root_path,
          worktrees,
        };
      });
      setCodeProjects(projectedGroups);
      const firstWorktreeId = projectedGroups[0]?.worktrees[0]?.id ?? null;
      if (firstWorktreeId) {
        setActiveWorktreeId((prev) => prev ?? firstWorktreeId);
      }
    }
  }, [bridge.mode, tauriThreads, tauriWorkspaces]);

  useTauriKernelSync({
    bridge,
    activeThreadId,
    activeThreadIdRef,
    tauriThreadsRef,
    setActiveThreadId,
    setTauriTelemetry,
    setTauriThreads,
    setTauriWorkspaces,
    setTauriRuntimeCalls,
    setTauriContextByThread,
    setThreads,
    setThreadNodes,
    setBranchLeavesByThread,
    setMessagesByThread,
    setEndpoints,
    setRoleRoutes,
    setQuotaCycles,
    setResolvedApprovals,
    setOperationsRevision,
    setCeoLog,
    setCodeLog,
  });

  const modelRef = useRef(model);
  const effortRef = useRef(effort);
  const activeWorktreeIdRef = useRef(activeWorktreeId);
  modelRef.current = model;
  effortRef.current = effort;
  activeWorktreeIdRef.current = activeWorktreeId;

  const codePort = useMemo(
    () =>
      createCodeStudioPort(bridge.kernelConnected, {
        getDefaultTrack: () => ({
          track: 'native',
          pool_id: 'pool_api_sticky',
          model: modelRef.current,
          reasoning_effort: effortRef.current.toLowerCase(),
        }),
        onThreadCreated: (threadId, ctx) => {
          const now = Date.now();
          const newThread: ThreadRecord = {
            id: threadId,
            workspace_id: ctx.workspace_id,
            studio_id: 'code',
            parent_thread_id: null,
            role_id: ctx.role_id,
            title: `Code · ${ctx.workspace_id}`,
            active_leaf_id: null,
            track: {
              track: 'native',
              pool_id: 'pool_api_sticky',
              model: modelRef.current,
              reasoning_effort: effortRef.current.toLowerCase(),
            },
            ext_session_id: null,
            isolation_ref: activeWorktreeIdRef.current,
            status: 'idle',
            archived: false,
            created_at_ms: now,
            updated_at_ms: now,
          };
          setThreads((prev) =>
            prev.some((t) => t.id === threadId) ? prev : [newThread, ...prev],
          );
          if (bridge.mode === 'tauri') {
            setTauriThreads((prev) => {
              const list = prev ?? [];
              return list.some((t) => t.id === threadId) ? list : [newThread, ...list];
            });
          }
          activeThreadIdRef.current = threadId;
          setActiveThreadId(threadId);
        },
      }),
    [bridge.kernelConnected, bridge.mode],
  );

  const worktree = activeWorktreeId ?? 'wt-os-pool';

  const baseActions = useWorkbenchActions({
    bridge,
    endpoints,
    setEndpoints,
    roleRoutes,
    setRoleRoutes,
    poolStrategies,
    setPoolStrategies,
    threads,
    setThreads,
    threadNodes,
    setThreadNodes,
    setBranchLeavesByThread,
    setMessagesByThread,
    messagesByThreadRef,
    tauriWorkspaces,
    setTauriWorkspaces,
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
    activeVideoProjectId,
    activeVideoProjectIdRef,
    codeRuns,
    setCodeRuns,
    setCeoQueue,
    setCodeQueue,
    setCeoLog,
    setCodeLog,
  });

  const derived = useDerivedTelemetry({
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
    ceoViewData,
    cleanupItems,
    baseCacheBytes,
    tauriTelemetry,
    quotaCycles,
    tauriThreads,
    tauriWorkspaces,
    tauriRuntimeCalls,
    tauriContextByThread,
    activeThreadId,
    pendingItems: pending.data,
    resolvedApprovals,
    runningTaskIds,
    activeVideoProjectId,
    videoProjects,
    worktree,
    lastStudio,
    codeRuns,
    accountsData: accounts.data,
    methodsData: methods.data,
    cleanedIds,
    refreshTick,
  });

  const prevSpaceRef = useRef<SpaceId>(DEFAULT_SPACE);
  const leftBeforeVideoRef = useRef<boolean | null>(null);

  const selectSpace = useCallback(
    (next: SpaceId) => {
      const prev = prevSpaceRef.current;
      prevSpaceRef.current = next;
      setSpace(next);
      if (next === 'video' || next === 'code') setLastStudio(next);
      if (videoAutoCompact) {
        if (next === 'video' && prev !== 'video') {
          leftBeforeVideoRef.current = leftCompact;
          setLeftCompact(true);
        } else if (next !== 'video' && prev === 'video' && leftBeforeVideoRef.current !== null) {
          setLeftCompact(leftBeforeVideoRef.current);
          leftBeforeVideoRef.current = null;
        }
      }
      if (next === 'video') {
        setVideoRightMode('creation');
        setRtab((p) => (p !== 'assistant' && p !== 'inspector' ? 'inspector' : p));
      } else {
        setRtab((p) => (p === 'assistant' || p === 'inspector' ? 'overview' : p));
      }
    },
    [leftCompact, videoAutoCompact],
  );

  const openRightTab = useCallback(
    (tab: RightTabId) => {
      setRightCollapsed(false);
      if (prevSpaceRef.current === 'video') {
        setVideoRightMode(tab === 'assistant' || tab === 'inspector' ? 'creation' : 'telemetry');
      }
      setRtab(tab);
    },
    [setRightCollapsed],
  );

  const selectThread = useCallback(
    (threadId: string, target?: StudioId | SpaceId) => {
      activeThreadIdRef.current = threadId;
      setActiveThreadId(threadId);
      const matched = threads.find((t) => t.id === threadId);
      if (matched?.studio_id === 'code' && matched.isolation_ref) {
        setActiveWorktreeId(matched.isolation_ref);
      }
      if (matched?.studio_id === 'video') {
        const project = videoProjects.find((entry) => entry.workspaceId === matched.workspace_id);
        if (project && project.id !== activeVideoProjectId) {
          setActiveVideoProjectId(project.id);
          setVideoFocusSelection(null);
          setPendingInspectorPatch(null);
          setInspectorParams((prev) => ({ ...prev, duration: formatTimecode(project.durationSec) }));
        }
      }
      if (target) {
        selectSpace(target);
      } else if (matched) {
        selectSpace(matched.studio_id);
      }
    },
    [activeVideoProjectId, selectSpace, threads, videoProjects],
  );

  const handleSelectWorktree = useCallback(
    (worktreeId: string, target: SpaceId) => {
      setActiveWorktreeId(worktreeId);
      const wtThread = threads.find(
        (t) =>
          !t.archived &&
          t.studio_id === 'code' &&
          (t.isolation_ref === worktreeId || t.id === worktreeId),
      );
      activeThreadIdRef.current = wtThread ? wtThread.id : null;
      setActiveThreadId(wtThread ? wtThread.id : null);
      selectSpace(target);
    },
    [selectSpace, threads],
  );

  const handleSelectVideoProject = useCallback(
    (project: VideoProjectEntry) => {
      setActiveVideoProjectId(project.id);
      setVideoFocusSelection(null);
      setPendingInspectorPatch(null);
      setInspectorParams((prev) => ({ ...prev, duration: formatTimecode(project.durationSec) }));
      const vidThread = project.workspaceId
        ? threads.find(
            (t) => !t.archived && t.studio_id === 'video' && t.workspace_id === project.workspaceId,
          )
        : undefined;
      activeThreadIdRef.current = vidThread?.id ?? null;
      setActiveThreadId(vidThread?.id ?? null);
      selectSpace('video');
    },
    [selectSpace, threads],
  );

  const handleToggleProject = useCallback(
    (projectId: string) => {
      setExpandedProjectIds((prev) =>
        prev.includes(projectId) ? prev.filter((id) => id !== projectId) : [...prev, projectId],
      );
    },
    [setExpandedProjectIds],
  );

  const createVideoProject = useCallback(
    (rawLabel: string) => {
      const label = rawLabel.trim();
      if (!label) return;
      const id = `vid_${Date.now().toString(36)}`;
      const entry: VideoProjectEntry = {
        id,
        label,
        meta: '00:15',
        pulsing: false,
        subtitle: '新建草稿',
        durationSec: 15,
        workspaceId: bridge.mode === 'tauri' ? undefined : id,
        shots: [],
      };
      setVideoProjects((prev) => [entry, ...prev]);
      setActiveVideoProjectId(id);
      activeThreadIdRef.current = null;
      setActiveThreadId(null);
      setVideoFocusSelection(null);
      setPendingInspectorPatch(null);
      setInspectorParams((prev) => ({ ...prev, duration: formatTimecode(entry.durationSec) }));
      selectSpace('video');
    },
    [bridge.mode, selectSpace],
  );

  const createWorktree = useCallback(
    (rawLabel: string, groupId?: string) => {
      const cleaned = rawLabel.trim();
      if (!cleaned) return;
      const slug = cleaned.startsWith('wt-') ? cleaned : `wt-${cleaned.replace(/\s+/g, '-')}`;
      const targetGroupId = groupId ?? codeProjects[0]?.id ?? 'pg-meridian';
      setCodeProjects((prev) =>
        prev.map((g) => {
          if (g.id !== targetGroupId) return g;
          if (g.worktrees.some((w) => w.id === slug)) return g;
          const nextWts = [
            {
              id: slug,
              label: slug,
              space: 'code' as const,
              status: 'idle' as const,
              stat: '新建',
              branch: `meridian/${slug}`,
            },
            ...g.worktrees,
          ];
          return { ...g, count: nextWts.length, worktrees: nextWts };
        }),
      );
      setExpandedProjectIds((prev) =>
        prev.includes(targetGroupId) ? prev : [...prev, targetGroupId],
      );
      setActiveWorktreeId(slug);
      selectSpace('code');
    },
    [codeProjects, selectSpace, setExpandedProjectIds],
  );

  const launchCodeRun = useCallback(
    async (request: PlaybookLaunchRequest) => {
      const run = await launchPlaybookRun(request);
      setCodeRuns((prev) => ({ ...prev, [request.worktree_id]: run }));
      refreshOperations();
    },
    [refreshOperations],
  );

  const changeRunTier = useCallback(
    async (tier: ProfileTierId | null) => {
      if (!derived.currentRun || !derived.currentStep) return;
      const updated = await setRunTier(derived.currentRun.id, derived.currentStep.owner_role, tier);
      if (lastStudio === 'code') setCodeRuns((prev) => ({ ...prev, [worktree]: updated }));
      refreshOperations();
    },
    [derived.currentRun, derived.currentStep, lastStudio, refreshOperations, worktree],
  );

  const handleAssistantSend = useCallback(
    async (text: string, focusOverride?: VideoFocusSelection | null): Promise<boolean> => {
      const focus = focusOverride ?? videoFocusSelection;
      const sent = await baseActions.handleVideoDirectorSend(
        text,
        derived.activeVideoProject.workspaceId,
        focus ? `${focus.label}` : undefined,
        focus
          ? {
              kind: focus.kind,
              id: focus.id,
              label: focus.label,
              nodeKind: focus.nodeKind,
              params: focus.params,
            }
          : undefined,
        derived.activeVideoThread?.id ?? null,
      );
      if (sent) setAssistantQueue((prev) => prev.filter((item) => item.text !== text));
      return sent;
    },
    [baseActions, derived.activeVideoProject.workspaceId, derived.activeVideoThread?.id, videoFocusSelection],
  );

  const approveVideoPhaseGate = useCallback(
    async (nextPhase: string) => {
      setVideoWorkflow((prev) => {
        if (!prev) return prev;
        return {
          ...prev,
          active_phase: nextPhase,
          high_water_phase: nextPhase,
          steps: prev.steps.map((s) =>
            s.phase === prev.active_phase
              ? { ...s, status: 'done' }
              : s.phase === nextPhase
                ? { ...s, status: 'in_progress' }
                : s,
          ),
        };
      });
      const pendingGate = (pending.data ?? []).find(
        (item) => item.studio_id === 'video' && item.kind === 'phase_gate',
      );
      if (pendingGate) {
        baseActions.handleResolveApproval(pendingGate.id, '已批准进入下一阶段', {
          approved: true,
          decision: 'approve_phase_gate',
          to_phase: nextPhase,
        });
      }
      baseActions.pushMessage('ceo', `视频流程已确认进入阶段：${nextPhase}`);
    },
    [baseActions, pending.data],
  );

  const patchVideoInspector = useCallback((patch: Record<string, string>) => {
    setPendingInspectorPatch((prev) => ({ ...(prev ?? {}), ...patch }));
    setVideoFocusSelection((prev) => {
      if (!prev) return prev;
      const nextParams = { ...prev.params };
      let nextLabel = prev.label;
      let nextSummary = prev.summary;
      let nextX = prev.x;
      let nextY = prev.y;
      let nextW = prev.w;
      let nextH = prev.h;
      for (const [k, v] of Object.entries(patch)) {
        if (k === 'label') nextLabel = v;
        else if (k === 'summary') nextSummary = v;
        else if (k === 'x' && Number.isFinite(Number(v))) nextX = Number(v);
        else if (k === 'y' && Number.isFinite(Number(v))) nextY = Number(v);
        else if (k === 'w' && Number.isFinite(Number(v))) nextW = Number(v);
        else if (k === 'h' && Number.isFinite(Number(v))) nextH = Number(v);
        else nextParams[k] = v;
      }
      return {
        ...prev,
        label: nextLabel,
        summary: nextSummary,
        x: nextX,
        y: nextY,
        w: nextW,
        h: nextH,
        params: nextParams,
      };
    });
  }, []);

  const clearPendingInspectorPatch = useCallback(() => {
    setPendingInspectorPatch(null);
  }, []);

  const setInspectorParam = useCallback((key: string, value: string) => {
    setInspectorParams((prev) => ({ ...prev, [key]: value }));
  }, []);

  const clearAssistantMessages = useCallback(() => {
    const vidThreadId = derived.activeVideoThread?.id;
    if (!vidThreadId) return;
    setMessagesByThread((prev) => ({ ...prev, [vidThreadId]: [] }));
  }, [derived.activeVideoThread?.id]);

  const clearLogs = useCallback((target: 'ceo' | 'code') => {
    if (target === 'ceo') setCeoLog([]);
    else setCodeLog([]);
  }, []);

  const refreshTelemetry = useCallback(() => {
    refreshOperations();
    setRefreshTick((n) => n + 1);
    if (bridge.mode === 'tauri') {
      void getTelemetryOverview(activeThreadIdRef.current)
        .then((next) => {
          setTauriTelemetry(next);
          setQuotaCycles(next.quota_cycles);
        })
        .catch(() => {});
    }
  }, [bridge.mode, refreshOperations]);

  const codeSessionCtx = useMemo<StudioSessionCtx>(() => {
    const matchedGroup = codeProjects.find((g) =>
      g.worktrees.some((wt) => wt.id === worktree),
    );
    const matchedWt = matchedGroup?.worktrees.find((wt) => wt.id === worktree);
    return {
      studio_id: 'code',
      workspace_id: matchedGroup?.workspaceId ?? derived.codeWorkspaceId,
      root_path:
        matchedWt?.rootPath ??
        matchedGroup?.rootPath ??
        tauriWorkspaces.find((w) => w.studio_id === 'code')?.root_path ??
        '',
      thread_id:
        bridge.mode === 'tauri'
          ? (derived.activeCodeThread?.id ?? '')
          : worktree,
      role_id: derived.activeCodeThread?.role_id ?? 'rust_architect',
      focus_json: { worktree },
    };
  }, [
    bridge.mode,
    codeProjects,
    derived.activeCodeThread?.id,
    derived.activeCodeThread?.role_id,
    derived.codeWorkspaceId,
    tauriWorkspaces,
    worktree,
  ]);

  const videoSessionCtx = useMemo<StudioSessionCtx>(() => {
    const project = derived.activeVideoProject;
    return {
      studio_id: 'video',
      workspace_id: project.workspaceId ?? '',
      root_path:
        project.rootPath ??
        tauriWorkspaces.find((w) => w.id === project.workspaceId)?.root_path ??
        '',
      thread_id: derived.activeVideoThread?.id ?? '',
      role_id: derived.activeVideoThread?.role_id ?? 'video_director',
      focus_json: videoFocusSelection
        ? { kind: videoFocusSelection.kind, id: videoFocusSelection.id, label: videoFocusSelection.label }
        : null,
    };
  }, [
    derived.activeVideoProject,
    derived.activeVideoThread?.id,
    derived.activeVideoThread?.role_id,
    tauriWorkspaces,
    videoFocusSelection,
  ]);

  const assistantMessages = useMemo<AssistantMessage[]>(() => {
    const vidThreadId = derived.activeVideoThread?.id;
    if (!vidThreadId) return [];
    return (messagesByThread[vidThreadId] ?? []).map((m) => ({
      id: m.id,
      nodeId: m.nodeId,
      turnId: m.turnId,
      role: m.role,
      text: m.text,
      reasoningText: m.reasoningText,
      workedSteps: m.workedSteps,
      focusLabel: m.focusLabel,
      trackLabel: m.trackLabel,
      costUsd: m.costUsd,
      tokensSummary: m.tokensSummary,
      streaming: m.streaming,
      status: m.status,
    }));
  }, [derived.activeVideoThread?.id, messagesByThread]);

  const codeMessages = useMemo<ThreadTurnMessage[]>(() => {
    const codeThreadId = derived.activeCodeThread?.id;
    if (!codeThreadId) return [];
    return messagesByThread[codeThreadId] ?? [];
  }, [derived.activeCodeThread?.id, messagesByThread]);

  /* Global keyboard shortcuts: Cmd/Ctrl+K, Cmd/Ctrl+B, Cmd/Ctrl+\, Escape */
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPaletteOpen((v) => !v);
        return;
      }
      if (e.key === 'Escape') {
        setPaletteOpen(false);
        return;
      }
      const tag = (e.target as HTMLElement | null)?.tagName?.toLowerCase();
      if (tag === 'input' || tag === 'textarea' || tag === 'select') return;
      if (mod && e.key.toLowerCase() === 'b') {
        e.preventDefault();
        setLeftCompact((v) => !v);
      } else if (mod && e.key === '\\') {
        e.preventDefault();
        setRightCollapsed((v) => !v);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [setRightCollapsed]);

  const value: WorkbenchContextValue = {
    bridge,
    codePort,
    lang,
    setLang,
    space,
    selectSpace,
    rtab,
    setRtab,
    openRightTab,
    videoRightMode,
    setVideoRightMode,
    leftCompact,
    setLeftCompact,
    rightCollapsed,
    setRightCollapsed,
    videoAutoCompact,
    setVideoAutoCompact,
    paletteOpen,
    setPaletteOpen,
    videoProjects,
    codeProjects,
    activeVideoProjectId,
    activeWorktreeId,
    worktree,
    expandedProjectIds,
    handleSelectVideoProject,
    handleSelectWorktree,
    handleToggleProject,
    createVideoProject,
    createWorktree,
    endpoints,
    roleRoutes,
    poolStrategies,
    quotaCycles,
    accountsData: accounts.data ?? [],
    accountError: accounts.error,
    inboxError: pending.error,
    methodsData: methods.data ?? [],
    profilesData: profiles.data ?? [],
    catalogError: methods.error,
    rolesError: methods.error || accounts.error || profiles.error,
    playbookError: methods.error || accounts.error || derived.bindings.error,
    cliPresets: cliPresets.data,
    tauriThreads,
    threads,
    branchLeavesByThread,
    activeThreadId,
    selectThread,
    forkThread: baseActions.handleForkThread,
    switchBranch: baseActions.handleSwitchBranch,
    steerTurn: baseActions.handleSteerTurn,
    cancelTurn: baseActions.handleCancelTurn,
    registerWorkspace: baseActions.handleRegisterWorkspace,
    refreshOperations,
    refreshTelemetry,
    ceoViewData,
    rolesCatalog,
    cleanupItems,
    liveSessions,
    worktreeSeedContexts,
    modelOptions: [...MODEL_OPTIONS],
    effortOptions: [...EFFORT_OPTIONS],
    routeOptions: [...ROUTE_OPTIONS],
    ceoTab,
    setCeoTab,
    resolvedApprovals,
    runningTaskIds,
    setRunningTaskIds,
    ceoQueue,
    setCeoQueue,
    codeQueue,
    setCodeQueue,
    model,
    setModel,
    effort,
    setEffort,
    route,
    setRoute,
    ceoLog,
    codeLog,
    clearLogs,
    codeMessages,
    codeSessionCtx,
    videoSessionCtx,
    browserState,
    setBrowserState,
    captureCount,
    setCaptureCount,
    codeRuns,
    videoMode,
    setVideoMode,
    videoFocusSelection,
    setVideoFocusSelection,
    pendingInspectorPatch,
    clearPendingInspectorPatch,
    patchVideoInspector,
    videoWorkflow,
    approveVideoPhaseGate,
    inspectorParams,
    setInspectorParam,
    assistantMessages,
    clearAssistantMessages,
    assistantQueue,
    setAssistantQueue,
    handleAssistantSend,
    cleanedIds,
    setCleanedIds,
    lastStudio,
    actions: baseActions,
    derived,
    launchCodeRun,
    changeRunTier,
  };

  return <WorkbenchContext.Provider value={value}>{children}</WorkbenchContext.Provider>;
}

export function useWorkbench(): WorkbenchContextValue {
  const ctx = useContext(WorkbenchContext);
  if (!ctx) throw new Error('useWorkbench must be used inside WorkbenchProvider');
  return ctx;
}

export function useOptionalWorkbench(): WorkbenchContextValue | null {
  return useContext(WorkbenchContext);
}
