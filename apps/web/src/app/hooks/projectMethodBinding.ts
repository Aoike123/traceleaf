import type {
  CodeProjectGroup,
  EmployeeRecord,
  StudioId,
  ThreadRecord,
  VideoProjectEntry,
} from '../../contracts/os.ts';
import {
  bindProjectMethod,
  getProjectMethodBinding,
  type ProjectMethodBinding,
  type WorkspaceSummary,
} from '../../lib/bridge.ts';
import { resolveCodeWorkspaceId } from './threadStreamingReducer.ts';

export interface ResolveActiveWorkspaceIdParams {
  studioId: StudioId;
  selectedCodeWorkspaceId?: string | null;
  activeThread?: Pick<ThreadRecord, 'studio_id' | 'workspace_id'> | null;
  activeEmployee?: Pick<EmployeeRecord, 'view_kind' | 'workspace_id'> | null;
  activeVideoProject?: Pick<VideoProjectEntry, 'id' | 'workspaceId'> | null;
  worktreeLabel: string;
  codeProjects: readonly CodeProjectGroup[];
  tauriWorkspaces: readonly WorkspaceSummary[];
}

export function resolveActiveWorkspaceId(
  params: ResolveActiveWorkspaceIdParams,
): string | null {
  if (params.studioId === 'code' && params.selectedCodeWorkspaceId &&
      params.tauriWorkspaces.some(w => w.studio_id === 'code' && w.id === params.selectedCodeWorkspaceId)) {
    return params.selectedCodeWorkspaceId;
  }
  if (
    params.activeThread &&
    params.activeThread.studio_id === params.studioId &&
    params.activeThread.workspace_id
  ) {
    return params.activeThread.workspace_id;
  }
  if (params.studioId === 'video') {
    const vidWs =
      params.activeVideoProject?.workspaceId ||
      (params.activeEmployee?.view_kind === 'video' ? params.activeEmployee.workspace_id : null) ||
      params.tauriWorkspaces.find((w) => w.studio_id === 'video')?.id ||
      null;
    return vidWs || null;
  }
  if (params.studioId === 'code') {
    const codeWs =
      resolveCodeWorkspaceId({
        worktreeLabel: params.worktreeLabel,
        codeProjects: [...params.codeProjects],
        tauriWorkspaces: [...params.tauriWorkspaces],
        activeEmployeeWorkspaceId:
          params.activeEmployee?.view_kind === 'code' ? params.activeEmployee.workspace_id : null,
      }) ||
      (params.activeEmployee?.view_kind === 'code' ? params.activeEmployee.workspace_id : null) ||
      null;
    return codeWs || null;
  }
  return (
    (params.activeEmployee?.view_kind === params.studioId
      ? params.activeEmployee.workspace_id
      : null) ||
    params.tauriWorkspaces.find((w) => w.studio_id === params.studioId)?.id ||
    null
  );
}

export function applyProjectMethodBindingCache(
  prev: Record<string, string | null>,
  workspaceId: string,
  methodId: string | null | undefined,
): Record<string, string | null> {
  const normalized = methodId?.trim() || null;
  if (workspaceId in prev && prev[workspaceId] === normalized) {
    return prev;
  }
  return { ...prev, [workspaceId]: normalized };
}

export async function syncProjectMethodBindingForWorkspace(
  workspaceId: string,
  fetcher: (wsId: string) => Promise<ProjectMethodBinding> = getProjectMethodBinding,
): Promise<{ workspaceId: string; methodId: string | null } | null> {
  const trimmed = workspaceId.trim();
  if (!trimmed) return null;
  try {
    const binding = await fetcher(trimmed);
    return {
      workspaceId: binding.workspace_id || trimmed,
      methodId: binding.method_id?.trim() || null,
    };
  } catch {
    return null;
  }
}

export async function bindAndCacheProjectMethod(
  workspaceId: string,
  methodId: string | null,
  binder: (wsId: string, mId: string | null) => Promise<ProjectMethodBinding> = bindProjectMethod,
): Promise<ProjectMethodBinding> {
  return binder(workspaceId, methodId);
}
