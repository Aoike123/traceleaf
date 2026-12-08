import {
  useCallback,
  useEffect,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from 'react';
import type {
  CodeProjectGroup,
  EmployeeRecord,
  SpaceId,
  StudioId,
  ThreadRecord,
  VideoProjectEntry,
} from '../../contracts/os.ts';
import { type RuntimeBridgeInfo, type ThreadSummary, type WorkspaceSummary } from '../../lib/bridge.ts';
import { formatTimecode } from '../../lib/telemetry-math.ts';
import { readVideoCreationDefaults } from '../../studios/video/ports/videoPortShared.ts';
import type { VideoWorkspaceStableActions } from '../contexts/VideoWorkspaceContext.tsx';
import { useLocalPreference } from '../useLocalPreference.ts';
import { resolveAtomicJumpBinding, selectScopedThread } from './threadStreamingReducer.ts';

export function isSpaceId(value: string): value is SpaceId {
  return value.trim().length > 0;
}

export interface UseWorkspaceCatalogSyncParams {
  bridge: RuntimeBridgeInfo;
  threads: ThreadRecord[];
  tauriThreads: ThreadSummary[] | null;
  tauriWorkspaces: WorkspaceSummary[];
  videoProjects: VideoProjectEntry[];
  codeProjects: CodeProjectGroup[];
  activeThreadIdRef: MutableRefObject<string | null>;
  setActiveThreadId: Dispatch<SetStateAction<string | null>>;
  setActiveWorktreeId: Dispatch<SetStateAction<string | null>>;
  setVideoProjects: Dispatch<SetStateAction<VideoProjectEntry[]>>;
  setCodeProjects: Dispatch<SetStateAction<CodeProjectGroup[]>>;
  setOpsLog: Dispatch<SetStateAction<string[]>>;
  setExpandedProjectIds: Dispatch<SetStateAction<string[]>>;
  selectSpace: (space: SpaceId) => void;
  employees?: EmployeeRecord[];
  activeEmployee?: EmployeeRecord | null;
  setActiveEmployeeId?: Dispatch<SetStateAction<string | null>>;
  setActiveDepartmentId?: Dispatch<SetStateAction<string | null>>;
  setActiveOverlay?: (overlay: null) => void;
  video: Pick<
    VideoWorkspaceStableActions,
    | 'setActiveVideoProjectId'
    | 'setVideoFocusSelection'
    | 'clearPendingInspectorPatch'
    | 'setInspectorParams'
  >;
}

export interface AtomicJumpTarget {
  studioId: StudioId;
  employeeId?: string | null;
  employee?: EmployeeRecord | null;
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
  activeThreadIdRef,
  setActiveThreadId,
  setActiveWorktreeId,
  setVideoProjects,
  setCodeProjects,
  setOpsLog,
  setExpandedProjectIds,
  selectSpace,
  employees,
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
    setInspectorParams,
  } = video;

  const [knownProjectIds, setKnownProjectIds] = useLocalPreference<string[]>('knownProjectIds', []);
  useEffect(() => {
    const discovered = codeProjects.filter((group) => !knownProjectIds.includes(group.id));
    if (!discovered.length) return;
    const defaults = discovered.filter((group) => group.defaultExpanded).map((group) => group.id);
    setExpandedProjectIds((prev) => [...new Set([...prev, ...defaults])]);
    setKnownProjectIds((prev) => [...new Set([...prev, ...discovered.map((group) => group.id)])]);
  }, [codeProjects, knownProjectIds, setExpandedProjectIds, setKnownProjectIds]);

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
    }
  }, [
    bridge.mode,
    setActiveVideoProjectId,
    setCodeProjects,
    setVideoProjects,
    tauriThreads,
    tauriWorkspaces,
  ]);

  useEffect(() => {
    if (!codeProjects.length || !tauriThreads) return;
    const codeEmployee = activeEmployee?.view_kind === 'code' ? activeEmployee : null;
    const preferredThreadId = activeThreadIdRef.current;
    setActiveWorktreeId((prev) => {
      if (codeProjects.some((group) => group.worktrees.some((wt) => wt.id === prev))) return prev;
      // An empty workspace's main row is replaced when its first thread arrives.
      const previousWorkspace = codeProjects.find((group) => prev === `wt-${group.id}`);
      const workspaceId = previousWorkspace?.workspaceId ?? codeEmployee?.workspace_id ?? undefined;
      const thread = selectScopedThread(tauriThreads, {
        studioId: 'code',
        workspaceId,
        preferredThreadId,
        employeeId: codeEmployee?.id,
        roleId: codeEmployee?.role_id,
        employees,
      });
      if (thread) return thread.isolation_ref ?? thread.id;
      const group = codeProjects.find((g) => g.workspaceId === workspaceId) ?? codeProjects[0];
      return group?.worktrees[0]?.id ?? null;
    });
  }, [activeEmployee, activeThreadIdRef, codeProjects, employees, setActiveWorktreeId, tauriThreads]);

  const jumpToTarget = useCallback(
    (target: AtomicJumpTarget) => {
      const bound = resolveAtomicJumpBinding({
        target,
        employees: employees ?? [],
        activeEmployee: activeEmployee ?? null,
        codeProjects,
        videoProjects,
        threads,
      });

      setActiveOverlay?.(null);
      if (bound.employee) {
        setActiveEmployeeId?.(bound.employee.id);
        setActiveDepartmentId?.(bound.departmentId ?? bound.employee.department_id);
      }
      if (bound.videoProject) {
        setActiveVideoProjectId(bound.videoProject.id);
        setVideoFocusSelection(null);
        clearPendingInspectorPatch();
        setInspectorParams((prev) => ({
          ...prev,
          duration: formatTimecode(bound.videoProject!.durationSec),
        }));
      }
      if (bound.worktreeId) {
        setActiveWorktreeId(bound.worktreeId);
      }
      activeThreadIdRef.current = bound.threadId;
      setActiveThreadId(bound.threadId);
      selectSpace(target.studioId);

      if (bound.employee && activeEmployee && bound.employee.id !== activeEmployee.id) {
        const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
        setOpsLog((prev) => [
          ...prev,
          `${stamp} · 已随跳转切换工作区员工至「${bound.employee!.name}」(${target.studioId})`,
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

  const selectThread = useCallback(
    (threadId: string, target?: StudioId | SpaceId) => {
      const matched = threads.find((t) => t.id === threadId);
      if (matched) {
        const nextStudio = target && isSpaceId(target) ? target : matched.studio_id;
        jumpToTarget({
          studioId: nextStudio,
          workspaceId: matched.workspace_id,
          worktreeId: matched.isolation_ref ?? null,
          employeeId: matched.employee_id ?? null,
          threadId: matched.id,
        });
        return;
      }
      activeThreadIdRef.current = threadId;
      setActiveThreadId(threadId);
      if (target && isSpaceId(target)) selectSpace(target);
    },
    [activeThreadIdRef, jumpToTarget, selectSpace, setActiveThreadId, threads],
  );

  const handleSelectWorktree = useCallback(
    (worktreeId: string, target: SpaceId, explicitWorkspaceId?: string | null) => {
      const matchingGroups = codeProjects.filter((g) =>
        g.worktrees.some((wt) => wt.id === worktreeId),
      );
      const groupWorkspaceId =
        explicitWorkspaceId?.trim() ||
        (matchingGroups.length === 1 ? matchingGroups[0]?.workspaceId : undefined) ||
        (activeEmployee?.view_kind === 'code' ? activeEmployee.workspace_id : undefined) ||
        null;
      jumpToTarget({
        studioId: target,
        workspaceId: groupWorkspaceId,
        worktreeId,
      });
    },
    [activeEmployee, codeProjects, jumpToTarget],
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

  return {
    selectThread,
    handleSelectWorktree,
    handleSelectVideoProject,
    createVideoProject,
    createWorktree,
    jumpToTarget,
  };
}
