/**
 * Kernel Session Context: pi thread trees & live streaming transcripts, Tauri IPC
 * synchronization, external JSON seed hydration, CodeStudioPort, workbench command
 * actions, active thread/workspace context bindings, and derived telemetry.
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
  ContextBreakdown,
  LlmCallTelemetry,
  PlaybookLaunchRequest,
  ProfileTierId,
  SpaceId,
  StudioId,
  StudioSessionCtx,
  ThreadNode,
  ThreadRecord,
  VideoProjectEntry,
} from '../../contracts/os.ts';
import type { VideoFocusSelection } from '../../contracts/video-studio.ts';
import {
  getTelemetryOverview,
  launchPlaybookRun,
  setRunTier,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../../lib/bridge.ts';
import {
  hydrateRelativeTimestamp,
  loadCodeWorkspacesSeed,
  loadShellTelemetrySeed,
  loadVideoWorkspacesSeed,
} from '../../lib/external-seeds.ts';
import { formatTimecode } from '../../lib/telemetry-math.ts';
import type {
  HistoryTelemetryModel,
  OverviewTelemetryModel,
  QuotaTelemetryModel,
  ThreadTurnMessage,
} from '../../lib/telemetry-models.ts';
import type { ComposerQueueItem } from '../../shell/Composer.tsx';
import type { AssistantMessage } from '../../shell/right-rail/formatters.ts';
import {
  createCodeStudioPort,
  type CodeStudioPort,
} from '../../studios/code/ports/codeStudioPort.ts';
import { useDerivedTelemetry } from '../useDerivedTelemetry.ts';
import { useTauriKernelSync } from '../useTauriKernelSync.ts';
import { useWorkbenchActions } from '../useWorkbenchActions.ts';
import { useOperationsCatalog } from './OperationsCatalogContext.tsx';
import { useShellNavigation } from './ShellNavigationContext.tsx';
import { DEFAULT_VIDEO_WORKFLOW, useVideoWorkspace } from './VideoWorkspaceContext.tsx';

function isSpaceId(value: string): value is SpaceId {
  return (
    value === 'ceo' ||
    value === 'video' ||
    value === 'code' ||
    value === 'assets' ||
    value === 'workshop' ||
    value === 'strategy' ||
    value === 'engines' ||
    value === 'settings'
  );
}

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

export interface KernelSessionContextValue {
  codePort: CodeStudioPort;
  tauriThreads: ThreadSummary[] | null;
  threads: ThreadRecord[];
  branchLeavesByThread: Record<string, string[]>;
  activeThreadId: string | null;
  activeWorktreeId: string | null;
  worktree: string;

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
  handleSelectVideoProject: (project: VideoProjectEntry) => void;
  handleSelectWorktree: (worktreeId: string, target: SpaceId) => void;
  createVideoProject: (label: string) => void;
  createWorktree: (label: string, groupId?: string) => void;

  ceoQueue: ComposerQueueItem[];
  setCeoQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  codeQueue: ComposerQueueItem[];
  setCodeQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  codeMessages: ThreadTurnMessage[];
  codeSessionCtx: StudioSessionCtx;
  videoSessionCtx: StudioSessionCtx;
  assistantMessages: AssistantMessage[];
  clearAssistantMessages: () => void;
  handleAssistantSend: (text: string, focus?: VideoFocusSelection | null) => Promise<boolean>;
  approveVideoPhaseGate: (nextPhase: string) => Promise<void>;

  refreshTelemetry: () => void;
  actions: ReturnType<typeof useWorkbenchActions>;
  derived: ReturnType<typeof useDerivedTelemetry>;
  launchCodeRun: (request: PlaybookLaunchRequest) => Promise<void>;
  changeRunTier: (tier: ProfileTierId | null) => Promise<void>;
}

const KernelSessionContext = createContext<KernelSessionContextValue | null>(null);

export function KernelSessionProvider({ children }: { children: ReactNode }) {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const video = useVideoWorkspace();

  const {
    model,
    effort,
    route,
    lastStudio,
    selectSpace,
    setExpandedProjectIds,
    setRunningTaskIds,
    cleanedIds,
  } = nav;

  const {
    bridge,
    refreshOperations,
    accountsData,
    methodsData,
    pendingItems,
    endpoints,
    setEndpoints,
    roleRoutes,
    setRoleRoutes,
    poolStrategies,
    setPoolStrategies,
    quotaCycles,
    setQuotaCycles,
    resolvedApprovals,
    setResolvedApprovals,
    ceoViewData,
    setCeoViewData,
    setRolesCatalog,
    cleanupItems,
    setCleanupItems,
    baseCacheBytes,
    setBaseCacheBytes,
    setLiveSessions,
    seedOverview,
    setSeedOverview,
    seedQuota,
    setSeedQuota,
    seedHistory,
    setSeedHistory,
    setWorktreeSeedContexts,
    llmCalls,
    setLlmCalls,
    mediaJobs,
    setMediaJobs,
    videoProjects,
    setVideoProjects,
    codeProjects,
    setCodeProjects,
    tauriWorkspaces,
    setTauriWorkspaces,
    codeRuns,
    setCodeRuns,
    setCeoLog,
    setCodeLog,
  } = ops;

  const {
    activeVideoProjectId,
    setActiveVideoProjectId,
    activeVideoProjectIdRef,
    videoFocusSelection,
    setVideoFocusSelection,
    clearPendingInspectorPatch,
    setVideoWorkflow,
    setInspectorParams,
    setAssistantQueue,
  } = video;

  const [tauriTelemetry, setTauriTelemetry] = useState<TelemetryOverview | null>(null);
  const [threads, setThreads] = useState<ThreadRecord[]>([]);
  const [threadNodes, setThreadNodes] = useState<ThreadNode[]>([]);
  const [branchLeavesByThread, setBranchLeavesByThread] = useState<Record<string, string[]>>({});
  const [messagesByThread, setMessagesByThread] = useState<Record<string, ThreadTurnMessage[]>>({});
  const [tauriThreads, setTauriThreads] = useState<ThreadSummary[] | null>(null);
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [tauriRuntimeCalls, setTauriRuntimeCalls] = useState<LlmCallTelemetry[]>([]);
  const [tauriContextByThread, setTauriContextByThread] = useState<
    Record<string, ContextBreakdown>
  >({});
  const [activeWorktreeId, setActiveWorktreeId] = useState<string | null>(null);
  const [refreshTick, setRefreshTick] = useState(0);
  const [ceoQueue, setCeoQueue] = useState<ComposerQueueItem[]>([]);
  const [codeQueue, setCodeQueue] = useState<ComposerQueueItem[]>([]);

  const activeThreadIdRef = useRef<string | null>(null);
  const tauriThreadsRef = useRef<ThreadSummary[] | null>(null);
  const messagesByThreadRef = useRef<Record<string, ThreadTurnMessage[]>>({});
  activeThreadIdRef.current = activeThreadId;
  tauriThreadsRef.current = tauriThreads;
  messagesByThreadRef.current = messagesByThread;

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
          setVideoWorkflow({
            ...DEFAULT_VIDEO_WORKFLOW,
            workspace_id: firstVideo.workspaceId ?? 'ws_vid_mv',
          });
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
  }, [
    bridge.mode,
    setActiveVideoProjectId,
    setBaseCacheBytes,
    setCeoLog,
    setCeoViewData,
    setCleanupItems,
    setCodeProjects,
    setEndpoints,
    setInspectorParams,
    setLiveSessions,
    setLlmCalls,
    setMediaJobs,
    setPoolStrategies,
    setRoleRoutes,
    setRolesCatalog,
    setRunningTaskIds,
    setSeedHistory,
    setSeedOverview,
    setSeedQuota,
    setVideoProjects,
    setVideoWorkflow,
    setWorktreeSeedContexts,
  ]);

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
  }, [bridge.mode, setActiveVideoProjectId, setCodeProjects, setVideoProjects, tauriThreads, tauriWorkspaces]);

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
    setPoolStrategies,
    setQuotaCycles,
    setResolvedApprovals,
    setOperationsRevision: refreshOperations,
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
          const requestedWorktree =
            typeof ctx.focus_json?.worktree === 'string' && ctx.focus_json.worktree.trim().length > 0
              ? ctx.focus_json.worktree
              : null;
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
            isolation_ref: requestedWorktree ?? activeWorktreeIdRef.current,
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
          if (requestedWorktree === null || activeWorktreeIdRef.current === requestedWorktree) {
            activeThreadIdRef.current = threadId;
            setActiveThreadId(threadId);
          }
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
    codeProjects,
    tauriWorkspaces,
    setTauriWorkspaces,
    tauriThreadsRef,
    activeThreadIdRef,
    setActiveThreadId,
    setTauriThreads,
    setTauriTelemetry,
    pendingItems,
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
    pendingItems,
    resolvedApprovals,
    runningTaskIds: nav.runningTaskIds,
    activeVideoProjectId,
    videoProjects,
    worktree,
    lastStudio,
    codeRuns,
    accountsData,
    methodsData,
    cleanedIds,
    refreshTick,
  });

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
          clearPendingInspectorPatch();
          setInspectorParams((prev) => ({ ...prev, duration: formatTimecode(project.durationSec) }));
        }
      }
      if (target) {
        if (isSpaceId(target)) selectSpace(target);
      } else if (matched && isSpaceId(matched.studio_id)) {
        selectSpace(matched.studio_id);
      }
    },
    [
      activeVideoProjectId,
      selectSpace,
      setActiveVideoProjectId,
      setInspectorParams,
      clearPendingInspectorPatch,
      setVideoFocusSelection,
      threads,
      videoProjects,
    ],
  );

  const handleSelectWorktree = useCallback(
    (worktreeId: string, target: SpaceId) => {
      setActiveWorktreeId(worktreeId);
      const groupWorkspaceId = codeProjects.find((g) =>
        g.worktrees.some((wt) => wt.id === worktreeId),
      )?.workspaceId;
      const wtThread = threads.find(
        (t) =>
          !t.archived &&
          t.studio_id === 'code' &&
          (groupWorkspaceId === undefined || t.workspace_id === groupWorkspaceId) &&
          (t.isolation_ref === worktreeId || t.id === worktreeId),
      );
      activeThreadIdRef.current = wtThread ? wtThread.id : null;
      setActiveThreadId(wtThread ? wtThread.id : null);
      selectSpace(target);
    },
    [codeProjects, selectSpace, threads],
  );

  const handleSelectVideoProject = useCallback(
    (project: VideoProjectEntry) => {
      setActiveVideoProjectId(project.id);
      setVideoFocusSelection(null);
      clearPendingInspectorPatch();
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
    [selectSpace, setActiveVideoProjectId, setInspectorParams, clearPendingInspectorPatch, setVideoFocusSelection, threads],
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
      clearPendingInspectorPatch();
      setInspectorParams((prev) => ({ ...prev, duration: formatTimecode(entry.durationSec) }));
      selectSpace('video');
    },
    [
      bridge.mode,
      selectSpace,
      setActiveVideoProjectId,
      setInspectorParams,
      clearPendingInspectorPatch,
      setVideoFocusSelection,
      setVideoProjects,
    ],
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
    [codeProjects, selectSpace, setCodeProjects, setExpandedProjectIds],
  );

  const launchCodeRun = useCallback(
    async (request: PlaybookLaunchRequest) => {
      const run = await launchPlaybookRun(request);
      setCodeRuns((prev) => ({ ...prev, [request.worktree_id]: run }));
      refreshOperations();
    },
    [refreshOperations, setCodeRuns],
  );

  const changeRunTier = useCallback(
    async (tier: ProfileTierId | null) => {
      if (!derived.currentRun || !derived.currentStep) return;
      const updated = await setRunTier(derived.currentRun.id, derived.currentStep.owner_role, tier);
      if (lastStudio === 'code') setCodeRuns((prev) => ({ ...prev, [worktree]: updated }));
      refreshOperations();
    },
    [derived.currentRun, derived.currentStep, lastStudio, refreshOperations, setCodeRuns, worktree],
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
    [
      baseActions,
      derived.activeVideoProject.workspaceId,
      derived.activeVideoThread?.id,
      setAssistantQueue,
      videoFocusSelection,
    ],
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
      const pendingGate = (pendingItems ?? []).find(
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
    [baseActions, pendingItems, setVideoWorkflow],
  );

  const clearAssistantMessages = useCallback(() => {
    const vidThreadId = derived.activeVideoThread?.id;
    if (!vidThreadId) return;
    setMessagesByThread((prev) => ({ ...prev, [vidThreadId]: [] }));
  }, [derived.activeVideoThread?.id]);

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
  }, [bridge.mode, refreshOperations, setQuotaCycles]);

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

  const value = useMemo<KernelSessionContextValue>(
    () => ({
      codePort,
      tauriThreads,
      threads,
      branchLeavesByThread,
      activeThreadId,
      activeWorktreeId,
      worktree,
      selectThread,
      forkThread: baseActions.handleForkThread,
      switchBranch: baseActions.handleSwitchBranch,
      steerTurn: baseActions.handleSteerTurn,
      cancelTurn: baseActions.handleCancelTurn,
      registerWorkspace: baseActions.handleRegisterWorkspace,
      handleSelectVideoProject,
      handleSelectWorktree,
      createVideoProject,
      createWorktree,
      ceoQueue,
      setCeoQueue,
      codeQueue,
      setCodeQueue,
      codeMessages,
      codeSessionCtx,
      videoSessionCtx,
      assistantMessages,
      clearAssistantMessages,
      handleAssistantSend,
      approveVideoPhaseGate,
      refreshTelemetry,
      actions: baseActions,
      derived,
      launchCodeRun,
      changeRunTier,
    }),
    [
      codePort,
      tauriThreads,
      threads,
      branchLeavesByThread,
      activeThreadId,
      activeWorktreeId,
      worktree,
      selectThread,
      baseActions,
      handleSelectVideoProject,
      handleSelectWorktree,
      createVideoProject,
      createWorktree,
      ceoQueue,
      codeQueue,
      codeMessages,
      codeSessionCtx,
      videoSessionCtx,
      assistantMessages,
      clearAssistantMessages,
      handleAssistantSend,
      approveVideoPhaseGate,
      refreshTelemetry,
      derived,
      launchCodeRun,
      changeRunTier,
    ],
  );

  return (
    <KernelSessionContext.Provider value={value}>
      {children}
    </KernelSessionContext.Provider>
  );
}

export function useKernelSession(): KernelSessionContextValue {
  const ctx = useContext(KernelSessionContext);
  if (!ctx) throw new Error('useKernelSession must be used inside KernelSessionProvider');
  return ctx;
}

export function useOptionalKernelSession(): KernelSessionContextValue | null {
  return useContext(KernelSessionContext);
}
