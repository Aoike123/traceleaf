import { useCallback, useRef, useState, type Dispatch, type SetStateAction } from 'react';
import type {
  CanvasComment,
  CanvasEdge,
  CanvasGroup,
  CanvasNode,
  EdgeKind,
  VideoCanvasDocument,
  VideoCanvasViewport,
  VideoFocusSelection,
  VideoNodeKind,
} from '../../../contracts/video-studio.ts';
import { VIDEO_NODE_KIND_META } from '../../../lib/studio-options.ts';
import { inferVideoNodeKind } from '../ports/videoStudioPort.ts';
import { canvasNodeToFocusSelection } from './useDirectorBridgeSync.ts';

const MAX_UNDO = 40;

export interface UseCanvasDocumentActionsParams {
  setCanvas: Dispatch<SetStateAction<VideoCanvasDocument | null>>;
  schedulePersistCanvas: (doc: VideoCanvasDocument) => void;
  selectedNodeIds: string[];
  setSelectedNodeIds: Dispatch<SetStateAction<string[]>>;
  setSelectedEdgeId: Dispatch<SetStateAction<string | null>>;
  onFocusSelection: (selection: VideoFocusSelection | null) => void;
  showToast: (msg: string) => void;
}

export function useCanvasDocumentActions({
  setCanvas,
  schedulePersistCanvas,
  selectedNodeIds,
  setSelectedNodeIds,
  setSelectedEdgeId,
  onFocusSelection,
  showToast,
}: UseCanvasDocumentActionsParams) {
  const undoStackRef = useRef<VideoCanvasDocument[]>([]);
  const redoStackRef = useRef<VideoCanvasDocument[]>([]);
  const [undoCount, setUndoCount] = useState(0);
  const [redoCount, setRedoCount] = useState(0);

  const resetHistory = useCallback(() => {
    undoStackRef.current = [];
    redoStackRef.current = [];
    setUndoCount(0);
    setRedoCount(0);
  }, []);

  const commitCanvas = useCallback(
    (
      updater: (prev: VideoCanvasDocument) => VideoCanvasDocument,
      options: { recordUndo?: boolean; persist?: boolean } = {},
    ) => {
      const { recordUndo = true, persist = true } = options;
      setCanvas((prev) => {
        if (!prev) return prev;
        const next = updater(prev);
        if (next === prev) return prev;
        if (recordUndo) {
          undoStackRef.current = [...undoStackRef.current.slice(-(MAX_UNDO - 1)), prev];
          redoStackRef.current = [];
          setUndoCount(undoStackRef.current.length);
          setRedoCount(0);
        }
        if (persist) {
          schedulePersistCanvas(next);
        }
        return next;
      });
    },
    [schedulePersistCanvas, setCanvas],
  );

  const undo = useCallback(() => {
    const prevDoc = undoStackRef.current.pop();
    if (!prevDoc) return false;
    setCanvas((current) => {
      if (current) redoStackRef.current.push(current);
      schedulePersistCanvas(prevDoc);
      return prevDoc;
    });
    setUndoCount(undoStackRef.current.length);
    setRedoCount(redoStackRef.current.length);
    showToast('已撤销上一步画布操作');
    return true;
  }, [schedulePersistCanvas, setCanvas, showToast]);

  const redo = useCallback(() => {
    const nextDoc = redoStackRef.current.pop();
    if (!nextDoc) return false;
    setCanvas((current) => {
      if (current) undoStackRef.current.push(current);
      schedulePersistCanvas(nextDoc);
      return nextDoc;
    });
    setUndoCount(undoStackRef.current.length);
    setRedoCount(redoStackRef.current.length);
    showToast('已重做画布操作');
    return true;
  }, [schedulePersistCanvas, setCanvas, showToast]);

  const updateViewport = useCallback(
    (vp: VideoCanvasViewport) => {
      commitCanvas((prev) => ({ ...prev, viewport: vp }), { recordUndo: false, persist: false });
    },
    [commitCanvas],
  );

  const moveNodes = useCallback(
    (positions: Record<string, { x: number; y: number }>, recordUndo = true) => {
      commitCanvas(
        (prev) => ({
          ...prev,
          nodes: prev.nodes.map((n) =>
            positions[n.id] ? { ...n, x: positions[n.id].x, y: positions[n.id].y } : n,
          ),
        }),
        { recordUndo, persist: true },
      );
    },
    [commitCanvas],
  );

  const resizeNode = useCallback(
    (id: string, rect: { x: number; y: number; w: number; h: number }, recordUndo = true) => {
      commitCanvas(
        (prev) => ({
          ...prev,
          nodes: prev.nodes.map((n) => (n.id === id ? { ...n, ...rect } : n)),
        }),
        { recordUndo, persist: true },
      );
    },
    [commitCanvas],
  );

  const addNodeToCanvas = useCallback(
    (input: {
      asset: string;
      label: string;
      kind?: VideoNodeKind;
      x?: number;
      y?: number;
      summary?: string;
    }) => {
      const kind = input.kind ?? inferVideoNodeKind(input.asset);
      const meta = VIDEO_NODE_KIND_META[kind];
      const id = `n_${kind}_${Date.now().toString(36)}`;
      const newNode: CanvasNode = {
        id,
        kind,
        asset: input.asset,
        label: input.label,
        x: Math.round(input.x ?? 180 + Math.random() * 140),
        y: Math.round(input.y ?? 140 + Math.random() * 120),
        w: meta.defaultSize[0],
        h: meta.defaultSize[1],
        summary: input.summary ?? meta.label,
        role: kind === 'composition' ? 'product' : 'source',
        editable: meta.editable,
      };
      commitCanvas((prev) => ({ ...prev, nodes: [...prev.nodes, newNode] }));
      setSelectedNodeIds([id]);
      onFocusSelection(canvasNodeToFocusSelection(newNode));
      showToast(`已将「${input.label}」放入画布`);
      return newNode;
    },
    [commitCanvas, onFocusSelection, setSelectedNodeIds, showToast],
  );

  const deleteSelectedNodes = useCallback(
    (ids?: string[]) => {
      const targets = new Set(ids ?? selectedNodeIds);
      if (!targets.size) return;
      commitCanvas((prev) => ({
        ...prev,
        nodes: prev.nodes.filter((n) => !targets.has(n.id)),
        edges: prev.edges.filter((e) => !targets.has(e.from) && !targets.has(e.to)),
        groups: prev.groups.map((g) => ({
          ...g,
          members: g.members.filter((m) => !targets.has(m)),
        })),
      }));
      setSelectedNodeIds([]);
      onFocusSelection(null);
      showToast(`已从画布移除 ${targets.size} 个项目卡片`);
    },
    [commitCanvas, onFocusSelection, selectedNodeIds, setSelectedNodeIds, showToast],
  );

  const addEdge = useCallback(
    (from: string, to: string, kind: EdgeKind = 'derive', note?: string) => {
      if (from === to) return;
      commitCanvas((prev) => {
        if (prev.edges.some((e) => e.from === from && e.to === to && e.kind === kind)) {
          return prev;
        }
        const edge: CanvasEdge = {
          id: `e_${Date.now().toString(36)}`,
          from,
          to,
          kind,
          note,
          provenance: 'manual',
        };
        return { ...prev, edges: [...prev.edges, edge] };
      });
      showToast('已建立素材关联连线');
    },
    [commitCanvas, showToast],
  );

  const updateEdge = useCallback(
    (edgeId: string, patch: Partial<Pick<CanvasEdge, 'kind' | 'note'>>) => {
      commitCanvas((prev) => ({
        ...prev,
        edges: prev.edges.map((e) => (e.id === edgeId ? { ...e, ...patch } : e)),
      }));
    },
    [commitCanvas],
  );

  const removeEdge = useCallback(
    (edgeId: string) => {
      commitCanvas((prev) => ({
        ...prev,
        edges: prev.edges.filter((e) => e.id !== edgeId),
      }));
      setSelectedEdgeId(null);
    },
    [commitCanvas, setSelectedEdgeId],
  );

  const toggleGroupCollapse = useCallback(
    (groupId: string) => {
      commitCanvas((prev) => ({
        ...prev,
        groups: prev.groups.map((g) => (g.id === groupId ? { ...g, collapsed: !g.collapsed } : g)),
      }));
    },
    [commitCanvas],
  );

  const renameGroup = useCallback(
    (groupId: string, label: string) => {
      const trimmed = label.trim();
      if (!trimmed) return;
      commitCanvas((prev) => ({
        ...prev,
        groups: prev.groups.map((g) => (g.id === groupId ? { ...g, label: trimmed } : g)),
      }));
    },
    [commitCanvas],
  );

  const createGroupFromSelection = useCallback(
    (label = '新建镜头组') => {
      if (selectedNodeIds.length === 0) return;
      const id = `grp_${Date.now().toString(36)}`;
      const group: CanvasGroup = {
        id,
        label,
        members: [...selectedNodeIds],
        color: 'var(--accent)',
        state: 'idle',
      };
      commitCanvas((prev) => ({
        ...prev,
        groups: [...prev.groups, group],
        nodes: prev.nodes.map((n) => (selectedNodeIds.includes(n.id) ? { ...n, groupId: id } : n)),
      }));
      showToast(`已创建分组「${label}」`);
    },
    [commitCanvas, selectedNodeIds, showToast],
  );

  const addComment = useCallback(
    (input: { targetId: string; text: string; timeSec?: number; x?: number; y?: number }) => {
      const trimmed = input.text.trim();
      if (!trimmed) return;
      const comment: CanvasComment = {
        id: `cm_${Date.now().toString(36)}`,
        targets: [
          {
            id: input.targetId,
            anchor:
              input.timeSec !== undefined
                ? { kind: 'frame', timeSec: input.timeSec, x: input.x, y: input.y }
                : { kind: 'node', x: input.x, y: input.y },
          },
        ],
        text: trimmed,
        author: '导演',
        at: new Date().toISOString(),
        resolved: false,
        replies: [],
      };
      commitCanvas((prev) => ({ ...prev, comments: [...prev.comments, comment] }));
      showToast('已添加审片批注');
    },
    [commitCanvas, showToast],
  );

  const replyComment = useCallback(
    (commentId: string, text: string) => {
      const trimmed = text.trim();
      if (!trimmed) return;
      commitCanvas((prev) => ({
        ...prev,
        comments: prev.comments.map((c) =>
          c.id === commentId
            ? {
                ...c,
                replies: [
                  ...c.replies,
                  { id: `cmr_${Date.now().toString(36)}`, text: trimmed, author: '导演', at: new Date().toISOString() },
                ],
              }
            : c,
        ),
      }));
    },
    [commitCanvas],
  );

  const toggleResolveComment = useCallback(
    (commentId: string) => {
      commitCanvas((prev) => ({
        ...prev,
        comments: prev.comments.map((c) =>
          c.id === commentId
            ? { ...c, resolved: !c.resolved, resolvedAt: !c.resolved ? new Date().toISOString() : undefined }
            : c,
        ),
      }));
    },
    [commitCanvas],
  );

  const resolveStaleNode = useCallback(
    (nodeId: string, action: 'keep_current' | 'waive') => {
      commitCanvas((prev) => {
        const nextNodes = prev.nodes.map((n) =>
          n.id === nodeId
            ? { ...n, freshness: 'fresh' as const, staleReason: action === 'keep_current' ? '已确认保留当前版本' : '已人工忽略上游变更' }
            : n,
        );
        const nextSources = { ...prev.productSources };
        if (nextSources[nodeId]) {
          nextSources[nodeId] = { ...nextSources[nodeId], freshness: 'fresh', staleReasons: [] };
        }
        return { ...prev, nodes: nextNodes, productSources: nextSources };
      });
      showToast(action === 'keep_current' ? '已确认保留现版成品' : '已忽略过期提醒');
    },
    [commitCanvas, showToast],
  );

  return {
    undoCount,
    redoCount,
    resetHistory,
    commitCanvas,
    undo,
    redo,
    updateViewport,
    moveNodes,
    resizeNode,
    addNodeToCanvas,
    deleteSelectedNodes,
    addEdge,
    updateEdge,
    removeEdge,
    toggleGroupCollapse,
    renameGroup,
    createGroupFromSelection,
    addComment,
    replyComment,
    toggleResolveComment,
    resolveStaleNode,
  };
}
