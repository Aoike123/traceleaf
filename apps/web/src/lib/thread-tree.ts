/**
 * Thread tree utilities for pi-style branching conversations.
 * All traversals run in O(n) using Map/Set indexing and cycle guards.
 */
import type { ThreadNode, ThreadRecord } from '../contracts/os.ts';

/**
 * Walks parent pointers from `leafId` up to the root, guarding against cycles.
 */
export function traceNodeAncestry(nodes: ThreadNode[], leafId: string | null): ThreadNode[] {
  if (!leafId) return [];
  const byId = new Map<string, ThreadNode>(nodes.map((n) => [n.id, n]));
  const chain: ThreadNode[] = [];
  const visited = new Set<string>();
  let cursor: string | null = leafId;

  while (cursor && !visited.has(cursor)) {
    visited.add(cursor);
    const node = byId.get(cursor);
    if (!node) break;
    chain.push(node);
    cursor = node.parent_node_id;
  }

  chain.reverse();
  return chain;
}

export interface BranchLeafInfo {
  leafNode: ThreadNode;
  depth: number;
}

/**
 * Lists all leaf nodes sorted newest-first, computing branch depth in O(n)
 * via a single node index and memoized parent depth lookup.
 */
export function listBranchLeaves(nodes: ThreadNode[]): BranchLeafInfo[] {
  const byId = new Map<string, ThreadNode>();
  const parents = new Set<string>();
  for (const n of nodes) {
    byId.set(n.id, n);
    if (n.parent_node_id) {
      parents.add(n.parent_node_id);
    }
  }

  const depthMemo = new Map<string, number>();
  const getDepth = (id: string): number => {
    const cached = depthMemo.get(id);
    if (cached !== undefined) return cached;

    const path: string[] = [];
    const visiting = new Set<string>();
    let cursor: string | null = id;
    let baseDepth = 0;

    while (cursor && !visiting.has(cursor)) {
      const memoized = depthMemo.get(cursor);
      if (memoized !== undefined) {
        baseDepth = memoized;
        break;
      }
      const node = byId.get(cursor);
      if (!node) break;
      visiting.add(cursor);
      path.push(cursor);
      cursor = node.parent_node_id;
    }

    let depth = baseDepth;
    for (let i = path.length - 1; i >= 0; i -= 1) {
      depth += 1;
      depthMemo.set(path[i]!, depth);
    }
    return depthMemo.get(id) ?? 0;
  };

  const leaves: BranchLeafInfo[] = [];
  for (const n of nodes) {
    if (!parents.has(n.id)) {
      leaves.push({ leafNode: n, depth: getDepth(n.id) });
    }
  }
  return leaves.sort((a, b) => b.leafNode.created_at_ms - a.leafNode.created_at_ms);
}

/**
 * Forks a thread from `fromNodeId`, cloning the shared prefix lineage into `newThreadId`
 * without mutating the source thread's nodes.
 */
export function forkNodesFrom(
  sourceThread: ThreadRecord,
  allNodes: ThreadNode[],
  fromNodeId: string,
  newThreadId: string,
  title: string | undefined,
  nowMs: number,
): { forkedThread: ThreadRecord; clonedNodes: ThreadNode[] } {
  const sourceNodes = allNodes.filter((n) => n.thread_id === sourceThread.id);
  const prefix = traceNodeAncestry(sourceNodes, fromNodeId);

  const idMap = new Map<string, string>();
  const clonedNodes: ThreadNode[] = prefix.map((orig, index) => {
    const newId = `${newThreadId}_n${index + 1}`;
    idMap.set(orig.id, newId);
    return {
      ...orig,
      id: newId,
      thread_id: newThreadId,
      parent_node_id: orig.parent_node_id ? idMap.get(orig.parent_node_id) ?? null : null,
    };
  });

  const lastNode = clonedNodes.at(-1);
  const forkedThread: ThreadRecord = {
    ...sourceThread,
    id: newThreadId,
    parent_thread_id: sourceThread.id,
    title: title?.trim() || `${sourceThread.title} (Fork)`,
    active_leaf_id: lastNode ? lastNode.id : null,
    status: 'idle',
    created_at_ms: nowMs,
    updated_at_ms: nowMs,
  };

  return { forkedThread, clonedNodes };
}
