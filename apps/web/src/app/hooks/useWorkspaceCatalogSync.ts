import {
  useCallback,
  useEffect,
  useRef,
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
import {
  createThread,
  type RuntimeBridgeInfo,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../../lib/bridge.ts';
import { formatTimecode } from '../../lib/telemetry-math.ts';
import type { VideoWorkspaceStableActions } from '../contexts/VideoWorkspaceContext.tsx';
import { useLocalPreference } from '../useLocalPreference.ts';
import { resolveInitialThreadTrack, resolveAtomicJumpBinding, selectScopedThread } from './threadStreamingReducer.ts';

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
  setThreads: Dispatch<SetStateAction<ThreadRecord[]>>;
  setTauriThreads: Dispatch<SetStateAction<ThreadSummary[] | null>>;
  branchRouting: Omit<Parameters<typeof resolveInitialThreadTrack>[0], 'roleId' | 'studioId' | 'activeEmployee'>;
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
  selectedCodeWorkspaceId: string | null;
  setSelectedCodeWorkspaceId: Dispatch<SetStateAction<string | null>>;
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
  setThreads,
  setTauriThreads,
  branchRouting,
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
  selectedCodeWorkspaceId,
  setSelectedCodeWorkspaceId,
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
    if (bridge.mode !== 'tauri') return;

    const vidWs = tauriWorkspaces.filter((w) => w.studio_id === 'video');
    if (vidWs.length > 0) {
      setVideoProjects(vidWs.map((w) => ({
          id: w.id,
          label: w.display_name,
          meta: '00:00',
          pulsing: (tauriThreads ?? []).some((t) => t.workspace_id === w.id && t.status === 'running'),
          subtitle: w.root_path,
          durationSec: 0,
          workspaceId: w.id,
          rootPath: w.root_path,
          shots: [],
        })));
      setActiveVideoProjectId(prev => vidWs.some(w => w.id === prev) ? prev : vidWs[0]!.id);
    } else {
      setVideoProjects(previous => previous.length ? [] : previous);
      setActiveVideoProjectId('');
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
    } else {
      setCodeProjects(previous => previous.length ? [] : previous);
      setSelectedCodeWorkspaceId(null);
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
      if (codeProjects.some((group) => (!selectedCodeWorkspaceId || group.workspaceId === selectedCodeWorkspaceId) && group.worktrees.some((wt) => wt.id === prev))) return prev;
      // An empty workspace's main row is replaced when its first thread arrives.
      const previousWorkspace = codeProjects.find((group) => prev === `wt-${group.id}`);
      const workspaceId = selectedCodeWorkspaceId ?? previousWorkspace?.workspaceId ?? codeEmployee?.workspace_id ?? undefined;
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
  }, [activeEmployee, activeThreadIdRef, codeProjects, employees, selectedCodeWorkspaceId, setActiveWorktreeId, tauriThreads]);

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
      if (target.studioId === 'video' && bound.workspaceId) setActiveVideoProjectId(bound.videoProject?.id ?? bound.workspaceId);
      if (bound.videoProject) {
        setVideoFocusSelection(null);
        clearPendingInspectorPatch();
        setInspectorParams((prev) => ({
          ...prev,
          duration: formatTimecode(bound.videoProject!.durationSec),
        }));
      }
      if (target.studioId === 'code') setSelectedCodeWorkspaceId(bound.workspaceId);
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
    (project: VideoProjectEntry) => jumpToTarget({
      studioId: 'video', workspaceId: project.workspaceId, videoProject: project,
    }), [jumpToTarget],
  );

  const currentScope = JSON.stringify([selectedCodeWorkspaceId, activeEmployee?.id, activeThreadIdRef.current]);
  const scopeRef = useRef(currentScope);
  scopeRef.current = currentScope;

  const createWorktree = useCallback(async (label: string, groupId?: string) => {
    const group = codeProjects.find(g => g.id === groupId || g.workspaceId === groupId);
    if (!group?.workspaceId || !label.trim()) throw new Error('Select a registered code project.');
    const workspaceId = group.workspaceId;
    const target = { studioId: 'code', workspaceId };
    const { employee } = resolveAtomicJumpBinding({
      target, employees: employees ?? [], activeEmployee, codeProjects, videoProjects, threads,
    });
    const roleId = employee?.role_id ?? 'rust_architect';
    const { track, cascade } = resolveInitialThreadTrack({
      ...branchRouting, activeEmployee: employee, roleId, studioId: 'code',
    });
    const title = label.trim();
    const handle = await createThread({
      studio_id: 'code', workspace_id: workspaceId, employee_id: employee?.id, role_id: roleId,
      title, track, combo_hub_id: cascade.context.combo_hub_id, usage_priority: cascade.effectiveUsagePriority,
      pinned_pool_id: cascade.effectivePinnedPoolId,
    });
    const now = Date.now();
    const thread: ThreadRecord = {
      id: handle.thread_id, active_leaf_id: handle.active_leaf_id, track: handle.track,
      studio_id: 'code', workspace_id: workspaceId, employee_id: employee?.id, role_id: roleId,
      title, archived: false, status: 'idle', parent_thread_id: null, ext_session_id: null,
      isolation_ref: null, created_at_ms: now, updated_at_ms: now,
      combo_hub_id: cascade.context.combo_hub_id, usage_priority: cascade.effectiveUsagePriority,
    };
    setThreads(prev => prev.some(t => t.id === thread.id) ? prev : [thread, ...prev]);
    setTauriThreads(prev => prev?.some(t => t.id === thread.id) ? prev : [thread, ...(prev ?? [])]);
    setExpandedProjectIds(prev => prev.includes(group.id) ? prev : [...prev, group.id]);
    if (scopeRef.current === currentScope) {
      jumpToTarget({ ...target, worktreeId: thread.id, employee });
      activeThreadIdRef.current = thread.id;
      setActiveThreadId(thread.id);
    }
  }, [activeEmployee, activeThreadIdRef, branchRouting, codeProjects, currentScope, employees,
    jumpToTarget, setActiveThreadId, setExpandedProjectIds, setTauriThreads, setThreads, threads, videoProjects]);

  return {
    selectThread,
    handleSelectWorktree,
    handleSelectVideoProject,
    createWorktree,
    jumpToTarget,
  };
}
