import { useCallback, useMemo, useRef, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';
import type {
  CodeProjectGroup,
  ExecutionTrack,
  PlaybookLaunchRequest,
  PlaybookRun,
  PoolEndpoint,
  ProfileTierId,
  RoleRoute,
  StudioId,
  StudioSessionCtx,
  ThreadNode,
  ThreadRecord,
} from '../../contracts/os.ts';
import type { VideoFocusSelection } from '../../contracts/video-studio.ts';
import {
  formatBridgeError,
  getTelemetryOverview,
  launchPlaybookRun,
  setRunTier,
  type RuntimeBridgeInfo,
  type TelemetryOverview,
  type ThreadSummary,
  type WorkspaceSummary,
} from '../../lib/bridge.ts';
import type { ThreadTurnMessage } from '../../lib/telemetry-models.ts';
import {
  cancelStudioTurn,
  createStudioThread,
  fetchThreadHistory,
  forkThreadWithTree,
  historyViewToTurnMessages,
  resolveThreadLineage,
  sendStudioTurn,
  steerStudioTurn,
  switchThreadBranch,
} from '../../lib/thread-actions.ts';
import type { ComposerQueueItem } from '../../shell/Composer.tsx';
import type { AssistantMessage } from '../../shell/right-rail/formatters.ts';
import { createCodeStudioPort } from '../../studios/code/ports/codeStudioPort.ts';
import type { VideoWorkspaceContextValue } from '../contexts/VideoWorkspaceContext.tsx';
import { reconcileTurnAckMessages } from '../useTauriKernelSync.ts';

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

export function selectScopedThread<
  T extends Pick<ThreadSummary, 'id' | 'studio_id' | 'workspace_id' | 'archived' | 'isolation_ref'>,
>(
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
    if (params.strictWorkspace) return null;
  }

  return list.find(inScope) ?? null;
}

export interface UseThreadStreamingParams {
  bridge: RuntimeBridgeInfo;
  endpoints: PoolEndpoint[];
  roleRoutes: RoleRoute[];
  threads: ThreadRecord[];
  setThreads: Dispatch<SetStateAction<ThreadRecord[]>>;
  threadNodes: ThreadNode[];
  setThreadNodes: Dispatch<SetStateAction<ThreadNode[]>>;
  setBranchLeavesByThread: Dispatch<SetStateAction<Record<string, string[]>>>;
  setMessagesByThread: Dispatch<SetStateAction<Record<string, ThreadTurnMessage[]>>>;
  messagesByThreadRef: MutableRefObject<Record<string, ThreadTurnMessage[]>>;
  codeProjects: CodeProjectGroup[];
  tauriWorkspaces: WorkspaceSummary[];
  tauriThreadsRef: MutableRefObject<ThreadSummary[] | null>;
  activeThreadIdRef: MutableRefObject<string | null>;
  setActiveThreadId: Dispatch<SetStateAction<string | null>>;
  setTauriThreads: Dispatch<SetStateAction<ThreadSummary[] | null>>;
  setTauriTelemetry: Dispatch<SetStateAction<TelemetryOverview | null>>;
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
  pushMessage: (target: 'ceo' | 'code', text: string) => void;
}

export function useThreadStreaming({
  bridge,
  endpoints,
  roleRoutes,
  threads,
  setThreads,
  threadNodes,
  setThreadNodes,
  setBranchLeavesByThread,
  setMessagesByThread,
  messagesByThreadRef,
  codeProjects,
  tauriWorkspaces,
  tauriThreadsRef,
  activeThreadIdRef,
  setActiveThreadId,
  setTauriThreads,
  setTauriTelemetry,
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
  pushMessage,
}: UseThreadStreamingParams) {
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
      ) {
        return;
      }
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
      const parentLeaf = threads.find((t) => t.id === threadId)?.active_leaf_id ?? null;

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
          : `已带入${focusLabel ? `「${focusLabel}」` : '当前项目'}上下文（预览模式，连接桌面端内核后将驱动实时工具执行）。`;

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
        const ws =
          workspaceId === undefined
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
        setThreads((prev) => [{ ...createdSummary, studio_id: studioId, status: 'idle' }, ...prev]);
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

      pushMessage(target, `已派发至内核线程 ${res.thread_id} (Turn #${res.turn_seq}) · ${model} · ${text}`);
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
      setMessagesByThread((prev) => ({ ...prev, [forkedThread.id]: prefixMsgs }));

      if (bridge.mode === 'tauri') {
        setTauriThreads((prev) => [{ ...forkedThread, status: forkedThread.status }, ...(prev ?? [])]);
      }

      activeThreadIdRef.current = forkedThread.id;
      setActiveThreadId(forkedThread.id);
      if (bridge.mode === 'tauri') {
        void fetchThreadHistory(forkedThread.id)
          .then((view) => {
            const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
            setBranchLeavesByThread((prev) => ({ ...prev, [forkedThread.id]: branchLeaves }));
            if (nodes.length > 0) {
              setThreadNodes((prev) => [
                ...prev.filter((n) => n.thread_id !== forkedThread.id),
                ...nodes,
              ]);
            }
            if (activeMessages.length > 0) {
              setMessagesByThread((prev) => ({ ...prev, [forkedThread.id]: activeMessages }));
            }
          })
          .catch(() => {});
      }
      pushMessage(logTarget, `已分叉新对话分支「${forkedThread.title}」(${forkedThread.id})`);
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
          t.id === threadId ? { ...t, active_leaf_id: updated.active_leaf_id ?? leafNodeId } : t,
        ),
      );
      setTauriThreads((prev) =>
        prev
          ? prev.map((t) =>
              t.id === threadId ? { ...t, active_leaf_id: updated.active_leaf_id ?? leafNodeId } : t,
            )
          : prev,
      );
      if (bridge.mode === 'tauri') {
        const view = await fetchThreadHistory(threadId);
        const { nodes, activeMessages, branchLeaves } = historyViewToTurnMessages(view);
        setBranchLeavesByThread((prev) => ({ ...prev, [threadId]: branchLeaves }));
        setThreadNodes((prev) => [...prev.filter((n) => n.thread_id !== threadId), ...nodes]);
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
      pushMessage(logTarget, `已切换线程 ${threadId} 活跃分支`);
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
      pushMessage(logTarget, `已向线程 ${threadId} 发送实时引导: ${trimmed}`);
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
      setThreads((prev) => prev.map((t) => (t.id === threadId ? { ...t, status: 'idle' } : t)));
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
        ? resolveCodeWorkspaceId({ worktreeLabel, codeProjects, tauriWorkspaces })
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

  return {
    handleCeoSend,
    handleCodeSend,
    handleVideoDirectorSend,
    handleForkThread,
    handleSwitchBranch,
    handleSteerTurn,
    handleCancelTurn,
  };
}

export interface UseKernelRuntimeBindingsParams {
  bridge: RuntimeBridgeInfo;
  model: string;
  effort: string;
  worktree: string;
  lastStudio: StudioId;
  activeWorktreeIdRef: MutableRefObject<string | null>;
  activeThreadIdRef: MutableRefObject<string | null>;
  setActiveThreadId: Dispatch<SetStateAction<string | null>>;
  setThreads: Dispatch<SetStateAction<ThreadRecord[]>>;
  setTauriThreads: Dispatch<SetStateAction<ThreadSummary[] | null>>;
  setMessagesByThread: Dispatch<SetStateAction<Record<string, ThreadTurnMessage[]>>>;
  messagesByThread: Record<string, ThreadTurnMessage[]>;
  codeProjects: CodeProjectGroup[];
  tauriWorkspaces: WorkspaceSummary[];
  video: VideoWorkspaceContextValue;
  derived: {
    codeWorkspaceId?: string;
    activeCodeThread?: ThreadRecord | ThreadSummary | null;
    activeVideoProject: { workspaceId?: string; rootPath?: string };
    activeVideoThread?: ThreadRecord | ThreadSummary | null;
    currentRun?: PlaybookRun;
    currentStep?: { owner_role: string };
  };
  handleVideoDirectorSend: (
    text: string,
    workspaceId: string | undefined,
    focusLabel?: string,
    focusJson?: Record<string, unknown>,
    preferredThreadId?: string | null,
  ) => Promise<boolean>;
  handleResolveApproval: (id: string, decision: string, payload?: Record<string, unknown>) => void;
  pushMessage: (target: 'ceo' | 'code', text: string) => void;
  pendingItems: Array<{ id: string; studio_id: string; kind: string }> | undefined;
  setCodeRuns: Dispatch<SetStateAction<Record<string, PlaybookRun>>>;
  refreshOperations: () => void;
  setRefreshTick: Dispatch<SetStateAction<number>>;
  setTauriTelemetry: Dispatch<SetStateAction<TelemetryOverview | null>>;
  setQuotaCycles: (cycles: TelemetryOverview['quota_cycles']) => void;
}

export function useKernelRuntimeBindings({
  bridge,
  model,
  effort,
  worktree,
  lastStudio,
  activeWorktreeIdRef,
  activeThreadIdRef,
  setActiveThreadId,
  setThreads,
  setTauriThreads,
  setMessagesByThread,
  messagesByThread,
  codeProjects,
  tauriWorkspaces,
  video,
  derived,
  handleVideoDirectorSend,
  handleResolveApproval,
  pushMessage,
  pendingItems,
  setCodeRuns,
  refreshOperations,
  setRefreshTick,
  setTauriTelemetry,
  setQuotaCycles,
}: UseKernelRuntimeBindingsParams) {
  const modelRef = useRef(model);
  const effortRef = useRef(effort);
  modelRef.current = model;
  effortRef.current = effort;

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
          const reqWt = typeof ctx.focus_json?.worktree === 'string' && ctx.focus_json.worktree.trim() ? ctx.focus_json.worktree : null;
          const next: ThreadRecord = {
            id: threadId,
            workspace_id: ctx.workspace_id,
            studio_id: 'code',
            parent_thread_id: null,
            role_id: ctx.role_id,
            title: `Code · ${ctx.workspace_id}`,
            active_leaf_id: null,
            track: { track: 'native', pool_id: 'pool_api_sticky', model: modelRef.current, reasoning_effort: effortRef.current.toLowerCase() },
            ext_session_id: null,
            isolation_ref: reqWt ?? activeWorktreeIdRef.current,
            status: 'idle',
            archived: false,
            created_at_ms: now,
            updated_at_ms: now,
          };
          setThreads((prev) => (prev.some((t) => t.id === threadId) ? prev : [next, ...prev]));
          if (bridge.mode === 'tauri') {
            setTauriThreads((prev) => {
              const list = prev ?? [];
              return list.some((t) => t.id === threadId) ? list : [next, ...list];
            });
          }
          if (reqWt === null || activeWorktreeIdRef.current === reqWt) {
            activeThreadIdRef.current = threadId;
            setActiveThreadId(threadId);
          }
        },
      }),
    [activeThreadIdRef, activeWorktreeIdRef, bridge.kernelConnected, bridge.mode, setActiveThreadId, setTauriThreads, setThreads],
  );

  const launchCodeRun = useCallback(async (request: PlaybookLaunchRequest) => {
    const run = await launchPlaybookRun(request);
    setCodeRuns((prev) => ({ ...prev, [request.worktree_id]: run }));
    refreshOperations();
  }, [refreshOperations, setCodeRuns]);

  const changeRunTier = useCallback(async (tier: ProfileTierId | null) => {
    if (!derived.currentRun || !derived.currentStep) return;
    const updated = await setRunTier(derived.currentRun.id, derived.currentStep.owner_role, tier);
    if (lastStudio === 'code') setCodeRuns((prev) => ({ ...prev, [worktree]: updated }));
    refreshOperations();
  }, [derived.currentRun, derived.currentStep, lastStudio, refreshOperations, setCodeRuns, worktree]);

  const handleAssistantSend = useCallback(
    async (text: string, focusOverride?: VideoFocusSelection | null): Promise<boolean> => {
      const focus = focusOverride ?? video.videoFocusSelection;
      const sent = await handleVideoDirectorSend(
        text,
        derived.activeVideoProject.workspaceId,
        focus?.label,
        focus ? { kind: focus.kind, id: focus.id, label: focus.label, nodeKind: focus.nodeKind, params: focus.params } : undefined,
        derived.activeVideoThread?.id ?? null,
      );
      if (sent) video.setAssistantQueue((prev) => prev.filter((item) => item.text !== text));
      return sent;
    },
    [derived.activeVideoProject.workspaceId, derived.activeVideoThread?.id, handleVideoDirectorSend, video],
  );

  const approveVideoPhaseGate = useCallback(
    async (nextPhase: string) => {
      video.setVideoWorkflow((prev) =>
        prev ? { ...prev, active_phase: nextPhase, high_water_phase: nextPhase, steps: prev.steps.map((s) => (s.phase === prev.active_phase ? { ...s, status: 'done' } : s.phase === nextPhase ? { ...s, status: 'in_progress' } : s)) } : prev,
      );
      const pendingGate = (pendingItems ?? []).find((item) => item.studio_id === 'video' && item.kind === 'phase_gate');
      if (pendingGate) handleResolveApproval(pendingGate.id, '已批准进入下一阶段', { approved: true, decision: 'approve_phase_gate', to_phase: nextPhase });
      pushMessage('ceo', `视频流程已确认进入阶段：${nextPhase}`);
    },
    [handleResolveApproval, pendingItems, pushMessage, video],
  );

  const clearAssistantMessages = useCallback(() => {
    const vidThreadId = derived.activeVideoThread?.id;
    if (vidThreadId) setMessagesByThread((prev) => ({ ...prev, [vidThreadId]: [] }));
  }, [derived.activeVideoThread?.id, setMessagesByThread]);

  const refreshTelemetry = useCallback(() => {
    refreshOperations();
    setRefreshTick((n) => n + 1);
    if (bridge.mode === 'tauri') {
      void getTelemetryOverview(activeThreadIdRef.current).then((next) => {
        setTauriTelemetry(next);
        setQuotaCycles(next.quota_cycles);
      }).catch(() => {});
    }
  }, [activeThreadIdRef, bridge.mode, refreshOperations, setQuotaCycles, setRefreshTick, setTauriTelemetry]);

  const codeSessionCtx = useMemo<StudioSessionCtx>(() => {
    const grp = codeProjects.find((g) => g.worktrees.some((wt) => wt.id === worktree));
    const wt = grp?.worktrees.find((w) => w.id === worktree);
    return {
      studio_id: 'code',
      workspace_id: grp?.workspaceId ?? derived.codeWorkspaceId ?? '',
      root_path: wt?.rootPath ?? grp?.rootPath ?? tauriWorkspaces.find((w) => w.studio_id === 'code')?.root_path ?? '',
      thread_id: bridge.mode === 'tauri' ? (derived.activeCodeThread?.id ?? '') : worktree,
      role_id: derived.activeCodeThread?.role_id ?? 'rust_architect',
      focus_json: { worktree },
    };
  }, [bridge.mode, codeProjects, derived.activeCodeThread?.id, derived.activeCodeThread?.role_id, derived.codeWorkspaceId, tauriWorkspaces, worktree]);

  const videoSessionCtx = useMemo<StudioSessionCtx>(() => ({
    studio_id: 'video',
    workspace_id: derived.activeVideoProject.workspaceId ?? '',
    root_path: derived.activeVideoProject.rootPath ?? tauriWorkspaces.find((w) => w.id === derived.activeVideoProject.workspaceId)?.root_path ?? '',
    thread_id: derived.activeVideoThread?.id ?? '',
    role_id: derived.activeVideoThread?.role_id ?? 'video_director',
    focus_json: video.videoFocusSelection ? { kind: video.videoFocusSelection.kind, id: video.videoFocusSelection.id, label: video.videoFocusSelection.label } : null,
  }), [derived.activeVideoProject, derived.activeVideoThread?.id, derived.activeVideoThread?.role_id, tauriWorkspaces, video.videoFocusSelection]);

  const assistantMessages = useMemo<AssistantMessage[]>(() => {
    const id = derived.activeVideoThread?.id;
    return id ? (messagesByThread[id] ?? []).map(({ id: mid, nodeId, turnId, role, text, reasoningText, workedSteps, focusLabel, trackLabel, costUsd, tokensSummary, streaming, status }) => ({ id: mid, nodeId, turnId, role, text, reasoningText, workedSteps, focusLabel, trackLabel, costUsd, tokensSummary, streaming, status })) : [];
  }, [derived.activeVideoThread?.id, messagesByThread]);

  const codeMessages = useMemo<ThreadTurnMessage[]>(() => {
    const id = derived.activeCodeThread?.id;
    return id ? messagesByThread[id] ?? [] : [];
  }, [derived.activeCodeThread?.id, messagesByThread]);

  return {
    codePort,
    launchCodeRun,
    changeRunTier,
    handleAssistantSend,
    approveVideoPhaseGate,
    clearAssistantMessages,
    refreshTelemetry,
    codeSessionCtx,
    videoSessionCtx,
    assistantMessages,
    codeMessages,
  };
}
