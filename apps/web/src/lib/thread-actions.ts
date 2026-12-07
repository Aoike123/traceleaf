/**
 * Non-bridge pi thread lifecycle, tree-forking, branch-switching, turn steering,
 * turn cancellation, and history hydration helpers.
 */
import type { ThreadNode, ThreadRecord, WorkedStep } from '../contracts/os.ts';
import {
  cancelTurn,
  createThread,
  invokeKernel,
  listThreadNodes,
  registerWorkspace,
  sendTurn,
  steerTurn,
  switchBranch,
  type CreateThreadSpec,
  type SendTurnResult,
  type SteerMessage,
  type ThreadHandle,
  type ThreadHistoryView,
  type ThreadNodeView,
  type ThreadSummary,
  type TurnInput,
  type WorkspaceSummary,
} from './bridge.ts';
import type { ThreadTurnMessage } from './telemetry-models.ts';
import {
  forkNodesFrom,
  listBranchLeaves,
  traceNodeAncestry,
  type BranchLeafInfo,
} from './thread-tree.ts';

export interface ForkThreadResult {
  handle: ThreadHandle;
  forkedThread?: ThreadRecord;
  clonedNodes?: ThreadNode[];
}

export function forkThread(
  threadId: string,
  fromNodeId: string,
  title?: string,
  previewFallback?: () => ThreadHandle | Promise<ThreadHandle>,
): Promise<ThreadHandle> {
  const fallback =
    previewFallback ??
    (() => ({
      thread_id: `thr_fork_${Date.now().toString(36)}`,
      active_leaf_id: fromNodeId || null,
      track: {
        track: 'native' as const,
        pool_id: 'pool_api_sticky',
        model: 'gpt-5.4',
        reasoning_effort: 'high',
      },
    }));
  return invokeKernel<ThreadHandle>(
    'fork_thread',
    {
      threadId,
      fromNodeId,
      title: title?.trim() ? title.trim() : null,
    },
    fallback,
  );
}

export async function forkThreadWithTree(params: {
  sourceThread: ThreadRecord;
  allNodes: ThreadNode[];
  fromNodeId: string;
  title?: string;
  nowMs?: number;
}): Promise<ForkThreadResult> {
  const now = params.nowMs ?? Date.now();
  const localId = `thr_fork_${now.toString(36)}`;
  const { forkedThread, clonedNodes } = forkNodesFrom(
    params.sourceThread,
    params.allNodes,
    params.fromNodeId,
    localId,
    params.title,
    now,
  );

  const handle = await forkThread(
    params.sourceThread.id,
    params.fromNodeId,
    params.title,
    () => ({
      thread_id: forkedThread.id,
      active_leaf_id: forkedThread.active_leaf_id,
      track: forkedThread.track,
    }),
  );

  const resolvedId = handle.thread_id || forkedThread.id;
  if (resolvedId !== forkedThread.id) {
    const idMap = new Map<string, string>();
    const remapped = clonedNodes.map((node, index) => {
      const nextId = `${resolvedId}_n${index + 1}`;
      idMap.set(node.id, nextId);
      return {
        ...node,
        id: nextId,
        thread_id: resolvedId,
        parent_node_id: node.parent_node_id ? idMap.get(node.parent_node_id) ?? null : null,
      };
    });
    const lastId = remapped.at(-1)?.id ?? handle.active_leaf_id ?? null;
    return {
      handle,
      forkedThread: {
        ...forkedThread,
        id: resolvedId,
        active_leaf_id: handle.active_leaf_id ?? lastId,
        track: handle.track ?? forkedThread.track,
      },
      clonedNodes: remapped,
    };
  }

  return {
    handle,
    forkedThread,
    clonedNodes,
  };
}

export function createStudioThread(
  spec: CreateThreadSpec,
  previewFallback?: () => ThreadHandle | Promise<ThreadHandle>,
): Promise<ThreadHandle> {
  return createThread(spec, previewFallback);
}

export function sendStudioTurn(
  threadId: string,
  input: TurnInput,
  previewFallback?: () => SendTurnResult | Promise<SendTurnResult>,
): Promise<SendTurnResult> {
  return sendTurn(threadId, input, previewFallback);
}

export function fetchThreadHistory(
  threadId: string,
  previewFallback?: () => ThreadHistoryView | Promise<ThreadHistoryView>,
): Promise<ThreadHistoryView> {
  return listThreadNodes(threadId, previewFallback);
}

export function switchThreadBranch(
  threadId: string,
  leafNodeId: string,
  previewFallback?: () => ThreadSummary | Promise<ThreadSummary>,
): Promise<ThreadSummary> {
  return switchBranch(threadId, leafNodeId, previewFallback);
}

export function registerStudioWorkspace(
  studioId: string,
  rootPath: string,
  displayName?: string,
  previewFallback?: () => WorkspaceSummary | Promise<WorkspaceSummary>,
): Promise<WorkspaceSummary> {
  return registerWorkspace(studioId, rootPath, displayName, previewFallback);
}

export function steerStudioTurn(
  threadId: string,
  message: SteerMessage | string,
  previewFallback?: () => void | Promise<void>,
): Promise<void> {
  return steerTurn(threadId, message, previewFallback);
}

export function cancelStudioTurn(
  threadId: string,
  previewFallback?: () => void | Promise<void>,
): Promise<void> {
  return cancelTurn(threadId, previewFallback);
}

function asObject(v: unknown): Record<string, unknown> {
  return v && typeof v === 'object' ? (v as Record<string, unknown>) : {};
}

export function parseThreadNodeView(view: ThreadNodeView): {
  node: ThreadNode;
  turnMessage: ThreadTurnMessage;
} {
  let raw: Record<string, unknown> = {};
  try {
    raw = asObject(JSON.parse(view.payload_json));
  } catch {
    raw = { text: view.payload_json };
  }

  const rawRole = typeof raw.role === 'string' ? raw.role : 'assistant';
  const role: ThreadTurnMessage['role'] =
    rawRole === 'user' || rawRole === 'system_handoff' ? rawRole : 'assistant';

  const canonical = Array.isArray(raw.canonical_messages)
    ? (raw.canonical_messages as Array<Record<string, unknown>>)
    : [];

  let text = typeof raw.text === 'string' ? raw.text : '';
  if (!text && canonical.length > 0) {
    text = canonical
      .map((msg) => (typeof msg.text === 'string' ? msg.text : ''))
      .filter(Boolean)
      .join('\n');
  }

  let reasoningText =
    typeof raw.reasoning === 'string'
      ? raw.reasoning
      : typeof raw.reasoning_text === 'string'
        ? raw.reasoning_text
        : undefined;

  const workedSteps: WorkedStep[] = Array.isArray(raw.worked_steps)
    ? (raw.worked_steps as WorkedStep[])
    : [];

  if (workedSteps.length === 0 && canonical.length > 0) {
    const toolResultById = new Map<string, { ok: boolean; content: string }>();
    for (const msg of canonical) {
      if (typeof msg.call_id === 'string') {
        toolResultById.set(msg.call_id, {
          ok: msg.ok !== false,
          content: typeof msg.content === 'string' ? msg.content : '',
        });
      }
      if (!reasoningText && typeof msg.reasoning === 'string' && msg.reasoning) {
        reasoningText = msg.reasoning;
      }
    }
    for (const msg of canonical) {
      const calls = Array.isArray(msg.calls) ? (msg.calls as Array<Record<string, unknown>>) : [];
      for (const call of calls) {
        const callId = typeof call.id === 'string' ? call.id : `${view.id}_c_${workedSteps.length}`;
        const name = typeof call.name === 'string' ? call.name : 'tool_call';
        const result = toolResultById.get(callId);
        workedSteps.push({
          id: callId,
          kind: 'tool_call',
          title: name,
          detail: result?.content ? result.content.slice(0, 120) : '',
          ok: result?.ok,
        });
      }
    }
  }

  const focusObj = asObject(raw.focus_json);
  const focusLabel =
    typeof raw.focus_label === 'string'
      ? raw.focus_label
      : typeof focusObj.label === 'string'
        ? focusObj.label
        : undefined;
  const trackLabel = typeof raw.track_label === 'string' ? raw.track_label : undefined;
  const costUsd = typeof raw.cost_usd === 'number' ? raw.cost_usd : undefined;
  const tokensSummary =
    typeof raw.tokens_summary === 'string' ? raw.tokens_summary : undefined;
  const turnId = typeof raw.turn_id === 'string' ? raw.turn_id : undefined;

  const kind: ThreadNode['kind'] =
    view.kind === 'handoff' || view.kind === 'gate' ? view.kind : 'message';

  const node: ThreadNode = {
    id: view.id,
    thread_id: view.thread_id,
    parent_node_id: view.parent_node_id,
    turn_seq: view.turn_seq,
    kind,
    payload: {
      role,
      text,
      worked_steps: workedSteps.length > 0 ? workedSteps : undefined,
      focus_label: focusLabel,
      track_label: trackLabel,
      cost_usd: costUsd,
      tokens_summary: tokensSummary,
    },
    created_at_ms: view.created_at_ms,
  };

  const rawStatus = typeof raw.status === 'string' ? raw.status : 'completed';
  const status: ThreadTurnMessage['status'] =
    rawStatus === 'cancelled' || rawStatus === 'failed' || rawStatus === 'interrupted'
      ? rawStatus
      : 'completed';

  const turnMessage: ThreadTurnMessage = {
    id: view.id,
    threadId: view.thread_id,
    turnId,
    nodeId: view.id,
    role,
    text,
    reasoningText,
    workedSteps,
    focusLabel,
    trackLabel,
    costUsd,
    tokensSummary,
    streaming: false,
    status,
    createdAtMs: view.created_at_ms,
  };

  return { node, turnMessage };
}

export function historyViewToTurnMessages(view: ThreadHistoryView): {
  nodes: ThreadNode[];
  activeMessages: ThreadTurnMessage[];
  branchLeaves: string[];
} {
  const parsed = view.nodes.map(parseThreadNodeView);
  const allNodes = parsed.map((p) => p.node);
  const msgById = new Map(parsed.map((p) => [p.node.id, p.turnMessage]));

  const leafId = view.thread.active_leaf_id ?? view.branch_leaves[0] ?? null;
  const ancestry = leafId ? traceNodeAncestry(allNodes, leafId) : allNodes;
  const activeMessages = ancestry
    .map((n) => msgById.get(n.id))
    .filter((m): m is ThreadTurnMessage => Boolean(m));

  return {
    nodes: allNodes,
    activeMessages,
    branchLeaves: view.branch_leaves,
  };
}

export function resolveThreadLineage(nodes: ThreadNode[], leafId: string | null): ThreadNode[] {
  return traceNodeAncestry(nodes, leafId);
}

export function getThreadBranchLeaves(nodes: ThreadNode[]): BranchLeafInfo[] {
  return listBranchLeaves(nodes);
}

export type { BranchLeafInfo };
