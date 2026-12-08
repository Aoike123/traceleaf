import { useCallback, useEffect, useMemo, useRef, useState, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type {
  CanvasNode,
  CompositionDocument,
  CompositionLayer,
  VideoCanvasDocument,
  VideoFocusNodeKind,
  VideoFocusSelection,
  VideoNodeKind,
  VideoStudioPort,
  WorkspaceFileEntry,
  WorkspaceFsOp,
  WorkspaceScanResult,
} from '../../../contracts/video-studio.ts';
import { inferVideoNodeKind } from '../ports/videoStudioPort.ts';
import {
  buildWorkspaceCompHistoryKey,
  getCompositionHistoryCounts,
  pushCompositionHistory,
  redoCompositionHistory,
  undoCompositionHistory,
  type CompositionHistoryMap,
} from '../director/timelineHistory.ts';
import {
  normalizeLayerTimePatch,
  normalizeLayerTransformPatch,
} from '../director/timelinePreview.ts';
import {
  compositionSaveSlot,
  flushSave,
  isCasConflictError,
  queueSlotPendingWrite,
  stopSaveTimer,
  type DocumentSaveSlot,
  type WorkspaceSaves,
} from './workspaceSaveQueue.ts';

export function mapNodeKindToFocusKind(kind: VideoNodeKind): VideoFocusNodeKind {
  if (kind === 'composition') return 'composition';
  if (kind === 'voice') return 'voice';
  if (kind === 'md' || kind === 'text' || kind === 'subtitle') return 'script';
  if (kind === 'image' || kind === 'video' || kind === 'audio') return 'media';
  return 'ref';
}

export function canvasNodeToFocusSelection(node: CanvasNode): VideoFocusSelection {
  const params: Record<string, string> = { ...(node.meta ?? {}) };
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
      in: (layer.time.in ?? 0).toFixed(2),
      scaleX: (layer.transform?.scaleX ?? 1).toFixed(2),
      scaleY: (layer.transform?.scaleY ?? 1).toFixed(2),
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

export interface CasConflictInfo {
  target: 'canvas' | 'composition';
  path?: string;
  expectedHash?: string;
  draftVersion?: number;
  message: string;
  localSummary?: string;
  serverSummary?: string;
  comparing?: boolean;
  reloadError?: string;
}

export type CompositionLoadStatus = 'loading' | 'ready' | 'empty' | 'error';

export interface CompositionLoadState {
  status: CompositionLoadStatus;
  error?: string;
}

export interface UseDirectorBridgeSyncParams {
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  saves: WorkspaceSaves;
  mountedSavesRef: MutableRefObject<WorkspaceSaves | null>;
  scan: WorkspaceScanResult | null;
  setScan: Dispatch<SetStateAction<WorkspaceScanResult | null>>;
  canvas: VideoCanvasDocument | null;
  compositions: Record<string, CompositionDocument>;
  setCompositions: Dispatch<SetStateAction<Record<string, CompositionDocument>>>;
  setDirtyCompositions: Dispatch<SetStateAction<Record<string, boolean>>>;
  setCompositionNotice: Dispatch<SetStateAction<string | null>>;
  setCasConflict: Dispatch<SetStateAction<CasConflictInfo | null>>;
  commitCanvas: (
    updater: (prev: VideoCanvasDocument) => VideoCanvasDocument,
    options?: { recordUndo?: boolean; persist?: boolean },
  ) => void;
  focusedSelection: VideoFocusSelection | null;
  pendingInspectorPatch: Record<string, string> | null;
  onFocusSelection: (selection: VideoFocusSelection | null) => void;
  onClearPendingInspectorPatch: () => void;
  selectedLayerId?: string | null;
  onSelectLayer?: (layer: CompositionLayer | null, compDoc?: CompositionDocument) => void;
  showToast: (msg: string) => void;
}

export function useDirectorBridgeSync({
  port,
  ctx,
  saves,
  mountedSavesRef,
  scan,
  setScan,
  canvas,
  compositions,
  setCompositions,
  setDirtyCompositions,
  setCompositionNotice,
  setCasConflict,
  commitCanvas,
  focusedSelection,
  pendingInspectorPatch,
  onFocusSelection,
  onClearPendingInspectorPatch,
  selectedLayerId,
  onSelectLayer,
  showToast,
}: UseDirectorBridgeSyncParams) {
  const [compositionStates, setCompositionStates] = useState<Record<string, CompositionLoadState>>({});
  const [timelineHistoryMap, setTimelineHistoryMap] = useState<CompositionHistoryMap>({});
  const timelineHistoryRef = useRef(timelineHistoryMap);
  timelineHistoryRef.current = timelineHistoryMap;
  const compositionsRef = useRef(compositions);
  compositionsRef.current = compositions;
  const ctxRef = useRef(ctx);
  ctxRef.current = ctx;

  const setCompLoadState = useCallback(
    (path: string, next: CompositionLoadState) => {
      setCompositionStates((prev) => {
        const cur = prev[path];
        if (cur && cur.status === next.status && cur.error === next.error) {
          return prev;
        }
        return { ...prev, [path]: next };
      });
    },
    [],
  );

  const loadCompositionDoc = useCallback(
    async (path: string, force = false): Promise<CompositionDocument | null> => {
      const slot = compositionSaveSlot(saves, path);
      if (!force && slot.pending) {
        setCompLoadState(path, {
          status:
            slot.pending!.doc.layers.length === 0 && slot.pending!.doc.tracks.length === 0
              ? 'empty'
              : 'ready',
        });
        return slot.pending.doc;
      }
      const cached = compositionsRef.current[path];
      if (!force && cached) {
        setCompLoadState(path, {
          status: cached.layers.length === 0 && cached.tracks.length === 0 ? 'empty' : 'ready',
        });
        return cached;
      }
      const previousHash = slot.hash;
      setCompLoadState(path, { status: 'loading' });
      try {
        const res = await port.readComposition(ctxRef.current, path);
        if (mountedSavesRef.current !== saves) return null;
        if (!force && saves.compositions.get(path)?.pending) {
          const pendingDoc = saves.compositions.get(path)!.pending!.doc;
          setCompLoadState(path, {
            status: pendingDoc.layers.length === 0 && pendingDoc.tracks.length === 0 ? 'empty' : 'ready',
          });
          return pendingDoc;
        }
        if (!force && slot.hash !== previousHash) return null;
        slot.hash = res.hash;
        setCompositions((prev) => ({ ...prev, [path]: res.doc }));
        setCompLoadState(path, {
          status: res.doc.layers.length === 0 && res.doc.tracks.length === 0 ? 'empty' : 'ready',
        });
        return res.doc;
      } catch (err) {
        const errorMsg = err instanceof Error ? err.message : '读取合成文档失败';
        if (mountedSavesRef.current === saves) {
          setCompLoadState(path, { status: 'error', error: errorMsg });
        }
        showToast(errorMsg);
        return null;
      }
    },
    [mountedSavesRef, port, saves, setCompLoadState, setCompositions, showToast],
  );

  const flushCompositionSave = useCallback(
    async (path: string, slot: DocumentSaveSlot<CompositionDocument>) => {
      try {
        const message = await flushSave(slot);
        if (mountedSavesRef.current === saves) {
          setDirtyCompositions((prev) => ({ ...prev, [path]: Boolean(slot.pending) }));
          setCasConflict((prev) =>
            prev && prev.target === 'composition' && prev.path === path ? null : prev,
          );
          if (message) setCompositionNotice(message);
        }
      } catch (err) {
        if (mountedSavesRef.current === saves) {
          const message = err instanceof Error ? err.message : '保存合成修改失败';
          setCompositionNotice(message);
          if (isCasConflictError(err)) {
            setCasConflict({
              target: 'composition',
              path,
              message: `合成「${path}」版本冲突：${message}`,
            });
          }
          showToast(message);
        }
        throw err;
      }
    },
    [mountedSavesRef, saves, setCasConflict, setCompositionNotice, setDirtyCompositions, showToast],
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
      compositionsRef.current = { ...compositionsRef.current, [path]: doc };
      setCompositions((prev) => ({ ...prev, [path]: doc }));
      setDirtyCompositions((prev) => ({ ...prev, [path]: true }));
      setCompositionNotice(null);
      queueSlotPendingWrite(
        slot,
        doc,
        (hash) => port.saveComposition(ctxRef.current, path, doc, hash),
        path,
      );
      stopSaveTimer(slot);
      slot.timer = window.setTimeout(() => {
        void flushCompositionSave(path, slot).catch(() => {});
      }, 250);
    },
    [flushCompositionSave, port, saves, setCompositionNotice, setCompositions, setDirtyCompositions],
  );

  const mutateCompositionDoc = useCallback(
    (
      path: string,
      updater: (doc: CompositionDocument) => CompositionDocument,
      options?: { recordUndo?: boolean },
    ) => {
      const current = saves.compositions.get(path)?.pending?.doc ?? compositionsRef.current[path];
      if (!current) return;
      const next = updater(current);
      if (next === current) return;
      if (options?.recordUndo !== false) {
        const histKey = buildWorkspaceCompHistoryKey(ctxRef.current.workspace_id, path);
        setTimelineHistoryMap((prev) => pushCompositionHistory(prev, histKey, current, next));
      }
      void saveCompositionDoc(path, next);
    },
    [saves, saveCompositionDoc],
  );

  const getCompHistoryCounts = useCallback(
    (path: string) =>
      getCompositionHistoryCounts(
        timelineHistoryMap,
        buildWorkspaceCompHistoryKey(ctx.workspace_id, path),
      ),
    [ctx.workspace_id, timelineHistoryMap],
  );

  const undoCompositionDoc = useCallback(
    (path: string) => {
      const current = saves.compositions.get(path)?.pending?.doc ?? compositionsRef.current[path];
      if (!current) return;
      const histKey = buildWorkspaceCompHistoryKey(ctxRef.current.workspace_id, path);
      const res = undoCompositionHistory(timelineHistoryRef.current, histKey, current);
      if (!res.nextDoc) return;
      timelineHistoryRef.current = res.map;
      setTimelineHistoryMap(res.map);
      if (selectedLayerId) {
        const updatedLayer = res.nextDoc.layers.find((l) => l.id === selectedLayerId) ?? null;
        if (!updatedLayer) {
          onSelectLayer?.(null, res.nextDoc);
        } else if (focusedSelection?.kind === 'layer' && focusedSelection.id === selectedLayerId) {
          onFocusSelection(compositionLayerToFocusSelection(updatedLayer, res.nextDoc));
        }
      }
      void saveCompositionDoc(path, res.nextDoc);
    },
    [focusedSelection, onFocusSelection, onSelectLayer, saveCompositionDoc, saves, selectedLayerId],
  );

  const redoCompositionDoc = useCallback(
    (path: string) => {
      const current = saves.compositions.get(path)?.pending?.doc ?? compositionsRef.current[path];
      if (!current) return;
      const histKey = buildWorkspaceCompHistoryKey(ctxRef.current.workspace_id, path);
      const res = redoCompositionHistory(timelineHistoryRef.current, histKey, current);
      if (!res.nextDoc) return;
      timelineHistoryRef.current = res.map;
      setTimelineHistoryMap(res.map);
      if (selectedLayerId) {
        const updatedLayer = res.nextDoc.layers.find((l) => l.id === selectedLayerId) ?? null;
        if (!updatedLayer) {
          onSelectLayer?.(null, res.nextDoc);
        } else if (focusedSelection?.kind === 'layer' && focusedSelection.id === selectedLayerId) {
          onFocusSelection(compositionLayerToFocusSelection(updatedLayer, res.nextDoc));
        }
      }
      void saveCompositionDoc(path, res.nextDoc);
    },
    [focusedSelection, onFocusSelection, onSelectLayer, saveCompositionDoc, saves, selectedLayerId],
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
        const fromPath = (op.op === 'rename' ? op.path : op.from).replace(/\\/g, '/').replace(/^\/+/, '');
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
              return { ...n, asset: nextAsset, ...(op.op === 'rename' && n.asset === fromPath ? { label: op.name } : {}) };
            }),
          }),
          { recordUndo: false },
        );
      }
      return true;
    },
    [commitCanvas, ctx, port, setScan, showToast],
  );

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
        const nextNode: CanvasNode = { ...target, meta: updatedMeta };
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
      const compPath = canvas.rootComposition;
      const rootDoc = compositions[compPath];
      if (rootDoc) {
        const targetLayer = rootDoc.layers.find((l) => l.id === focusedSelection.id);
        if (targetLayer) {
          let updatedLayer: CompositionLayer | null = null;
          let updatedDoc: CompositionDocument | null = null;
          mutateCompositionDoc(compPath, (doc) => {
            const curLayer = doc.layers.find((l) => l.id === focusedSelection.id);
            if (!curLayer) return doc;
            const nextLayer: CompositionLayer = {
              ...curLayer,
              time: { ...curLayer.time },
              transform: { ...(curLayer.transform ?? {}) },
              audio: { ...(curLayer.audio ?? {}) },
            };
            const timePatch: { start?: number; duration?: number; in?: number } = {};
            const transformPatch: {
              x?: number;
              y?: number;
              w?: number;
              h?: number;
              scaleX?: number;
              scaleY?: number;
              rotation?: number;
              opacity?: number;
            } = {};
            for (const [k, v] of entries) {
              const num = Number(v);
              if (!Number.isFinite(num)) continue;
              if (k === 'start') timePatch.start = num;
              else if (k === 'duration') timePatch.duration = num;
              else if (k === 'in') timePatch.in = num;
              else if (k === 'opacity') transformPatch.opacity = num;
              else if (k === 'rotation') transformPatch.rotation = num;
              else if (k === 'volume') nextLayer.audio!.volume = Math.max(0, Math.min(2, num));
              else if (k === 'x') transformPatch.x = num;
              else if (k === 'y') transformPatch.y = num;
              else if (k === 'w') transformPatch.w = num;
              else if (k === 'h') transformPatch.h = num;
              else if (k === 'scaleX') transformPatch.scaleX = num;
              else if (k === 'scaleY') transformPatch.scaleY = num;
            }
            if (Object.keys(timePatch).length > 0) {
              nextLayer.time = {
                ...nextLayer.time,
                ...normalizeLayerTimePatch(nextLayer.time, timePatch),
              };
            }
            if (Object.keys(transformPatch).length > 0) {
              nextLayer.transform = normalizeLayerTransformPatch(
                nextLayer.transform,
                { width: doc.width, height: doc.height },
                transformPatch,
              );
            }
            updatedLayer = nextLayer;
            updatedDoc = {
              ...doc,
              layers: doc.layers.map((l) => (l.id === curLayer.id ? nextLayer : l)),
            };
            return updatedDoc;
          });
          if (updatedLayer && updatedDoc) {
            onFocusSelection(compositionLayerToFocusSelection(updatedLayer, updatedDoc));
          }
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
    mutateCompositionDoc,
    onFocusSelection,
    onClearPendingInspectorPatch,
  ]);

  const workspaceFiles = useMemo<WorkspaceFileEntry[]>(() => {
    const map = new Map<string, WorkspaceFileEntry>();
    for (const entry of scan?.entries ?? []) map.set(entry.path, entry);
    for (const rel of scan?.sample_files ?? []) {
      if (!map.has(rel)) {
        map.set(rel, { path: rel, name: rel.split('/').pop() ?? rel, dir: false, kind: inferVideoNodeKind(rel) });
      }
    }
    for (const node of canvas?.nodes ?? []) {
      if (node.asset && !map.has(node.asset)) {
        map.set(node.asset, { path: node.asset, name: node.asset.split('/').pop() ?? node.asset, dir: false, kind: node.kind });
      }
    }
    for (const comp of Object.values(compositions)) {
      for (const src of Object.values(comp.sources)) {
        if ('path' in src && src.path && !map.has(src.path)) {
          map.set(src.path, { path: src.path, name: src.path.split('/').pop() ?? src.path, dir: false, kind: inferVideoNodeKind(src.path) });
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
      if (node.freshness === 'stale' || link?.freshness === 'stale') {
        list.push({
          nodeId: node.id,
          label: node.label,
          asset: node.asset,
          reason: node.staleReason || link?.staleReasons?.[0] || '上游关联素材已更新，建议确认或重新核对成片',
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
      if (node.asset) counts.set(node.asset, (counts.get(node.asset) ?? 0) + 1);
    }
    return counts;
  }, [canvas]);

  return {
    compositionStates,
    loadCompositionDoc,
    saveCompositionDoc,
    mutateCompositionDoc,
    getCompHistoryCounts,
    undoCompositionDoc,
    redoCompositionDoc,
    flushPendingCompositionSaves,
    runFsOp,
    workspaceFiles,
    staleNodes,
    unresolvedCommentCount,
    usedAssetCounts,
  };
}
