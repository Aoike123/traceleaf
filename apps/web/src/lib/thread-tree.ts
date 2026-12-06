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

export function listBranchLeaves(nodes: ThreadNode[]): BranchLeafInfo[] {
  const parents = new Set<string>();
  for (const n of nodes) {
    if (n.parent_node_id) {
      parents.add(n.parent_node_id);
    }
  }
  return nodes
    .filter((n) => !parents.has(n.id))
    .map((leafNode) => ({
      leafNode,
      depth: traceNodeAncestry(nodes, leafNode.id).length,
    }))
    .sort((a, b) => b.leafNode.created_at_ms - a.leafNode.created_at_ms);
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
