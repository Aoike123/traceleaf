import type {
  CodeProjectGroup,
  EmployeeRecord,
  StudioId,
  ThreadRecord,
  VideoProjectEntry,
} from '../../contracts/os.ts';
import { type ThreadSummary, type WorkspaceSummary } from '../../lib/bridge.ts';

export function resolveCodeWorkspaceId(params: {
  worktreeLabel: string;
  codeProjects: CodeProjectGroup[];
  tauriWorkspaces: WorkspaceSummary[];
  activeThread?: ThreadSummary | ThreadRecord | null;
  explicitWorkspaceId?: string | null;
  activeEmployeeWorkspaceId?: string | null;
}): string | undefined {
  if (params.explicitWorkspaceId?.trim()) {
    return params.explicitWorkspaceId.trim();
  }
  if (
    params.activeThread &&
    params.activeThread.studio_id === 'code' &&
    params.activeThread.workspace_id &&
    (!params.activeThread.isolation_ref || params.activeThread.isolation_ref === params.worktreeLabel)
  ) {
    return params.activeThread.workspace_id;
  }
  const matchingGroups = params.codeProjects.filter((g) =>
    g.worktrees.some((wt) => wt.id === params.worktreeLabel),
  );
  if (matchingGroups.length === 1 && matchingGroups[0]?.workspaceId) {
    return matchingGroups[0].workspaceId;
  }
  if (matchingGroups.length > 1) {
    if (params.activeEmployeeWorkspaceId?.trim()) {
      const empMatches = matchingGroups.filter(
        (g) => g.workspaceId === params.activeEmployeeWorkspaceId?.trim(),
      );
      if (empMatches.length === 1 && empMatches[0]?.workspaceId) {
        return empMatches[0].workspaceId;
      }
    }
    return undefined;
  }
  const codeWorkspaces = params.tauriWorkspaces.filter((w) => w.studio_id === 'code');
  if (codeWorkspaces.length === 1) return codeWorkspaces[0]!.id;
  return undefined;
}

export function isLegacySystemInboxThread(thread: { id: string; role_id?: string }): boolean {
  return thread.role_id === 'ceo' || thread.id.startsWith('os-pool:media-inbox:');
}

export function selectScopedThread<
  T extends Pick<ThreadSummary, 'id' | 'studio_id' | 'workspace_id' | 'archived' | 'isolation_ref'> & {
    employee_id?: string | null;
    role_id?: string;
  },
>(
  list: readonly T[],
  params: {
    studioId: StudioId;
    workspaceId?: string;
    preferredThreadId?: string | null;
    isolationRef?: string | null;
    employeeId?: string | null;
    roleId?: string | null;
    strictWorkspace?: boolean;
    employees?: readonly EmployeeRecord[];
    allowLegacyFallback?: boolean;
  },
): T | null {
  if (params.strictWorkspace && !params.workspaceId) {
    return null;
  }
  const inScope = (thread: T) =>
    !thread.archived &&
    !isLegacySystemInboxThread(thread) &&
    thread.studio_id === params.studioId &&
    (params.workspaceId === undefined || thread.workspace_id === params.workspaceId);

  const employeeId = params.employeeId?.trim() || null;
  const legacyUniqueMatch = (() => {
    if (params.allowLegacyFallback === false) return false;
    if (!employeeId) return true;
    if (!params.employees) return true;
    const roleMatches = params.employees.filter(
      (emp) =>
        emp.view_kind === params.studioId &&
        (!params.roleId || emp.role_id === params.roleId) &&
        (emp.workspace_id == null ||
          params.workspaceId === undefined ||
          emp.workspace_id === params.workspaceId),
    );
    return roleMatches.length === 1 && roleMatches[0]?.id === employeeId;
  })();
  const matchesEmployeeExact = (thread: T) =>
    inScope(thread) && (!employeeId || thread.employee_id === employeeId);
  const matchesLegacyFallback = (thread: T) =>
    inScope(thread) &&
    (!employeeId ||
      (legacyUniqueMatch &&
        (thread.employee_id == null || thread.employee_id === '') &&
        (!params.roleId || !thread.role_id || thread.role_id === params.roleId)));

  const hasExactEmployeeThread = Boolean(employeeId && list.some(matchesEmployeeExact));

  const matchesIsolation = (thread: T) =>
    !params.isolationRef ||
    thread.isolation_ref === params.isolationRef ||
    thread.id === params.isolationRef;

  const preferred = params.preferredThreadId
    ? list.find((t) => {
        if (t.id !== params.preferredThreadId) return false;
        if (!matchesIsolation(t)) return false;
        if (employeeId) {
          if (t.employee_id) return t.employee_id === employeeId && inScope(t);
          return !hasExactEmployeeThread && matchesLegacyFallback(t);
        }
        return inScope(t);
      })
    : undefined;
  if (preferred) return preferred;

  if (params.isolationRef) {
    const exactIsolation =
      list.find((t) => matchesEmployeeExact(t) && matchesIsolation(t)) ??
      (!hasExactEmployeeThread
        ? list.find((t) => matchesLegacyFallback(t) && matchesIsolation(t))
        : undefined);
    return exactIsolation ?? null;
  }

  return (
    list.find(matchesEmployeeExact) ??
    (!hasExactEmployeeThread ? list.find(matchesLegacyFallback) : undefined) ??
    null
  );
}

export interface AtomicJumpTargetInput {
  studioId: StudioId;
  employeeId?: string | null;
  employee?: EmployeeRecord | null;
  workspaceId?: string | null;
  threadId?: string | null;
  videoProject?: VideoProjectEntry;
  worktreeId?: string | null;
}

export interface AtomicJumpBindingResult {
  employee: EmployeeRecord | null;
  departmentId: string | null;
  workspaceId: string | null;
  videoProject: VideoProjectEntry | null;
  worktreeId: string | null;
  threadId: string | null;
}

export function resolveAtomicJumpBinding(params: {
  target: AtomicJumpTargetInput;
  employees: readonly EmployeeRecord[];
  activeEmployee: EmployeeRecord | null;
  codeProjects: readonly CodeProjectGroup[];
  videoProjects: readonly VideoProjectEntry[];
  threads: readonly ThreadRecord[];
}): AtomicJumpBindingResult {
  const { target, employees, activeEmployee, codeProjects, videoProjects, threads } = params;
  const explicitThread = target.threadId
    ? threads.find((t) => t.id === target.threadId && !t.archived)
    : undefined;

  const targetEmpId = target.employee?.id ?? target.employeeId ?? explicitThread?.employee_id ?? null;
  const resolvedEmployee =
    target.employee ??
    (targetEmpId ? employees.find((e) => e.id === targetEmpId) : undefined) ??
    (activeEmployee &&
    activeEmployee.view_kind === target.studioId &&
    (!target.workspaceId || !activeEmployee.workspace_id || activeEmployee.workspace_id === target.workspaceId)
      ? activeEmployee
      : undefined) ??
    (target.workspaceId
      ? employees.find((e) => e.view_kind === target.studioId && e.workspace_id === target.workspaceId)
      : undefined) ??
    employees.find((e) => e.view_kind === target.studioId && (!target.workspaceId || !e.workspace_id)) ??
    null;

  const targetWorktreeGroup = (() => {
    if (!target.worktreeId) return undefined;
    const preferredWs =
      target.workspaceId ??
      explicitThread?.workspace_id ??
      target.employee?.workspace_id ??
      (activeEmployee?.view_kind === target.studioId ? activeEmployee.workspace_id : null) ??
      null;
    if (preferredWs) {
      const exact = codeProjects.find(
        (g) =>
          g.workspaceId === preferredWs && g.worktrees.some((wt) => wt.id === target.worktreeId),
      );
      if (exact) return exact;
    }
    const matches = codeProjects.filter((g) =>
      g.worktrees.some((wt) => wt.id === target.worktreeId),
    );
    return matches.length === 1 ? matches[0] : undefined;
  })();

  const resolvedWorkspaceId =
    target.workspaceId ??
    explicitThread?.workspace_id ??
    target.videoProject?.workspaceId ??
    targetWorktreeGroup?.workspaceId ??
    resolvedEmployee?.workspace_id ??
    null;

  const matchedVideoProject =
    target.videoProject ??
    (target.studioId === 'video' && resolvedWorkspaceId
      ? videoProjects.find((p) => p.workspaceId === resolvedWorkspaceId || p.id === resolvedWorkspaceId) ?? null
      : null);

  const explicitIsolationRef =
    target.studioId === 'code'
      ? target.worktreeId ?? explicitThread?.isolation_ref ?? null
      : null;

  const scopedThread = selectScopedThread(threads, {
    studioId: target.studioId,
    workspaceId: resolvedWorkspaceId ?? undefined,
    preferredThreadId: target.threadId,
    isolationRef: explicitIsolationRef,
    employeeId: resolvedEmployee?.id ?? null,
    roleId: resolvedEmployee?.role_id ?? null,
    strictWorkspace: target.studioId === 'code',
    employees,
  });

  const targetCodeGroup =
    target.studioId === 'code'
      ? codeProjects.find((g) => !resolvedWorkspaceId || g.workspaceId === resolvedWorkspaceId)
      : undefined;

  const scopedWorktreeId =
    target.studioId === 'code' && scopedThread
      ? (scopedThread.isolation_ref ??
          targetCodeGroup?.worktrees.find((wt) => wt.id === scopedThread.id)?.id ??
          null)
      : null;

  const resolvedWorktreeId =
    target.studioId === 'code'
      ? explicitIsolationRef ??
        scopedWorktreeId ??
        targetCodeGroup?.worktrees[0]?.id ??
        null
      : null;

  const resolvedThreadId =
    explicitThread &&
    explicitThread.studio_id === target.studioId &&
    (!resolvedWorkspaceId || explicitThread.workspace_id === resolvedWorkspaceId) &&
    (!resolvedEmployee?.id ||
      !explicitThread.employee_id ||
      explicitThread.employee_id === resolvedEmployee.id) &&
    (!resolvedWorktreeId ||
      explicitThread.isolation_ref === resolvedWorktreeId ||
      explicitThread.id === resolvedWorktreeId)
      ? explicitThread.id
      : scopedThread?.id ?? null;

  return {
    employee: resolvedEmployee,
    departmentId: resolvedEmployee?.department_id ?? null,
    workspaceId: resolvedWorkspaceId,
    videoProject: matchedVideoProject,
    worktreeId: resolvedWorktreeId,
    threadId: resolvedThreadId,
  };
}
