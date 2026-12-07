import {
  useCallback,
  useEffect,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from 'react';
import type {
  CodeProjectGroup,
  ComboHubRecord,
  DepartmentRecord,
  EmployeeRecord,
  McnAccount,
  MethodComboBinding,
  PlaybookRun,
  PoolEndpoint,
  RoleRoute,
  RoleViewData,
  RoutingStrategy,
  SpaceId,
  StudioId,
  ThreadNode,
  ThreadRecord,
  VideoProjectEntry,
  CleanupItemViewData,
  LiveSessionViewData,
  LlmCallTelemetry,
  MediaJobTelemetry,
} from '../../contracts/os.ts';
import {
  listComboHubs,
  listDepartments,
  listEmployees,
  listRecentMediaJobs,
  type RuntimeBridgeInfo,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../../lib/bridge.ts';
import { getPreviewKernelState } from '../../lib/bridge/core.ts';
import {
  hydrateRelativeTimestamp,
  loadCodeWorkspacesSeed,
  loadShellTelemetrySeed,
  loadVideoWorkspacesSeed,
  type WorktreeSeedContext,
} from '../../lib/external-seeds.ts';
import { formatTimecode } from '../../lib/telemetry-math.ts';
import type {
  HistoryTelemetryModel,
  OverviewTelemetryModel,
  QuotaTelemetryModel,
  ThreadTurnMessage,
} from '../../lib/telemetry-models.ts';
import { readVideoCreationDefaults } from '../../studios/video/ports/videoPortShared.ts';
import { DEFAULT_VIDEO_WORKFLOW } from '../contexts/VideoWorkspaceContext.tsx';
import type { VideoWorkspaceContextValue } from '../contexts/VideoWorkspaceContext.tsx';
import { selectScopedThread } from './threadStreamingReducer.ts';

export function isSpaceId(value: string): value is SpaceId {
  return value.trim().length > 0;
}

export function nodesToTurnMessages(threadId: string, nodes: ThreadNode[]): ThreadTurnMessage[] {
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

export interface UseWorkspaceCatalogSyncParams {
  bridge: RuntimeBridgeInfo;
  threads: ThreadRecord[];
  tauriThreads: ThreadSummary[] | null;
  tauriWorkspaces: WorkspaceSummary[];
  videoProjects: VideoProjectEntry[];
  codeProjects: CodeProjectGroup[];
  activeVideoProjectId: string;
  activeThreadIdRef: MutableRefObject<string | null>;
  setActiveThreadId: Dispatch<SetStateAction<string | null>>;
  setActiveWorktreeId: Dispatch<SetStateAction<string | null>>;
  setThreads: Dispatch<SetStateAction<ThreadRecord[]>>;
  setThreadNodes: Dispatch<SetStateAction<ThreadNode[]>>;
  setBranchLeavesByThread: Dispatch<SetStateAction<Record<string, string[]>>>;
  setMessagesByThread: Dispatch<SetStateAction<Record<string, ThreadTurnMessage[]>>>;
  setEndpoints: Dispatch<SetStateAction<PoolEndpoint[]>>;
  setRoleRoutes: Dispatch<SetStateAction<RoleRoute[]>>;
  setPoolStrategies: Dispatch<SetStateAction<Record<string, RoutingStrategy>>>;
  setBaseCacheBytes: Dispatch<SetStateAction<number>>;
  setDepartments: Dispatch<SetStateAction<DepartmentRecord[]>>;
  setEmployees: Dispatch<SetStateAction<EmployeeRecord[]>>;
  setComboHubs: Dispatch<SetStateAction<ComboHubRecord[]>>;
  setMethodComboBindings: Dispatch<SetStateAction<MethodComboBinding[]>>;
  setRecentMediaJobs: Dispatch<SetStateAction<MediaJobTelemetry[]>>;
  setRolesCatalog: Dispatch<SetStateAction<RoleViewData[]>>;
  setCleanupItems: Dispatch<SetStateAction<CleanupItemViewData[]>>;
  setLiveSessions: Dispatch<SetStateAction<LiveSessionViewData[]>>;
  setSeedOverview: Dispatch<SetStateAction<OverviewTelemetryModel>>;
  setSeedQuota: Dispatch<SetStateAction<QuotaTelemetryModel>>;
  setSeedHistory: Dispatch<SetStateAction<HistoryTelemetryModel>>;
  setRunningTaskIds: Dispatch<SetStateAction<string[]>>;
  setLlmCalls: Dispatch<SetStateAction<LlmCallTelemetry[]>>;
  setMediaJobs: Dispatch<SetStateAction<MediaJobTelemetry[]>>;
  setVideoProjects: Dispatch<SetStateAction<VideoProjectEntry[]>>;
  setCodeProjects: Dispatch<SetStateAction<CodeProjectGroup[]>>;
  setWorktreeSeedContexts: Dispatch<SetStateAction<Record<string, WorktreeSeedContext>>>;
  setOpsLog: Dispatch<SetStateAction<string[]>>;
  setExpandedProjectIds: Dispatch<SetStateAction<string[]>>;
  selectSpace: (space: SpaceId) => void;
  employees?: EmployeeRecord[];
  activeEmployee?: EmployeeRecord | null;
  setActiveEmployeeId?: Dispatch<SetStateAction<string | null>>;
  setActiveDepartmentId?: Dispatch<SetStateAction<string | null>>;
  setActiveOverlay?: (overlay: null) => void;
  video: VideoWorkspaceContextValue;
  accountsData?: McnAccount[];
  codeRuns?: Record<string, PlaybookRun>;
}

export interface AtomicJumpTarget {
  studioId: StudioId;
  employeeId?: string | null;
  workspaceId?: string | null;
  threadId?: string | null;
  videoProject?: VideoProjectEntry;
  worktreeId?: string | null;
}

export function useWorkspaceCatalogSync({
  bridge,
  threads,
  tauriThreads,
  tauriWorkspaces,
  videoProjects,
  codeProjects,
  activeVideoProjectId,
  activeThreadIdRef,
  setActiveThreadId,
  setActiveWorktreeId,
  setThreads,
  setThreadNodes,
  setBranchLeavesByThread,
  setMessagesByThread,
  setEndpoints,
  setRoleRoutes,
  setPoolStrategies,
  setBaseCacheBytes,
  setDepartments,
  setEmployees,
  setComboHubs,
  setMethodComboBindings,
  setRecentMediaJobs,
  setRolesCatalog,
  setCleanupItems,
  setLiveSessions,
  setSeedOverview,
  setSeedQuota,
  setSeedHistory,
  setRunningTaskIds,
  setLlmCalls,
  setMediaJobs,
  setVideoProjects,
  setCodeProjects,
  setWorktreeSeedContexts,
  setOpsLog,
  setExpandedProjectIds,
  selectSpace,
  employees = [],
  activeEmployee = null,
  setActiveEmployeeId,
  setActiveDepartmentId,
  setActiveOverlay,
  video,
}: UseWorkspaceCatalogSyncParams) {
  const {
    setActiveVideoProjectId,
    setVideoFocusSelection,
    clearPendingInspectorPatch,
    setVideoWorkflow,
    setInspectorParams,
  } = video;

  useEffect(() => {
    if (bridge.mode === 'tauri') return;
    let cancelled = false;
    const now = Date.now();

    void Promise.all([
      loadShellTelemetrySeed(),
      loadVideoWorkspacesSeed(),
      loadCodeWorkspacesSeed(),
      listDepartments(),
      listEmployees(),
      listComboHubs(),
      listRecentMediaJobs(undefined, 20),
    ])
      .then(([shellSeed, videoSeed, codeSeed, depts, emps, hubs, recentJobs]) => {
        if (cancelled) return;
        setEndpoints(shellSeed.endpoints);
        setRoleRoutes(shellSeed.roleRoutes);
        setPoolStrategies(shellSeed.poolStrategies);
        setBaseCacheBytes(shellSeed.leftRail.cacheBytes);
        setDepartments(depts);
        setEmployees(emps);
        setComboHubs(hubs);
        setMethodComboBindings(structuredClone(getPreviewKernelState().methodComboBindings));
        setRecentMediaJobs(recentJobs);
        setRolesCatalog(shellSeed.roles);
        setCleanupItems(shellSeed.cleanup);
        setLiveSessions(shellSeed.live);
        setSeedOverview(shellSeed.overview as unknown as OverviewTelemetryModel);
        setSeedQuota(shellSeed.quota as unknown as QuotaTelemetryModel);
        setSeedHistory(shellSeed.history as unknown as HistoryTelemetryModel);
        setRunningTaskIds(
          shellSeed.threads.filter((th) => !th.archived && th.status === 'running').map((th) => th.id),
        );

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
        setActiveThreadId(
          (prev) =>
            prev ??
            hydratedThreads.find((th) => th.studio_id === 'code')?.id ??
            hydratedThreads[0]?.id ??
            null,
        );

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
          setOpsLog((prev) => [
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
    setActiveThreadId,
    setActiveVideoProjectId,
    setActiveWorktreeId,
    setBaseCacheBytes,
    setBranchLeavesByThread,
    setComboHubs,
    setDepartments,
    setEmployees,
    setMethodComboBindings,
    setRecentMediaJobs,
    setOpsLog,
    setCleanupItems,
    setCodeProjects,
    setEndpoints,
    setInspectorParams,
    setLiveSessions,
    setLlmCalls,
    setMediaJobs,
    setMessagesByThread,
    setPoolStrategies,
    setRoleRoutes,
    setRolesCatalog,
    setRunningTaskIds,
    setSeedHistory,
    setSeedOverview,
    setSeedQuota,
    setThreadNodes,
    setThreads,
    setVideoProjects,
    setVideoWorkflow,
    setWorktreeSeedContexts,
  ]);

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
  }, [
    bridge.mode,
    setActiveVideoProjectId,
    setActiveWorktreeId,
    setCodeProjects,
    setVideoProjects,
    tauriThreads,
    tauriWorkspaces,
  ]);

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
      activeThreadIdRef,
      activeVideoProjectId,
      clearPendingInspectorPatch,
      selectSpace,
      setActiveThreadId,
      setActiveVideoProjectId,
      setActiveWorktreeId,
      setInspectorParams,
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
    [activeThreadIdRef, codeProjects, selectSpace, setActiveThreadId, setActiveWorktreeId, threads],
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
    [
      activeThreadIdRef,
      clearPendingInspectorPatch,
      selectSpace,
      setActiveThreadId,
      setActiveVideoProjectId,
      setInspectorParams,
      setVideoFocusSelection,
      threads,
    ],
  );

  const createVideoProject = useCallback(
    (rawLabel: string) => {
      const label = rawLabel.trim();
      if (!label) return;
      const id = `vid_${Date.now().toString(36)}`;
      const defaults = readVideoCreationDefaults();
      const entry: VideoProjectEntry = {
        id,
        label,
        meta: '00:15',
        pulsing: false,
        subtitle: `新建草稿 · ${defaults.aspect} · ${defaults.fps}fps`,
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
      setInspectorParams((prev) => ({
        ...prev,
        resolution: defaults.resolutionLabel,
        fps: defaults.fpsLabel,
        duration: formatTimecode(entry.durationSec, defaults.fps),
      }));
      selectSpace('video');
    },
    [
      activeThreadIdRef,
      bridge.mode,
      clearPendingInspectorPatch,
      selectSpace,
      setActiveThreadId,
      setActiveVideoProjectId,
      setInspectorParams,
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
    [codeProjects, selectSpace, setActiveWorktreeId, setCodeProjects, setExpandedProjectIds],
  );

  const jumpToTarget = useCallback(
    (target: AtomicJumpTarget) => {
      const resolvedEmployee =
        (target.employeeId ? employees.find((e) => e.id === target.employeeId) : undefined) ??
        (activeEmployee &&
        activeEmployee.view_kind === target.studioId &&
        (!target.workspaceId || !activeEmployee.workspace_id || activeEmployee.workspace_id === target.workspaceId)
          ? activeEmployee
          : undefined) ??
        (target.workspaceId
          ? employees.find((e) => e.view_kind === target.studioId && e.workspace_id === target.workspaceId)
          : undefined) ??
        employees.find((e) => e.view_kind === target.studioId) ??
        null;

      const resolvedWorkspaceId =
        target.workspaceId ??
        target.videoProject?.workspaceId ??
        (target.worktreeId
          ? codeProjects.find((g) => g.worktrees.some((wt) => wt.id === target.worktreeId))?.workspaceId
          : undefined) ??
        resolvedEmployee?.workspace_id ??
        undefined;

      const matchedVideoProject =
        target.videoProject ??
        (target.studioId === 'video' && resolvedWorkspaceId
          ? videoProjects.find((p) => p.workspaceId === resolvedWorkspaceId || p.id === resolvedWorkspaceId)
          : undefined);

      const resolvedWorktreeId =
        target.worktreeId ??
        (target.studioId === 'code'
          ? codeProjects.find((g) => !resolvedWorkspaceId || g.workspaceId === resolvedWorkspaceId)?.worktrees[0]?.id
          : undefined) ??
        null;

      const scopedThread = selectScopedThread(threads, {
        studioId: target.studioId,
        workspaceId: resolvedWorkspaceId,
        preferredThreadId: target.threadId,
        isolationRef: resolvedWorktreeId,
        employeeId: resolvedEmployee?.id ?? null,
        roleId: resolvedEmployee?.role_id ?? null,
        employees,
      });
      const resolvedThreadId =
        target.threadId && threads.some((t) => t.id === target.threadId)
          ? target.threadId
          : scopedThread?.id ?? null;

      setActiveOverlay?.(null);
      if (resolvedEmployee) {
        setActiveEmployeeId?.(resolvedEmployee.id);
        setActiveDepartmentId?.(resolvedEmployee.department_id);
      }
      if (matchedVideoProject) {
        setActiveVideoProjectId(matchedVideoProject.id);
        setVideoFocusSelection(null);
        clearPendingInspectorPatch();
        setInspectorParams((prev) => ({
          ...prev,
          duration: formatTimecode(matchedVideoProject.durationSec),
        }));
      }
      if (resolvedWorktreeId) {
        setActiveWorktreeId(resolvedWorktreeId);
      }
      activeThreadIdRef.current = resolvedThreadId;
      setActiveThreadId(resolvedThreadId);
      selectSpace(target.studioId);

      if (resolvedEmployee && activeEmployee && resolvedEmployee.id !== activeEmployee.id) {
        const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
        setOpsLog((prev) => [
          ...prev,
          `${stamp} · 已随跳转切换工作区员工至「${resolvedEmployee.name}」(${target.studioId})`,
        ]);
      }
    },
    [
      activeEmployee,
      activeThreadIdRef,
      clearPendingInspectorPatch,
      codeProjects,
      employees,
      selectSpace,
      setActiveDepartmentId,
      setActiveEmployeeId,
      setActiveOverlay,
      setActiveThreadId,
      setActiveVideoProjectId,
      setActiveWorktreeId,
      setInspectorParams,
      setOpsLog,
      setVideoFocusSelection,
      threads,
      videoProjects,
    ],
  );

  return {
    selectThread,
    handleSelectWorktree,
    handleSelectVideoProject,
    createVideoProject,
    createWorktree,
    jumpToTarget,
  };
}
