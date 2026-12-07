/**
 * Workbench command handlers for CEO dispatch, Code & Video Studio turns,
 * pi thread forking, CEO approval resolution, and pool/endpoint administration.
 */
import type { Dispatch, MutableRefObject, SetStateAction } from 'react';
import type {
  AttentionItem,
  CodeProjectGroup,
  ExecutionTrack,
  LlmProtocol,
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
  getTelemetryOverview,
  resolveAttentionItem,
  setPoolStrategy,
  setRoleRoute,
  togglePoolEndpoint,
  upsertPoolEndpoint,
  type RuntimeBridgeInfo,
  type TelemetryOverview,
  type ThreadSummary,
  type UpsertPoolEndpointRequest,
  type WorkspaceSummary,
} from '../lib/bridge.ts';
import type { ThreadTurnMessage } from '../lib/telemetry-models.ts';
import {
  cancelStudioTurn,
  createStudioThread,
  fetchThreadHistory,
  forkThreadWithTree,
  historyViewToTurnMessages,
  registerStudioWorkspace,
  resolveThreadLineage,
  sendStudioTurn,
  steerStudioTurn,
  switchThreadBranch,
} from '../lib/thread-actions.ts';
import type { ComposerQueueItem } from '../shell/Composer.tsx';
import { reconcileTurnAckMessages } from './useTauriKernelSync.ts';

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

export function upsertRoleRoute(list: RoleRoute[], nextRoute: RoleRoute): RoleRoute[] {
  let replaced = false;
  const updated = list.map((r) => {
    if (r.role_id !== nextRoute.role_id || r.studio_id !== nextRoute.studio_id) return r;
    replaced = true;
    return nextRoute;
  });
  return replaced ? updated : [...updated, nextRoute];
}

export function resolveCodeWorkspaceId(params: {
  worktreeLabel: string;
  codeProjects: CodeProjectGroup[];
  tauriWorkspaces: WorkspaceSummary[];
  activeThread?: ThreadSummary | ThreadRecord | null;
}): string | undefined {
  const matchedGroup = params.codeProjects.find((g) =>
    g.worktrees.some((wt) => wt.id === params.worktreeLabel),
  );
  if (matchedGroup?.workspaceId) return matchedGroup.workspaceId;
  if (
    params.activeThread &&
    params.activeThread.studio_id === 'code' &&
    (!params.activeThread.isolation_ref || params.activeThread.isolation_ref === params.worktreeLabel)
  ) {
    return params.activeThread.workspace_id;
  }
  const codeWorkspaces = params.tauriWorkspaces.filter((w) => w.studio_id === 'code');
  if (codeWorkspaces.length === 1) return codeWorkspaces[0]!.id;
  return undefined;
}

export function selectScopedThread<T extends Pick<ThreadSummary, 'id' | 'studio_id' | 'workspace_id' | 'archived' | 'isolation_ref'>>(
  list: readonly T[],
  params: {
    studioId: StudioId;
    workspaceId?: string;
    preferredThreadId?: string | null;
    isolationRef?: string | null;
    strictWorkspace?: boolean;
  },
): T | null {
  if (params.strictWorkspace && !params.workspaceId) {
    return null;
  }
  const inScope = (thread: T) =>
    !thread.archived &&
    thread.studio_id === params.studioId &&
    (params.workspaceId === undefined || thread.workspace_id === params.workspaceId);

  const preferred = params.preferredThreadId
    ? list.find((t) => t.id === params.preferredThreadId && inScope(t))
    : undefined;
  if (preferred) return preferred;

  if (params.isolationRef) {
    const exactIsolation = list.find(
      (t) => inScope(t) && t.isolation_ref === params.isolationRef,
    );
    if (exactIsolation) return exactIsolation;
    // Never fall back to a different isolation branch when an explicit isolationRef was requested.
    if (params.strictWorkspace) return null;
  }

  return list.find(inScope) ?? null;
}

export function useWorkbenchActions({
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
}: UseWorkbenchActionsParams) {
  const pushMessage = (target: 'ceo' | 'code', text: string) => {
    const stamp = new Date().toLocaleTimeString('zh-CN', { hour12: false });
    const entry = `${stamp} · ${text}`;
    if (target === 'ceo') setCeoLog((prev) => [...prev, entry]);
    else setCodeLog((prev) => [...prev, entry]);
  };

  const resolvePoolForRole = (roleId: string, studioId?: StudioId): string => {
    const routeEntry =
      (studioId
        ? roleRoutes.find((r) => r.role_id === roleId && r.studio_id === studioId)
        : undefined) ?? roleRoutes.find((r) => r.role_id === roleId);
    return (
      routeEntry?.primary_pool_id ??
      endpoints.find((e) => e.enabled)?.pool_id ??
      'pool_api_sticky'
    );
  };

  const dispatchStudioTurn = async (params: {
    target: 'ceo' | 'code';
    studioId: StudioId;
    roleId: string;
    title: string;
    text: string;
    focusJson: Record<string, unknown>;
    focusLabel?: string;
    preferredThreadId?: string | null;
    isolationRef?: string | null;
    workspaceId?: string;
  }): Promise<boolean> => {
    const {
      target,
      studioId,
      roleId,
      title,
      text,
      focusJson,
      focusLabel,
      preferredThreadId,
      isolationRef,
      workspaceId,
    } = params;

    const strictWorkspace = studioId === 'code';
    const inScope = (thread: ThreadSummary | ThreadRecord) =>
      !thread.archived &&
      thread.studio_id === studioId &&
      (workspaceId === undefined || thread.workspace_id === workspaceId);

    const activeAtDispatch = activeThreadIdRef.current;
    const activateThread = (threadId: string) => {
      if (
        workspaceId !== undefined &&
        (activeVideoProjectIdRef.current !== activeVideoProjectId ||
          activeThreadIdRef.current !== activeAtDispatch)
      ) return;
      activeThreadIdRef.current = threadId;
      setActiveThreadId(threadId);
    };

    if (bridge.mode !== 'tauri') {
      const now = Date.now();
      if (strictWorkspace && !workspaceId) {
        pushMessage(target, '派发失败: 请先在左侧选择明确的代码工作区');
        return false;
      }
      const matched = selectScopedThread(threads, {
        studioId,
        workspaceId,
        preferredThreadId: preferredThreadId ?? activeThreadIdRef.current,
        isolationRef,
        strictWorkspace,
      });

      let threadId = matched?.id ?? null;
      if (!threadId) {
        const newWorkspaceId = workspaceId ?? (studioId === 'code' ? 'ws_code_meridian' : 'ws_vid_mv');
        const track: ExecutionTrack = {
          track: 'native',
          pool_id: resolvePoolForRole(roleId, studioId),
          model,
          reasoning_effort: effort ? effort.toLowerCase() : null,
        };
        const created = await createStudioThread({
          workspace_id: newWorkspaceId,
          studio_id: studioId,
          role_id: roleId,
          title,
          track,
        });
        threadId = created.thread_id;
        const newThread: ThreadRecord = {
          id: threadId,
          workspace_id: newWorkspaceId,
          studio_id: studioId,
          parent_thread_id: null,
          role_id: roleId,
          title,
          active_leaf_id: null,
          track: created.track,
          ext_session_id: null,
          isolation_ref: isolationRef ?? null,
          status: 'idle',
          archived: false,
          created_at_ms: now,
          updated_at_ms: now,
        };
        setThreads((prev) => [newThread, ...prev]);
      }

      activateThread(threadId);

      const userNodeId = `node_u_${now.toString(36)}`;
      const assistantNodeId = `node_a_${(now + 1).toString(36)}`;
      const parentLeaf =
        threads.find((t) => t.id === threadId)?.active_leaf_id ?? null;

      const userMsg: ThreadTurnMessage = {
        id: userNodeId,
        threadId,
        nodeId: userNodeId,
        role: 'user',
        text,
        workedSteps: [],
        focusLabel,
        trackLabel: `${model} · ${effort}`,
        createdAtMs: now,
      };

      const assistantReplyText =
        studioId === 'code'
          ? `已在隔离副本「${isolationRef ?? worktree}」登记任务指令（预览模式，连接桌面端内核后将实时执行并流式返回工具结果）。`
          : `已带入${focusLabel ? `「${focusLabel}」` : '当前项目'}上下文（预览模式，连接桌面端内核后将驱动 NativeLoop 实时工具执行）。`;

      const assistantMsg: ThreadTurnMessage = {
        id: assistantNodeId,
        threadId,
        nodeId: assistantNodeId,
        role: 'assistant',
        text: assistantReplyText,
        reasoningText: `上下文检查：studio=${studioId}，role=${roleId}${focusLabel ? `，focus=${focusLabel}` : ''}。当前为浏览器预览模式。`,
        workedSteps: [
          {
            id: `ws_${now}`,
            kind: 'reasoning',
            title: '上下文装载与路由校验',
            detail: `${model} (${effort}) · ${focusLabel ?? title}`,
            duration_ms: 48,
            ok: true,
          },
        ],
        trackLabel: `Preview · ${model}`,
        streaming: false,
        status: 'completed',
        createdAtMs: now + 1,
      };

      setMessagesByThread((prev) => ({
        ...prev,
        [threadId!]: [...(prev[threadId!] ?? []), userMsg, assistantMsg],
      }));
      setThreadNodes((prev) => [
        ...prev,
        {
          id: userNodeId,
          thread_id: threadId!,
          parent_node_id: parentLeaf,
          turn_seq: prev.length + 1,
          kind: 'message',
          payload: { role: 'user', text, focus_label: focusLabel },
          created_at_ms: now,
        },
        {
          id: assistantNodeId,
          thread_id: threadId!,
          parent_node_id: userNodeId,
          turn_seq: prev.length + 1,
          kind: 'message',
          payload: {
            role: 'assistant',
            text: assistantReplyText,
            worked_steps: assistantMsg.workedSteps,
            track_label: assistantMsg.trackLabel,
          },
          created_at_ms: now + 1,
        },
      ]);
      setThreads((prev) =>
        prev.map((t) =>
          t.id === threadId
            ? { ...t, active_leaf_id: assistantNodeId, updated_at_ms: now + 1 }
            : t,
        ),
      );
      pushMessage(target, `已在本地会话 ${threadId} 登记 · ${model} · ${text}`);
      return true;
    }

    try {
      if (strictWorkspace && !workspaceId) {
        throw new Error('请先选择明确的代码工作区后再派发任务，禁止跨项目回退');
      }
      const currentList = tauriThreadsRef.current ?? [];
      const existing = selectScopedThread(currentList, {
        studioId,
        workspaceId,
        preferredThreadId: preferredThreadId ?? activeThreadIdRef.current,
        isolationRef,
        strictWorkspace,
      });

      let threadId = existing?.id ?? null;
      if (!threadId) {
        const ws = workspaceId === undefined
          ? tauriWorkspaces.find((w) => w.studio_id === studioId)
          : tauriWorkspaces.find((w) => w.studio_id === studioId && w.id === workspaceId);
        if (!ws) {
          throw new Error(`未找到 ${studioId} 工作区 (${workspaceId ?? '未指定'})，请先注册工作区后再派发任务`);
        }
        const poolId = resolvePoolForRole(roleId, studioId);
        const track: ExecutionTrack = {
          track: 'native',
          pool_id: poolId,
          model,
          reasoning_effort: effort ? effort.toLowerCase() : null,
        };
        const handle = await createStudioThread({
          workspace_id: ws.id,
          studio_id: studioId,
          role_id: roleId,
          title,
          track,
        });
        threadId = handle.thread_id;
        const now = Date.now();
        const createdSummary: ThreadSummary = {
          id: handle.thread_id,
          workspace_id: ws.id,
          studio_id: studioId,
          parent_thread_id: null,
          role_id: roleId,
          title,
          active_leaf_id: handle.active_leaf_id,
          track: handle.track,
          ext_session_id: null,
          isolation_ref: isolationRef ?? null,
          status: 'idle',
          archived: false,
          created_at_ms: now,
          updated_at_ms: now,
        };
        setTauriThreads((prev) => [createdSummary, ...(prev ?? [])]);
        setThreads((prev) => [
          {
            ...createdSummary,
            studio_id: studioId,
            status: 'idle',
          },
          ...prev,
        ]);
      } else if (!inScope(existing!)) {
        throw new Error('目标线程不属于当前选中的工作区');
      }

      activateThread(threadId);

      const res = await sendStudioTurn(threadId, {
        text,
        image_paths: [],
        focus_json: focusJson,
      });

      setMessagesByThread((prev) =>
        reconcileTurnAckMessages(prev, {
          threadId: res.thread_id,
          turnId: res.turn_id,
          userNodeId: res.user_node_id,
          userText: text,
          focusLabel,
          trackLabel: `${model} · ${effort}`,
        }),
      );

      setTauriThreads((prev) =>
        prev
          ? prev.map((t) =>
              t.id === res.thread_id
                ? {
                    ...t,
                    status: t.status === 'done' || t.status === 'error' ? t.status : 'running',
                    active_leaf_id: t.active_leaf_id ?? res.user_node_id,
                    updated_at_ms: Date.now(),
                  }
                : t,
            )
          : prev,
      );
      setThreads((prev) =>
        prev.map((t) =>
          t.id === res.thread_id
            ? {
                ...t,
                status: t.status === 'done' || t.status === 'error' ? t.status : 'running',
                active_leaf_id: t.active_leaf_id ?? res.user_node_id,
                updated_at_ms: Date.now(),
              }
            : t,
        ),
      );

      pushMessage(
        target,
        `已派发至内核线程 ${res.thread_id} (Turn #${res.turn_seq}) · ${model} · ${text}`,
      );
      void getTelemetryOverview(res.thread_id).then(setTauriTelemetry).catch(() => {});
      return true;
    } catch (err) {
      pushMessage(target, `派发失败: ${formatBridgeError(err)}`);
      return false;
    }
  };

  const handleForkThread = async (
    threadId: string,
    fromNodeId: string,
    title?: string,
  ): Promise<ThreadRecord | null> => {
    const sourceThread = threads.find((t) => t.id === threadId);
    if (!sourceThread) return null;
    const logTarget: 'ceo' | 'code' = sourceThread.studio_id === 'code' ? 'code' : 'ceo';

    try {
      const result = await forkThreadWithTree({
        sourceThread,
        allNodes: threadNodes,
        fromNodeId,
        title,
      });
      const forkedThread = result.forkedThread;
      if (!forkedThread) return null;

      const existingMsgs = messagesByThreadRef.current[threadId] ?? [];
      const cutIdx = existingMsgs.findIndex((m) => m.nodeId === fromNodeId || m.id === fromNodeId);
      const prefixMsgs = (cutIdx >= 0 ? existingMsgs.slice(0, cutIdx + 1) : existingMsgs).map(
        (m, idx) => ({
          ...m,
          id: `${forkedThread.id}_m${idx + 1}`,
          threadId: forkedThread.id,
        }),
      );

      setThreads((prev) => [forkedThread, ...prev]);
      if (result.clonedNodes && result.clonedNodes.length > 0) {
        setThreadNodes((prev) => [...prev, ...result.clonedNodes!]);
      }
      setMessagesByThread((prev) => ({
        ...prev,
        [forkedThread.id]: prefixMsgs,
      }));

      if (bridge.mode === 'tauri') {
        setTauriThreads((prev) => [
          {
            ...forkedThread,
            status: forkedThread.status,
          },
          ...(prev ?? []),
        ]);
      }

      activeThreadIdRef.current = forkedThread.id;
      setActiveThreadId(forkedThread.id);
      if (bridge.mode === 'tauri') {
        void fetchThreadHistory(forkedThread.id)
          .then((view) => {
            const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
            setBranchLeavesByThread((prev) => ({
              ...prev,
              [forkedThread.id]: branchLeaves,
            }));
            if (nodes.length > 0) {
              setThreadNodes((prev) => [
                ...prev.filter((n) => n.thread_id !== forkedThread.id),
                ...nodes,
              ]);
            }
            if (activeMessages.length > 0) {
              setMessagesByThread((prev) => ({
                ...prev,
                [forkedThread.id]: activeMessages,
              }));
            }
          })
          .catch(() => {});
      }
      pushMessage(
        logTarget,
        `已分叉新对话分支「${forkedThread.title}」(${forkedThread.id})`,
      );
      return forkedThread;
    } catch (err) {
      pushMessage(logTarget, `分叉对话失败: ${formatBridgeError(err)}`);
      return null;
    }
  };

  const handleSwitchBranch = async (threadId: string, leafNodeId: string): Promise<void> => {
    const matched = threads.find((t) => t.id === threadId);
    const logTarget: 'ceo' | 'code' = matched?.studio_id === 'code' ? 'code' : 'ceo';
    try {
      const updated = await switchThreadBranch(threadId, leafNodeId);
      setThreads((prev) =>
        prev.map((t) =>
          t.id === threadId
            ? { ...t, active_leaf_id: updated.active_leaf_id ?? leafNodeId }
            : t,
        ),
      );
      setTauriThreads((prev) =>
        prev
          ? prev.map((t) =>
              t.id === threadId
                ? { ...t, active_leaf_id: updated.active_leaf_id ?? leafNodeId }
                : t,
            )
          : prev,
      );
      if (bridge.mode === 'tauri') {
        const view = await fetchThreadHistory(threadId);
        const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
        setBranchLeavesByThread((prev) => ({ ...prev, [threadId]: branchLeaves }));
        setThreadNodes((prev) => [
          ...prev.filter((n) => n.thread_id !== threadId),
          ...nodes,
        ]);
        setMessagesByThread((prev) => ({ ...prev, [threadId]: activeMessages }));
      } else {
        const threadOnly = threadNodes.filter((n) => n.thread_id === threadId);
        const lineage = resolveThreadLineage(threadOnly, leafNodeId);
        if (lineage.length > 0) {
          setMessagesByThread((prev) => ({
            ...prev,
            [threadId]: lineage.map((n) => ({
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
            })),
          }));
        }
      }
      pushMessage(logTarget, `已切换线程 ${threadId} 活跃分支至 ${leafNodeId}`);
    } catch (err) {
      pushMessage(logTarget, `切换分支失败: ${formatBridgeError(err)}`);
    }
  };

  const handleSteerTurn = async (threadId: string, text: string): Promise<boolean> => {
    const trimmed = text.trim();
    if (!trimmed) return false;
    const matched = threads.find((t) => t.id === threadId);
    const logTarget: 'ceo' | 'code' = matched?.studio_id === 'code' ? 'code' : 'ceo';
    try {
      await steerStudioTurn(threadId, { source: 'user', text: trimmed });
      setMessagesByThread((prev) => ({
        ...prev,
        [threadId]: [
          ...(prev[threadId] ?? []),
          {
            id: `steer_${Date.now().toString(36)}`,
            threadId,
            nodeId: `steer_${Date.now().toString(36)}`,
            role: 'user',
            text: `[实时引导] ${trimmed}`,
            workedSteps: [],
            createdAtMs: Date.now(),
          },
        ],
      }));
      pushMessage(logTarget, `已向线程 ${threadId} 发送实时引导 (Steer): ${trimmed}`);
      return true;
    } catch (err) {
      pushMessage(logTarget, `实时引导失败: ${formatBridgeError(err)}`);
      return false;
    }
  };

  const handleCancelTurn = async (threadId: string): Promise<void> => {
    const matched = threads.find((t) => t.id === threadId);
    const logTarget: 'ceo' | 'code' = matched?.studio_id === 'code' ? 'code' : 'ceo';
    try {
      await cancelStudioTurn(threadId);
      setThreads((prev) =>
        prev.map((t) => (t.id === threadId ? { ...t, status: 'idle' } : t)),
      );
      setTauriThreads((prev) =>
        prev ? prev.map((t) => (t.id === threadId ? { ...t, status: 'idle' } : t)) : prev,
      );
      setMessagesByThread((prev) => ({
        ...prev,
        [threadId]: (prev[threadId] ?? []).map((m) =>
          m.streaming ? { ...m, streaming: false, status: 'cancelled' } : m,
        ),
      }));
      pushMessage(logTarget, `已请求中断线程 ${threadId} 当前轮次`);
    } catch (err) {
      pushMessage(logTarget, `中断轮次失败: ${formatBridgeError(err)}`);
    }
  };

  const handleRegisterWorkspace = async (
    studioId: StudioId,
    rootPath: string,
    displayName?: string,
  ): Promise<WorkspaceSummary | null> => {
    const target: 'ceo' | 'code' = studioId === 'code' ? 'code' : 'ceo';
    try {
      const ws = await registerStudioWorkspace(studioId, rootPath, displayName);
      setTauriWorkspaces((prev) =>
        prev.some((w) => w.id === ws.id) ? prev : [...prev, ws],
      );
      pushMessage(target, `已注册工作区 ${ws.display_name} (${ws.root_path})`);
      return ws;
    } catch (err) {
      pushMessage(target, `注册工作区失败: ${formatBridgeError(err)}`);
      return null;
    }
  };

  const handleCeoSend = (text: string) => {
    setCeoQueue((prev) => prev.slice(1));
    const studioId: StudioId = route.includes('代码') ? 'code' : 'video';
    const roleId = route.includes('代码')
      ? 'rust_architect'
      : route.includes('配音')
        ? 'voice_actor'
        : 'video_director';
    const worktreeLabel = activeWorktreeId ?? worktree;
    const workspaceId =
      studioId === 'code'
        ? resolveCodeWorkspaceId({
            worktreeLabel,
            codeProjects,
            tauriWorkspaces,
          })
        : tauriWorkspaces.find((w) => w.studio_id === 'video')?.id;
    void dispatchStudioTurn({
      target: 'ceo',
      studioId,
      roleId,
      title: `CEO · ${text.slice(0, 24)}`,
      text,
      focusJson: { route, model, effort, source: 'ceo_inbox' },
      workspaceId,
      ...(studioId === 'code' ? { isolationRef: worktreeLabel } : {}),
    });
  };

  const handleCodeSend = async (text: string) => {
    const previousRun = codeRuns[worktree];
    const worktreeLabel = activeWorktreeId ?? worktree;
    const activeThread = (tauriThreadsRef.current ?? []).find(
      (t) => t.id === activeThreadIdRef.current,
    );
    const workspaceId = resolveCodeWorkspaceId({
      worktreeLabel,
      codeProjects,
      tauriWorkspaces,
      activeThread,
    });
    const sent = await dispatchStudioTurn({
      target: 'code',
      studioId: 'code',
      roleId: 'rust_architect',
      title: `Code · ${worktreeLabel}`,
      text,
      focusJson: { worktree: worktreeLabel, model, effort, source: 'code_studio' },
      focusLabel: worktreeLabel,
      isolationRef: worktreeLabel,
      workspaceId,
    });
    if (!sent) return false;
    setCodeQueue((prev) => prev.slice(1));
    setCodeRuns((prev) => {
      if (!previousRun || prev[worktree]?.id !== previousRun.id) return prev;
      const next = { ...prev };
      delete next[worktree];
      return next;
    });
    return true;
  };

  const handleVideoDirectorSend = async (
    text: string,
    workspaceId: string | undefined,
    focusLabel?: string,
    focusJson?: Record<string, unknown>,
    preferredThreadId?: string | null,
  ): Promise<boolean> => {
    if (!workspaceId) {
      pushMessage('ceo', '派发失败: 请先注册当前视频项目的工作区');
      return false;
    }
    try {
      return await dispatchStudioTurn({
        target: 'ceo',
        studioId: 'video',
        roleId: 'video_director',
        title: `Video · ${activeVideoProjectId}`,
        text,
        focusJson: {
          project_id: activeVideoProjectId,
          model,
          effort,
          source: 'video_assistant',
          ...(focusJson ?? {}),
        },
        focusLabel,
        preferredThreadId,
        workspaceId,
      });
    } catch (err) {
      pushMessage('ceo', `派发失败: ${formatBridgeError(err)}`);
      return false;
    }
  };

  const handleResolveApproval = (
    id: string,
    decision: string,
    resolutionPayload?: Record<string, unknown>,
  ) => {
    setResolvedApprovals((prev) => ({ ...prev, [id]: decision }));
    const targetItem = pendingItems?.find((item) => item.id === id);
    const resolution = {
      approved: resolutionPayload?.approved ?? true,
      verified: resolutionPayload?.verified ?? true,
      decision,
      kind: targetItem?.kind ?? 'approval',
      resolved_by: 'ceo_human',
      ...resolutionPayload,
    };

    void resolveAttentionItem(id, resolution)
      .then(refreshOperations)
      .catch((err) => {
        setResolvedApprovals((prev) => {
          const next = { ...prev };
          delete next[id];
          return next;
        });
        pushMessage('ceo', `处置审批 ${id} 失败: ${formatBridgeError(err)}`);
      });
  };

  const handleChangeRoute = async (
    roleId: string,
    poolId: string,
    explicitStudioId?: StudioId,
  ): Promise<void> => {
    if (!poolId) return;
    const existingRoute = explicitStudioId
      ? roleRoutes.find((r) => r.role_id === roleId && r.studio_id === explicitStudioId)
      : roleRoutes.find((r) => r.role_id === roleId);
    const studioId: StudioId =
      explicitStudioId ??
      existingRoute?.studio_id ??
      (roleId === 'video_director' || roleId === 'voice_actor' || roleId.startsWith('video')
        ? 'video'
        : 'code');
    const fallbackPoolIds = existingRoute?.fallback_pool_ids ?? [];

    const optimistic: RoleRoute = {
      role_id: roleId,
      studio_id: studioId,
      primary_pool_id: poolId,
      fallback_pool_ids: fallbackPoolIds,
    };
    setRoleRoutes((prev) => upsertRoleRoute(prev, optimistic));

    if (bridge.mode !== 'tauri') return;

    try {
      const saved = await setRoleRoute({
        role_id: roleId,
        studio_id: studioId,
        primary_pool_id: poolId,
        fallback_pool_ids: fallbackPoolIds,
      });
      const normalized: RoleRoute = {
        role_id: saved.role_id,
        studio_id: saved.studio_id,
        primary_pool_id: saved.primary_pool_id,
        fallback_pool_ids: saved.fallback_pool_ids,
      };
      setRoleRoutes((prev) => upsertRoleRoute(prev, normalized));
    } catch (err) {
      if (existingRoute) {
        setRoleRoutes((prev) => upsertRoleRoute(prev, existingRoute));
      }
      pushMessage('ceo', `更新角色路由 ${studioId}:${roleId} 失败: ${formatBridgeError(err)}`);
      throw err;
    }
  };

  const handleToggleEndpoint = (id: string) => {
    const target = endpoints.find((ep) => ep.id === id);
    if (!target) return;
    const nextEnabled = !target.enabled;

    setEndpoints((prev) =>
      prev.map((ep) => (ep.id === id ? { ...ep, enabled: nextEnabled } : ep)),
    );

    if (bridge.mode === 'tauri') {
      void togglePoolEndpoint(id, nextEnabled, () => ({ ...target, enabled: nextEnabled }))
        .then((saved) => {
          setEndpoints((prev) => prev.map((ep) => (ep.id === saved.id ? saved : ep)));
        })
        .catch((err) => {
          setEndpoints((prev) =>
            prev.map((ep) => (ep.id === id ? { ...ep, enabled: target.enabled } : ep)),
          );
          pushMessage('ceo', `切换端点 ${id} 状态失败: ${formatBridgeError(err)}`);
        });
    }
  };

  const handleSimulateCooldown = (id: string) => {
    if (bridge.mode === 'tauri') {
      pushMessage('ceo', '真实内核模式下不支持本地模拟限流切换');
      return;
    }
    setEndpoints((prev) =>
      prev.map((ep) => {
        if (ep.id !== id) return ep;
        const active = !!ep.cooldown_until_ms && ep.cooldown_until_ms > Date.now();
        return {
          ...ep,
          cooldown_until_ms: active ? null : Date.now() + 60_000,
          cooldown_reason: active ? null : '429 rate limit',
        };
      }),
    );
  };

  const handleChangeStrategy = (poolId: string, strategy: RoutingStrategy) => {
    const previous = poolStrategies[poolId];
    setPoolStrategies((prev) => ({ ...prev, [poolId]: strategy }));
    if (bridge.mode !== 'tauri') return;

    void setPoolStrategy(poolId, strategy)
      .then((saved) => {
        setPoolStrategies((prev) => ({ ...prev, ...saved }));
      })
      .catch((err) => {
        setPoolStrategies((prev) => {
          const next = { ...prev };
          if (previous) next[poolId] = previous;
          else delete next[poolId];
          return next;
        });
        pushMessage('ceo', `保存池策略 ${poolId} 失败: ${formatBridgeError(err)}`);
      });
  };

  const handleAddEndpoint = (
    baseUrl: string,
    modelName: string,
    options?: { protocol?: LlmProtocol; poolId?: string },
  ) => {
    const protocol = options?.protocol ?? 'openai_completions';
    const poolId = options?.poolId?.trim() || 'pool_api_sticky';
    const req: UpsertPoolEndpointRequest = {
      id: `ep_custom_${Date.now().toString().slice(-4)}`,
      pool_id: poolId,
      endpoint_kind: {
        kind: 'llm_api',
        protocol,
        base_url: baseUrl,
      },
      credential_ref: `keychain:meridian/${poolId}`,
      models: [modelName],
      weight: 80,
      max_concurrency: 4,
      enabled: true,
    };
    void upsertPoolEndpoint(req)
      .then((saved) => {
        setEndpoints((prev) => [...prev, saved]);
      })
      .catch((err) => {
        pushMessage('ceo', `添加端点失败: ${formatBridgeError(err)}`);
      });
  };

  const handleAddCliEndpoint = async (request: UpsertPoolEndpointRequest) => {
    try {
      const saved = await upsertPoolEndpoint(request);
      setEndpoints((prev) => {
        const exists = prev.some((ep) => ep.id === saved.id);
        return exists
          ? prev.map((ep) => (ep.id === saved.id ? saved : ep))
          : [...prev, saved];
      });
      setPoolStrategies((prev) =>
        prev[saved.pool_id] ? prev : { ...prev, [saved.pool_id]: 'sticky_priority' },
      );
    } catch (err) {
      pushMessage('ceo', `注册 CLI 驱动 ${request.pool_id} 失败: ${formatBridgeError(err)}`);
    }
  };

  return {
    pushMessage,
    handleCeoSend,
    handleCodeSend,
    handleVideoDirectorSend,
    handleForkThread,
    handleSwitchBranch,
    handleSteerTurn,
    handleCancelTurn,
    handleRegisterWorkspace,
    handleResolveApproval,
    handleChangeRoute,
    handleToggleEndpoint,
    handleSimulateCooldown,
    handleChangeStrategy,
    handleAddEndpoint,
    handleAddCliEndpoint,
  };
}
