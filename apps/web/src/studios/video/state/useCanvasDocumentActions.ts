import {
  useCallback,
  useEffect,
  useReducer,
  useRef,
  type Dispatch,
  type SetStateAction,
} from 'react';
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

export interface CanvasReducerState {
  doc: VideoCanvasDocument | null;
  undoStack: VideoCanvasDocument[];
  redoStack: VideoCanvasDocument[];
  persistSeq: number;
  persistDoc: VideoCanvasDocument | null;
}

export const INITIAL_CANVAS_STATE: CanvasReducerState = {
  doc: null,
  undoStack: [],
  redoStack: [],
  persistSeq: 0,
  persistDoc: null,
};

export type CanvasReducerAction =
  | { type: 'HYDRATE'; doc: VideoCanvasDocument | null }
  | { type: 'RESET_HISTORY' }
  | {
      type: 'COMMIT';
      updater: (prev: VideoCanvasDocument) => VideoCanvasDocument;
      recordUndo: boolean;
      persist: boolean;
    }
  | { type: 'UNDO' }
  | { type: 'REDO' };

export function canvasDocumentReducer(
  state: CanvasReducerState,
  action: CanvasReducerAction,
): CanvasReducerState {
  switch (action.type) {
    case 'HYDRATE':
      return {
        ...state,
        doc: action.doc,
      };
    case 'RESET_HISTORY':
      if (state.undoStack.length === 0 && state.redoStack.length === 0) return state;
      return {
        ...state,
        undoStack: [],
        redoStack: [],
      };
    case 'COMMIT': {
      if (!state.doc) return state;
      const next = action.updater(state.doc);
      if (next === state.doc) return state;
      return {
        doc: next,
        undoStack: action.recordUndo
          ? [...state.undoStack.slice(-(MAX_UNDO - 1)), state.doc]
          : state.undoStack,
        redoStack: action.recordUndo ? [] : state.redoStack,
        persistSeq: action.persist ? state.persistSeq + 1 : state.persistSeq,
        persistDoc: action.persist ? next : state.persistDoc,
      };
    }
    case 'UNDO': {
      if (state.undoStack.length === 0 || !state.doc) return state;
      const prevDoc = state.undoStack[state.undoStack.length - 1]!;
      return {
        doc: prevDoc,
        undoStack: state.undoStack.slice(0, -1),
        redoStack: [...state.redoStack, state.doc],
        persistSeq: state.persistSeq + 1,
        persistDoc: prevDoc,
      };
    }
    case 'REDO': {
      if (state.redoStack.length === 0 || !state.doc) return state;
      const nextDoc = state.redoStack[state.redoStack.length - 1]!;
      return {
        doc: nextDoc,
        undoStack: [...state.undoStack, state.doc],
        redoStack: state.redoStack.slice(0, -1),
        persistSeq: state.persistSeq + 1,
        persistDoc: nextDoc,
      };
    }
  }
}

export interface UseCanvasDocumentActionsParams {
  schedulePersistCanvas: (doc: VideoCanvasDocument) => void;
  selectedNodeIds: string[];
  setSelectedNodeIds: Dispatch<SetStateAction<string[]>>;
  setSelectedEdgeId: Dispatch<SetStateAction<string | null>>;
  onFocusSelection: (selection: VideoFocusSelection | null) => void;
  showToast: (msg: string) => void;
}

export function useCanvasDocumentActions({
  schedulePersistCanvas,
  selectedNodeIds,
  setSelectedNodeIds,
  setSelectedEdgeId,
  onFocusSelection,
  showToast,
}: UseCanvasDocumentActionsParams) {
  const [state, dispatch] = useReducer(canvasDocumentReducer, INITIAL_CANVAS_STATE);
  const countsRef = useRef({ undo: 0, redo: 0 });
  countsRef.current = { undo: state.undoStack.length, redo: state.redoStack.length };
  const lastScheduledSeqRef = useRef(0);

  useEffect(() => {
    if (state.persistSeq > lastScheduledSeqRef.current && state.persistDoc) {
      lastScheduledSeqRef.current = state.persistSeq;
      schedulePersistCanvas(state.persistDoc);
    }
  }, [state.persistSeq, state.persistDoc, schedulePersistCanvas]);

  const hydrateCanvas = useCallback((doc: VideoCanvasDocument | null) => {
    dispatch({ type: 'HYDRATE', doc });
  }, []);

  const resetHistory = useCallback(() => {
    dispatch({ type: 'RESET_HISTORY' });
  }, []);

  const commitCanvas = useCallback(
    (
      updater: (prev: VideoCanvasDocument) => VideoCanvasDocument,
      options: { recordUndo?: boolean; persist?: boolean } = {},
    ) => {
      const { recordUndo = true, persist = true } = options;
      dispatch({ type: 'COMMIT', updater, recordUndo, persist });
    },
    [],
  );

  const undo = useCallback(() => {
    if (countsRef.current.undo === 0) return false;
    dispatch({ type: 'UNDO' });
    showToast('已撤销上一步画布操作');
    return true;
  }, [showToast]);

  const redo = useCallback(() => {
    if (countsRef.current.redo === 0) return false;
    dispatch({ type: 'REDO' });
    showToast('已重做画布操作');
    return true;
  }, [showToast]);

  const updateViewport = useCallback(
    (vp: VideoCanvasViewport) => {
      commitCanvas((prev) => ({ ...prev, viewport: vp }), { recordUndo: false, persist: false });
    },
    [commitCanvas],
  );

  const moveNodes = useCallback(
    (positions: Record<string, { x: number; y: number }>, recordUndo = true) => {
      commitCanvas(
        (prev) => {
          let changed = false;
          const nextNodes = prev.nodes.map((n) => {
            const target = positions[n.id];
            if (!target || (n.x === target.x && n.y === target.y)) return n;
            changed = true;
            return { ...n, x: target.x, y: target.y };
          });
          return changed ? { ...prev, nodes: nextNodes } : prev;
        },
        { recordUndo, persist: true },
      );
    },
    [commitCanvas],
  );

  const resizeNode = useCallback(
    (id: string, rect: { x: number; y: number; w: number; h: number }, recordUndo = true) => {
      commitCanvas(
        (prev) => {
          let changed = false;
          const nextNodes = prev.nodes.map((n) => {
            if (n.id !== id) return n;
            if (n.x === rect.x && n.y === rect.y && n.w === rect.w && n.h === rect.h) return n;
            changed = true;
            return { ...n, ...rect };
          });
          return changed ? { ...prev, nodes: nextNodes } : prev;
        },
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
    canvas: state.doc,
    hydrateCanvas,
    undoCount: state.undoStack.length,
    redoCount: state.redoStack.length,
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
