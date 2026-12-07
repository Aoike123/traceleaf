/**
 * Native Video Studio Workspace Hook:
 * Manages canvas document, undo/redo history, CAS hashes, composition buffer,
 * stale lineage detection, and bidirectional `VideoFocusSelection` + `pendingInspectorPatch` sync.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type {
  CanvasComment,
  CanvasEdge,
  CanvasGroup,
  CanvasNode,
  CompositionDocument,
  CompositionLayer,
  EdgeKind,
  VideoCanvasDocument,
  VideoCanvasViewport,
  VideoFocusNodeKind,
  VideoFocusSelection,
  VideoNodeKind,
  VideoStudioPort,
  WorkspaceFileEntry,
  WorkspaceFsOp,
  WorkspaceScanResult,
} from '../../../contracts/video-studio.ts';
import { VIDEO_NODE_KIND_META } from '../../../lib/studio-options.ts';
import { inferVideoNodeKind } from '../ports/videoStudioPort.ts';

const MAX_UNDO = 40;

type SaveResult = { hash: string; persisted?: boolean; message?: string };

interface DocumentSaveSlot<Document> {
  hash?: string;
  pending?: { doc: Document; write: (expectedHash?: string) => Promise<SaveResult> };
  inFlight?: Promise<string | undefined>;
  timer?: number;
}

interface WorkspaceSaves {
  canvas: DocumentSaveSlot<VideoCanvasDocument>;
  compositions: Map<string, DocumentSaveSlot<CompositionDocument>>;
}

// A project can remount while its previous writes are still settling.
const workspaceSaves = new Map<string, WorkspaceSaves>();

function getWorkspaceSaves(key: string): WorkspaceSaves {
  const existing = workspaceSaves.get(key);
  if (existing) return existing;
  const saves = { canvas: {}, compositions: new Map() };
  workspaceSaves.set(key, saves);
  return saves;
}

function compositionSaveSlot(saves: WorkspaceSaves, path: string): DocumentSaveSlot<CompositionDocument> {
  const existing = saves.compositions.get(path);
  if (existing) return existing;
  const slot = {};
  saves.compositions.set(path, slot);
  return slot;
}

function stopSaveTimer<Document>(slot: DocumentSaveSlot<Document>) {
  if (slot.timer === undefined) return;
  window.clearTimeout(slot.timer);
  slot.timer = undefined;
}

function flushSave<Document>(slot: DocumentSaveSlot<Document>): Promise<string | undefined> {
  stopSaveTimer(slot);
  if (slot.inFlight) return slot.inFlight;

  slot.inFlight = Promise.resolve().then(async () => {
    let message: string | undefined;
    try {
      while (slot.pending) {
        const pending = slot.pending;
        const result = await pending.write(slot.hash);
        if (result.persisted === false) throw new Error(result.message || '修改尚未保存');
        if (result.hash) slot.hash = result.hash;
        if (slot.pending === pending) slot.pending = undefined;
        message = result.message;
      }
      stopSaveTimer(slot);
      return message;
    } finally {
      slot.inFlight = undefined;
    }
  });
  return slot.inFlight;
}

async function flushWorkspaceSaves(saves: WorkspaceSaves) {
  const results = await Promise.allSettled([
    flushSave(saves.canvas),
    ...Array.from(saves.compositions.values(), (slot) => flushSave(slot)),
  ]);
  const failure = results.find((result) => result.status === 'rejected');
  if (failure) throw failure.reason;
}

export function mapNodeKindToFocusKind(kind: VideoNodeKind): VideoFocusNodeKind {
  if (kind === 'composition') return 'composition';
  if (kind === 'voice') return 'voice';
  if (kind === 'md' || kind === 'text' || kind === 'subtitle') return 'script';
  if (kind === 'image' || kind === 'video' || kind === 'audio') return 'media';
  return 'ref';
}

export function canvasNodeToFocusSelection(node: CanvasNode): VideoFocusSelection {
  const params: Record<string, string> = {
    ...(node.meta ?? {}),
  };
  if (node.kind === 'composition') {
    params.resolution = params.resolution ?? '1920×1080';
    params.fps = params.fps ?? '30';
    params.duration = params.duration ?? `${node.durationSec ?? 60}s`;
    params.audio = params.audio ?? '48 kHz 立体声';
  } else if (node.kind === 'voice') {
    params.voiceTone = params.voiceTone ?? '沉稳纪录片男声';
    params.sampleRate = params.sampleRate ?? '48000 Hz';
    params.loudness = params.loudness ?? '-14 LUFS';
  } else if (node.kind === 'md' || node.kind === 'text' || node.kind === 'subtitle') {
    params.wordCount = String(node.wordCount ?? 0);
    params.speechRate = params.speechRate ?? '240 字/分';
  } else {
    params.aspect = params.aspect ?? '16:9';
    params.motion = params.motion ?? '平稳推进';
    params.refWeight = params.refWeight ?? (node.role === 'reference' ? '高' : '主素材');
  }
  return {
    kind: 'node',
    id: node.id,
    label: node.label,
    nodeKind: mapNodeKindToFocusKind(node.kind),
    summary: node.summary ?? node.asset,
    x: Math.round(node.x),
    y: Math.round(node.y),
    w: Math.round(node.w),
    h: Math.round(node.h),
    params,
  };
}

export function compositionLayerToFocusSelection(
  layer: CompositionLayer,
  doc: CompositionDocument,
): VideoFocusSelection {
  const src = layer.source ? doc.sources[layer.source] : undefined;
  const nodeKind: VideoFocusNodeKind =
    src?.kind === 'composition'
      ? 'composition'
      : src?.kind === 'voice'
        ? 'voice'
        : src?.kind === 'text' || src?.kind === 'subtitle'
          ? 'script'
          : 'media';

  return {
    kind: 'layer',
    id: layer.id,
    label: layer.name,
    nodeKind,
    summary: `${layer.time.start.toFixed(1)}s – ${(layer.time.start + layer.time.duration).toFixed(1)}s · 时长 ${layer.time.duration.toFixed(1)}s`,
    x: Math.round(layer.transform?.x ?? 0),
    y: Math.round(layer.transform?.y ?? 0),
    w: Math.round((layer.transform?.scaleX ?? 1) * doc.width),
    h: Math.round((layer.transform?.scaleY ?? 1) * doc.height),
    params: {
      start: layer.time.start.toFixed(2),
      duration: layer.time.duration.toFixed(2),
      opacity: String(layer.transform?.opacity ?? 1),
      rotation: String(layer.transform?.rotation ?? 0),
      volume: String(layer.audio?.volume ?? 1),
      fps: String(doc.fps),
      resolution: `${doc.width}×${doc.height}`,
    },
  };
}

export interface StaleNodeNotice {
  nodeId: string;
  label: string;
  asset: string;
  reason: string;
  sourceIds: string[];
}

export interface UseVideoWorkspaceOptions {
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  focusedSelection: VideoFocusSelection | null;
  pendingInspectorPatch: Record<string, string> | null;
  onFocusSelection: (selection: VideoFocusSelection | null) => void;
  onClearPendingInspectorPatch: () => void;
}

export function useVideoWorkspace({
  port,
  ctx,
  focusedSelection,
  pendingInspectorPatch,
  onFocusSelection,
  onClearPendingInspectorPatch,
}: UseVideoWorkspaceOptions) {
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [scan, setScan] = useState<WorkspaceScanResult | null>(null);
  const [canvas, setCanvas] = useState<VideoCanvasDocument | null>(null);
  const [compositions, setCompositions] = useState<Record<string, CompositionDocument>>({});
  const [dirtyCompositions, setDirtyCompositions] = useState<Record<string, boolean>>({});
  const [compositionNotice, setCompositionNotice] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);

  const [selectedNodeIds, setSelectedNodeIds] = useState<string[]>([]);
  const [selectedEdgeId, setSelectedEdgeId] = useState<string | null>(null);
  const [selectedLayerId, setSelectedLayerId] = useState<string | null>(null);

  const undoStackRef = useRef<VideoCanvasDocument[]>([]);
  const redoStackRef = useRef<VideoCanvasDocument[]>([]);
  const [undoCount, setUndoCount] = useState(0);
  const [redoCount, setRedoCount] = useState(0);
  const toastTimerRef = useRef<number | null>(null);
  const saveKey = JSON.stringify([port.mode, ctx.workspace_id, ctx.root_path]);
  const saves = useMemo(() => getWorkspaceSaves(saveKey), [saveKey]);
  const mountedSavesRef = useRef<WorkspaceSaves | null>(null);
  const loadSequenceRef = useRef(0);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current);
    }
    toastTimerRef.current = window.setTimeout(() => {
      setToast(null);
      toastTimerRef.current = null;
    }, 2600);
  }, []);

  const reloadWorkspace = useCallback(async () => {
    const sequence = ++loadSequenceRef.current;
    const isCurrent = () => mountedSavesRef.current === saves && loadSequenceRef.current === sequence;
    setLoading(true);
    setError('');
    try {
      // Read back after outstanding writes, restoring the local draft if a write failed.
      await flushWorkspaceSaves(saves).catch((err) => {
        if (isCurrent()) {
          const message = err instanceof Error ? err.message : String(err);
          setCompositionNotice(message);
          showToast(message);
        }
      });
      const [nextScan, nextCanvas] = await Promise.all([
        port.scanWorkspace(ctx),
        port.readCanvas(ctx),
      ]);
      if (!isCurrent()) return;
      const currentCanvas = saves.canvas.pending?.doc ?? nextCanvas;
      if (!saves.canvas.pending) saves.canvas.hash = undefined;
      setScan(nextScan);
      setCanvas(currentCanvas);
      undoStackRef.current = [];
      redoStackRef.current = [];
      setUndoCount(0);
      setRedoCount(0);

      if (currentCanvas.rootComposition) {
        const path = currentCanvas.rootComposition;
        const slot = compositionSaveSlot(saves, path);
        const compRes = await port
          .readComposition(ctx, path)
          .catch(() => null);
        if (!isCurrent()) return;
        if (compRes && !slot.pending) slot.hash = compRes.hash;
        const rootDoc = slot.pending?.doc ?? compRes?.doc;
        if (rootDoc) {
          setCompositions((prev) => ({ ...prev, [path]: rootDoc }));
        }
      }
      const pending = Array.from(saves.compositions).flatMap(([path, slot]) =>
        slot.pending ? [[path, slot.pending.doc] as const] : [],
      );
      setDirtyCompositions(Object.fromEntries(pending.map(([path]) => [path, true])));
      setCompositions((prev) => ({ ...prev, ...Object.fromEntries(pending) }));
    } catch (err) {
      if (isCurrent()) setError(err instanceof Error ? err.message : String(err));
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }, [port, ctx.workspace_id, ctx.root_path, saves, showToast]);

  useEffect(() => {
    mountedSavesRef.current = saves;
    setCompositions({});
    setDirtyCompositions({});
    setCompositionNotice(null);
    void reloadWorkspace();
    return () => {
      mountedSavesRef.current = null;
      if (toastTimerRef.current !== null) window.clearTimeout(toastTimerRef.current);
      void flushWorkspaceSaves(saves).catch((err) => {
        console.error(`工作区 ${ctx.workspace_id} 的修改尚未保存`, err);
      });
    };
  }, [reloadWorkspace, saves, ctx.workspace_id]);

  const schedulePersistCanvas = useCallback(
    (doc: VideoCanvasDocument) => {
      const slot = saves.canvas;
      slot.pending = { doc, write: (hash) => port.saveCanvas(ctx, doc, hash) };
      stopSaveTimer(slot);
      slot.timer = window.setTimeout(() => {
        void flushSave(slot).catch((err) => {
          if (mountedSavesRef.current === saves) {
            showToast(err instanceof Error ? err.message : '保存画布失败');
          }
        });
      }, 280);
    },
    [port, ctx, saves, showToast],
  );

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
    [schedulePersistCanvas],
  );

  const undo = useCallback(() => {
    const prevDoc = undoStackRef.current.pop();
    if (!prevDoc) return false;
    setCanvas((current) => {
      if (current) {
        redoStackRef.current.push(current);
      }
      schedulePersistCanvas(prevDoc);
      return prevDoc;
    });
    setUndoCount(undoStackRef.current.length);
    setRedoCount(redoStackRef.current.length);
    showToast('已撤销上一步画布操作');
    return true;
  }, [schedulePersistCanvas, showToast]);

  const redo = useCallback(() => {
    const nextDoc = redoStackRef.current.pop();
    if (!nextDoc) return false;
    setCanvas((current) => {
      if (current) {
        undoStackRef.current.push(current);
      }
      schedulePersistCanvas(nextDoc);
      return nextDoc;
    });
    setUndoCount(undoStackRef.current.length);
    setRedoCount(redoStackRef.current.length);
    showToast('已重做画布操作');
    return true;
  }, [schedulePersistCanvas, showToast]);

  const selectNodes = useCallback(
    (ids: string[]) => {
      setSelectedNodeIds(ids);
      setSelectedEdgeId(null);
      if (ids.length === 1 && canvas) {
        const node = canvas.nodes.find((n) => n.id === ids[0]);
        if (node) {
          onFocusSelection(canvasNodeToFocusSelection(node));
          return;
        }
      }
      if (ids.length === 0) {
        onFocusSelection(null);
      }
    },
    [canvas, onFocusSelection],
  );

  const selectLayer = useCallback(
    (layer: CompositionLayer | null, compDoc?: CompositionDocument) => {
      setSelectedLayerId(layer?.id ?? null);
      if (layer && compDoc) {
        onFocusSelection(compositionLayerToFocusSelection(layer, compDoc));
      } else if (!layer) {
        onFocusSelection(null);
      }
    },
    [onFocusSelection],
  );

  const updateViewport = useCallback(
    (vp: VideoCanvasViewport) => {
      commitCanvas(
        (prev) => ({ ...prev, viewport: vp }),
        { recordUndo: false, persist: false },
      );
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
      commitCanvas((prev) => ({
        ...prev,
        nodes: [...prev.nodes, newNode],
      }));
      setSelectedNodeIds([id]);
      onFocusSelection(canvasNodeToFocusSelection(newNode));
      showToast(`已将「${input.label}」放入画布`);
      return newNode;
    },
    [commitCanvas, onFocusSelection, showToast],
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
    [commitCanvas, onFocusSelection, selectedNodeIds, showToast],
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
    [commitCanvas],
  );

  const toggleGroupCollapse = useCallback(
    (groupId: string) => {
      commitCanvas((prev) => ({
        ...prev,
        groups: prev.groups.map((g) =>
          g.id === groupId ? { ...g, collapsed: !g.collapsed } : g,
        ),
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
        color: '#E59A38',
        state: 'idle',
      };
      commitCanvas((prev) => ({
        ...prev,
        groups: [...prev.groups, group],
        nodes: prev.nodes.map((n) =>
          selectedNodeIds.includes(n.id) ? { ...n, groupId: id } : n,
        ),
      }));
      showToast(`已创建分组「${label}」`);
    },
    [commitCanvas, selectedNodeIds, showToast],
  );

  const addComment = useCallback(
    (input: {
      targetId: string;
      text: string;
      timeSec?: number;
      x?: number;
      y?: number;
    }) => {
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
      commitCanvas((prev) => ({
        ...prev,
        comments: [...prev.comments, comment],
      }));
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
                  {
                    id: `cmr_${Date.now().toString(36)}`,
                    text: trimmed,
                    author: '导演',
                    at: new Date().toISOString(),
                  },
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
            ? {
                ...c,
                resolved: !c.resolved,
                resolvedAt: !c.resolved ? new Date().toISOString() : undefined,
              }
            : c,
        ),
      }));
    },
    [commitCanvas],
  );

  const loadCompositionDoc = useCallback(
    async (path: string, force = false): Promise<CompositionDocument | null> => {
      const slot = compositionSaveSlot(saves, path);
      if (slot.pending) return slot.pending.doc;
      if (!force && compositions[path]) return compositions[path];
      const previousHash = slot.hash;
      try {
        const res = await port.readComposition(ctx, path);
        if (mountedSavesRef.current !== saves) return null;
        const pending = saves.compositions.get(path)?.pending;
        if (pending) return pending.doc;
        if (slot.hash !== previousHash) return null;
        slot.hash = res.hash;
        setCompositions((prev) => ({ ...prev, [path]: res.doc }));
        return res.doc;
      } catch (err) {
        showToast(err instanceof Error ? err.message : '读取合成文档失败');
        return null;
      }
    },
    [compositions, ctx, port, saves, showToast],
  );

  const flushCompositionSave = useCallback(
    async (path: string, slot: DocumentSaveSlot<CompositionDocument>) => {
      try {
        const message = await flushSave(slot);
        if (mountedSavesRef.current === saves) {
          setDirtyCompositions((prev) => ({ ...prev, [path]: Boolean(slot.pending) }));
          if (message) setCompositionNotice(message);
        }
      } catch (err) {
        if (mountedSavesRef.current === saves) {
          const message = err instanceof Error ? err.message : '保存合成修改失败';
          setCompositionNotice(message);
          showToast(message);
        }
        throw err;
      }
    },
    [saves, showToast],
  );

  const flushPendingCompositionSaves = useCallback(async () => {
    let pending = Array.from(saves.compositions).filter(([, slot]) => slot.pending);
    while (pending.length > 0) {
      await Promise.all(pending.map(([path, slot]) => flushCompositionSave(path, slot)));
      pending = Array.from(saves.compositions).filter(([, slot]) => slot.pending);
    }
  }, [saves, flushCompositionSave]);

  const saveCompositionDoc = useCallback(
    async (path: string, doc: CompositionDocument) => {
      const slot = compositionSaveSlot(saves, path);
      setCompositions((prev) => ({ ...prev, [path]: doc }));
      setDirtyCompositions((prev) => ({ ...prev, [path]: true }));
      setCompositionNotice(null);
      slot.pending = { doc, write: (hash) => port.saveComposition(ctx, path, doc, hash) };
      stopSaveTimer(slot);
      slot.timer = window.setTimeout(() => {
        void flushCompositionSave(path, slot).catch(() => {});
      }, 250);
    },
    [ctx, flushCompositionSave, port, saves],
  );

  const resolveStaleNode = useCallback(
    (nodeId: string, action: 'keep_current' | 'waive') => {
      commitCanvas((prev) => {
        const nextNodes = prev.nodes.map((n) =>
          n.id === nodeId
            ? {
                ...n,
                freshness: 'fresh' as const,
                staleReason:
                  action === 'keep_current' ? '已确认保留当前版本' : '已人工忽略上游变更',
              }
            : n,
        );
        const nextSources = { ...prev.productSources };
        if (nextSources[nodeId]) {
          nextSources[nodeId] = {
            ...nextSources[nodeId],
            freshness: 'fresh',
            staleReasons: [],
          };
        }
        return { ...prev, nodes: nextNodes, productSources: nextSources };
      });
      showToast(action === 'keep_current' ? '已确认保留现版成品' : '已忽略过期提醒');
    },
    [commitCanvas, showToast],
  );

  const runFsOp = useCallback(
    async (op: WorkspaceFsOp) => {
      if (!port.capabilities.fsCrud || !port.mutateTree) {
        showToast('当前工作区暂不支持目录整理操作');
        return false;
      }
      await port.mutateTree(ctx, op);
      const nextScan = await port.scanWorkspace(ctx);
      setScan(nextScan);
      if (op.op === 'rename' || op.op === 'move') {
        const fromPath = (op.op === 'rename' ? op.path : op.from)
          .replace(/\\/g, '/')
          .replace(/^\/+/, '');
        const toPath =
          op.op === 'rename'
            ? `${fromPath.includes('/') ? `${fromPath.slice(0, fromPath.lastIndexOf('/'))}/` : ''}${op.name}`
            : op.to.replace(/\\/g, '/').replace(/^\/+/, '');
        const rewritePath = (p: string) => {
          const norm = p.replace(/\\/g, '/').replace(/^\/+/, '');
          if (norm === fromPath) return toPath;
          if (norm.startsWith(`${fromPath}/`)) return `${toPath}${norm.slice(fromPath.length)}`;
          return p;
        };
        commitCanvas(
          (prev) => ({
            ...prev,
            rootComposition: rewritePath(prev.rootComposition),
            nodes: prev.nodes.map((n) => {
              const nextAsset = rewritePath(n.asset);
              if (nextAsset === n.asset) return n;
              return {
                ...n,
                asset: nextAsset,
                ...(op.op === 'rename' && n.asset === fromPath ? { label: op.name } : {}),
              };
            }),
          }),
          { recordUndo: false },
        );
      }
      return true;
    },
    [commitCanvas, ctx, port, showToast],
  );

  /* Apply `pendingInspectorPatch` coming from `RightTelemetryRail` */
  useEffect(() => {
    if (!pendingInspectorPatch || !focusedSelection) return;
    const entries = Object.entries(pendingInspectorPatch);
    if (!entries.length) {
      onClearPendingInspectorPatch();
      return;
    }

    if (focusedSelection.kind === 'node' && canvas) {
      const target = canvas.nodes.find((n) => n.id === focusedSelection.id);
      if (target) {
        const updatedMeta = { ...(target.meta ?? {}) };
        let nextNode: CanvasNode = { ...target, meta: updatedMeta };
        for (const [k, v] of entries) {
          if (k === 'x' && Number.isFinite(Number(v))) nextNode.x = Number(v);
          else if (k === 'y' && Number.isFinite(Number(v))) nextNode.y = Number(v);
          else if (k === 'w' && Number.isFinite(Number(v))) nextNode.w = Math.max(120, Number(v));
          else if (k === 'h' && Number.isFinite(Number(v))) nextNode.h = Math.max(72, Number(v));
          else if (k === 'wordCount' && Number.isFinite(Number(v))) nextNode.wordCount = Number(v);
          else updatedMeta[k] = v;
        }
        commitCanvas((prev) => ({
          ...prev,
          nodes: prev.nodes.map((n) => (n.id === target.id ? nextNode : n)),
        }));
        onFocusSelection(canvasNodeToFocusSelection(nextNode));
      }
    } else if (focusedSelection.kind === 'layer' && canvas?.rootComposition) {
      const rootDoc = compositions[canvas.rootComposition];
      if (rootDoc) {
        const targetLayer = rootDoc.layers.find((l) => l.id === focusedSelection.id);
        if (targetLayer) {
          const nextLayer: CompositionLayer = {
            ...targetLayer,
            time: { ...targetLayer.time },
            transform: { ...(targetLayer.transform ?? {}) },
            audio: { ...(targetLayer.audio ?? {}) },
          };
          for (const [k, v] of entries) {
            const num = Number(v);
            if (!Number.isFinite(num)) continue;
            if (k === 'start') nextLayer.time.start = Math.max(0, num);
            else if (k === 'duration') nextLayer.time.duration = Math.max(0.2, num);
            else if (k === 'opacity') nextLayer.transform!.opacity = Math.max(0, Math.min(1, num));
            else if (k === 'rotation') nextLayer.transform!.rotation = num;
            else if (k === 'volume') nextLayer.audio!.volume = Math.max(0, Math.min(2, num));
            else if (k === 'x') nextLayer.transform!.x = num;
            else if (k === 'y') nextLayer.transform!.y = num;
          }
          const nextDoc: CompositionDocument = {
            ...rootDoc,
            layers: rootDoc.layers.map((l) => (l.id === targetLayer.id ? nextLayer : l)),
          };
          void saveCompositionDoc(canvas.rootComposition, nextDoc);
          onFocusSelection(compositionLayerToFocusSelection(nextLayer, nextDoc));
        }
      }
    }
    onClearPendingInspectorPatch();
  }, [
    pendingInspectorPatch,
    focusedSelection,
    canvas,
    compositions,
    commitCanvas,
    saveCompositionDoc,
    onFocusSelection,
    onClearPendingInspectorPatch,
  ]);

  /* Merged workspace files (scan + canvas node assets + composition sources) */
  const workspaceFiles = useMemo<WorkspaceFileEntry[]>(() => {
    const map = new Map<string, WorkspaceFileEntry>();
    for (const entry of scan?.entries ?? []) {
      map.set(entry.path, entry);
    }
    for (const rel of scan?.sample_files ?? []) {
      if (!map.has(rel)) {
        map.set(rel, {
          path: rel,
          name: rel.split('/').pop() ?? rel,
          dir: false,
          kind: inferVideoNodeKind(rel),
        });
      }
    }
    for (const node of canvas?.nodes ?? []) {
      if (node.asset && !map.has(node.asset)) {
        map.set(node.asset, {
          path: node.asset,
          name: node.asset.split('/').pop() ?? node.asset,
          dir: false,
          kind: node.kind,
        });
      }
    }
    for (const comp of Object.values(compositions)) {
      for (const src of Object.values(comp.sources)) {
        if ('path' in src && src.path && !map.has(src.path)) {
          map.set(src.path, {
            path: src.path,
            name: src.path.split('/').pop() ?? src.path,
            dir: false,
            kind: inferVideoNodeKind(src.path),
          });
        }
      }
    }
    return Array.from(map.values());
  }, [scan, canvas, compositions]);

  const staleNodes = useMemo<StaleNodeNotice[]>(() => {
    if (!canvas) return [];
    const list: StaleNodeNotice[] = [];
    for (const node of canvas.nodes) {
      const link = canvas.productSources[node.id];
      const isStale = node.freshness === 'stale' || link?.freshness === 'stale';
      if (isStale) {
        list.push({
          nodeId: node.id,
          label: node.label,
          asset: node.asset,
          reason:
            node.staleReason ||
            link?.staleReasons?.[0] ||
            '上游关联素材已更新，建议确认或重新核对成片',
          sourceIds: link?.sourceNodeIds ?? [],
        });
      }
    }
    return list;
  }, [canvas]);

  const unresolvedCommentCount = useMemo(
    () => (canvas?.comments ?? []).filter((c) => !c.resolved).length,
    [canvas],
  );

  const usedAssetCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const node of canvas?.nodes ?? []) {
      if (node.asset) {
        counts.set(node.asset, (counts.get(node.asset) ?? 0) + 1);
      }
    }
    return counts;
  }, [canvas]);

  return {
    loading,
    error,
    scan,
    canvas,
    compositions,
    dirtyCompositions,
    compositionNotice,
    toast,
    showToast,
    selectedNodeIds,
    selectedEdgeId,
    selectedLayerId,
    setSelectedEdgeId,
    setSelectedLayerId,
    undoCount,
    redoCount,
    undo,
    redo,
    reloadWorkspace,
    selectNodes,
    selectLayer,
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
    loadCompositionDoc,
    saveCompositionDoc,
    flushPendingCompositionSaves,
    resolveStaleNode,
    runFsOp,
    workspaceFiles,
    staleNodes,
    unresolvedCommentCount,
    usedAssetCounts,
  };
}
