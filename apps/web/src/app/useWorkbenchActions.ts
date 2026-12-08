/**
 * Workbench command handlers facade composing streaming dispatch and pool/approval actions.
 */
import {
  useCallback,
  useMemo,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from 'react';
import type {
  AttentionItem,
  CliBackend,
  CodeProjectGroup,
  ComboHubRecord,
  DepartmentRecord,
  EmployeeRecord,
  ExecutionBaseline,
  ExecutionTrack,
  MethodComboBinding,
  PlaybookRun,
  PoolEndpoint,
  RoleRoute,
  RoutingStrategy,
  StudioId,
  ThreadNode,
  ThreadRecord,
  UsagePriority,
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
import type { QueueMigrationOwnerMatch } from './hooks/threadStreamingReducer.ts';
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
  comboHubs?: ComboHubRecord[];
  methodComboBindings?: MethodComboBinding[];
  projectMethodId?: string | null;
  employees?: EmployeeRecord[];
  activeEmployee?: EmployeeRecord | null;
  preferredTrackMode?: { mode: ExecutionTrack['track']; backend?: CliBackend | null } | null;
  pendingComboHubId?: string | null;
  pendingUsagePriority?: UsagePriority | null;
  onClearPendingThreadOverrides?: () => void;
  executionBaseline?: ExecutionBaseline;
  setDepartments: Dispatch<SetStateAction<DepartmentRecord[]>>;
  setEmployees: Dispatch<SetStateAction<EmployeeRecord[]>>;
  setComboHubs: Dispatch<SetStateAction<ComboHubRecord[]>>;
  setMethodComboBindings: Dispatch<SetStateAction<MethodComboBinding[]>>;
  setProjectMethodBindings?: Dispatch<SetStateAction<Record<string, string | null>>>;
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
  worktree: string;
  activeWorktreeId: string | null;
  codeWorkspaceId?: string | null;
  activeVideoProjectId: string;
  activeVideoProjectIdRef: MutableRefObject<string>;
  codeRuns: Record<string, PlaybookRun>;
  setCodeRuns: Dispatch<SetStateAction<Record<string, PlaybookRun>>>;
  setCodeQueue: Dispatch<SetStateAction<ComposerQueueItem[]>>;
  onThreadCreatedMigrateQueue?: (
    fromScopeKey: string,
    threadId: string,
    ownerMatch?: QueueMigrationOwnerMatch,
  ) => void;
  setOpsLog: Dispatch<SetStateAction<string[]>>;
  setCodeLog: Dispatch<SetStateAction<string[]>>;
}

export function useWorkbenchActions(params: UseWorkbenchActionsParams) {
  const { setOpsLog, setCodeLog, setTauriWorkspaces } = params;
  const pushMessage = useCallback(
    (target: 'ops' | 'code', text: string) => {
      const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
      const entry = `${stamp} · ${text}`;
      if (target === 'ops') setOpsLog((prev) => [...prev, entry]);
      else setCodeLog((prev) => [...prev, entry]);
    },
    [setCodeLog, setOpsLog],
  );

  const handleRegisterWorkspace = useCallback(
    async (
      studioId: StudioId,
      rootPath: string,
      displayName?: string,
    ): Promise<WorkspaceSummary | null> => {
      const target: 'ops' | 'code' = studioId === 'code' ? 'code' : 'ops';
      try {
        const ws = await registerStudioWorkspace(studioId, rootPath, displayName);
        setTauriWorkspaces((prev) =>
          prev.some((w) => w.id === ws.id) ? prev : [...prev, ws],
        );
        pushMessage(target, `已注册工作区 ${ws.display_name}`);
        return ws;
      } catch (err) {
        pushMessage(target, `注册工作区失败: ${formatBridgeError(err)}`);
        return null;
      }
    },
    [pushMessage, setTauriWorkspaces],
  );

  const streaming = useThreadStreaming({ ...params, pushMessage });
  const admin = useApprovalAndPoolActions({ ...params, pushMessage });

  return useMemo(
    () => ({
      pushMessage,
      handleRegisterWorkspace,
      ...streaming,
      ...admin,
    }),
    [admin, handleRegisterWorkspace, pushMessage, streaming],
  );
}
