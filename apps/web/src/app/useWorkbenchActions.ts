/**
 * Workbench command handlers facade composing streaming dispatch and pool/approval actions.
 */
import type { Dispatch, MutableRefObject, SetStateAction } from 'react';
import type {
  AttentionItem,
  CodeProjectGroup,
  PlaybookRun,
  PoolEndpoint,
  RoleRoute,
  RoutingStrategy,
  StudioId,
  ThreadNode,
  ThreadRecord,
} from '../contracts/os.ts';
import {
  formatBridgeError,
  type RuntimeBridgeInfo,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../lib/bridge.ts';
import type { ThreadTurnMessage } from '../lib/telemetry-models.ts';
import { registerStudioWorkspace } from '../lib/thread-actions.ts';
import type { ComposerQueueItem } from '../shell/Composer.tsx';
import { useApprovalAndPoolActions, upsertRoleRoute } from './hooks/useApprovalAndPoolActions.ts';
import {
  resolveCodeWorkspaceId,
  selectScopedThread,
  useThreadStreaming,
} from './hooks/useThreadStreaming.ts';

export { resolveCodeWorkspaceId, selectScopedThread, upsertRoleRoute };

export interface UseWorkbenchActionsParams {
  bridge: RuntimeBridgeInfo;
  endpoints: PoolEndpoint[];
  setEndpoints: Dispatch<SetStateAction<PoolEndpoint[]>>;
  roleRoutes: RoleRoute[];
  setRoleRoutes: Dispatch<SetStateAction<RoleRoute[]>>;
  poolStrategies: Record<string, RoutingStrategy>;
  setPoolStrategies: Dispatch<SetStateAction<Record<string, RoutingStrategy>>>;
  threads: ThreadRecord[];
  setThreads: Dispatch<SetStateAction<ThreadRecord[]>>;
  threadNodes: ThreadNode[];
  setThreadNodes: Dispatch<SetStateAction<ThreadNode[]>>;
  setBranchLeavesByThread: Dispatch<SetStateAction<Record<string, string[]>>>;
  setMessagesByThread: Dispatch<SetStateAction<Record<string, ThreadTurnMessage[]>>>;
  messagesByThreadRef: MutableRefObject<Record<string, ThreadTurnMessage[]>>;
  codeProjects: CodeProjectGroup[];
  tauriWorkspaces: WorkspaceSummary[];
  setTauriWorkspaces: Dispatch<SetStateAction<WorkspaceSummary[]>>;
  tauriThreadsRef: MutableRefObject<ThreadSummary[] | null>;
  activeThreadIdRef: MutableRefObject<string | null>;
  setActiveThreadId: Dispatch<SetStateAction<string | null>>;
  setTauriThreads: Dispatch<SetStateAction<ThreadSummary[] | null>>;
  setTauriTelemetry: Dispatch<SetStateAction<TelemetryOverview | null>>;
  pendingItems: AttentionItem[] | undefined;
  setResolvedApprovals: Dispatch<SetStateAction<Record<string, string>>>;
  refreshOperations: () => void;
  model: string;
  effort: string;
  route: string;
  worktree: string;
  activeWorktreeId: string | null;
  activeVideoProjectId: string;
  activeVideoProjectIdRef: MutableRefObject<string>;
  codeRuns: Record<string, PlaybookRun>;
  setCodeRuns: Dispatch<SetStateAction<Record<string, PlaybookRun>>>;
  setCeoQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  setCodeQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  setCeoLog: Dispatch<SetStateAction<string[]>>;
  setCodeLog: Dispatch<SetStateAction<string[]>>;
}

export function useWorkbenchActions(params: UseWorkbenchActionsParams) {
  const pushMessage = (target: 'ceo' | 'code', text: string) => {
    const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
    const entry = `${stamp} · ${text}`;
    if (target === 'ceo') params.setCeoLog((prev) => [...prev, entry]);
    else params.setCodeLog((prev) => [...prev, entry]);
  };

  const handleRegisterWorkspace = async (
    studioId: StudioId,
    rootPath: string,
    displayName?: string,
  ): Promise<WorkspaceSummary | null> => {
    const target: 'ceo' | 'code' = studioId === 'code' ? 'code' : 'ceo';
    try {
      const ws = await registerStudioWorkspace(studioId, rootPath, displayName);
      params.setTauriWorkspaces((prev) =>
        prev.some((w) => w.id === ws.id) ? prev : [...prev, ws],
      );
      pushMessage(target, `已注册工作区 ${ws.display_name}`);
      return ws;
    } catch (err) {
      pushMessage(target, `注册工作区失败: ${formatBridgeError(err)}`);
      return null;
    }
  };

  const streaming = useThreadStreaming({ ...params, pushMessage });
  const admin = useApprovalAndPoolActions({ ...params, pushMessage });

  return {
    pushMessage,
    handleRegisterWorkspace,
    ...streaming,
    ...admin,
  };
}
