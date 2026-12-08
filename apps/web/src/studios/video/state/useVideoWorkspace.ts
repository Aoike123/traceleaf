/**
 * Native Video Studio Workspace Hook:
 * Composes document save queues, pure-reducer canvas actions, scoped conflict recovery,
 * and Director bridge sync.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type {
  CompositionDocument,
  CompositionLayer,
  VideoCanvasDocument,
  VideoFocusSelection,
  VideoStudioPort,
  WorkspaceScanResult,
} from '../../../contracts/video-studio.ts';
import { useCanvasDocumentActions } from './useCanvasDocumentActions.ts';
import {
  canvasNodeToFocusSelection,
  compositionLayerToFocusSelection,
  mapNodeKindToFocusKind,
  useDirectorBridgeSync,
  type CasConflictInfo,
  type CompositionLoadState,
  type CompositionLoadStatus,
  type StaleNodeNotice,
} from './useDirectorBridgeSync.ts';
import {
  compositionSaveSlot,
  extractSaveConflictMeta,
  flushSave,
  flushWorkspaceSaves,
  getWorkspaceSaves,
  isCasConflictError,
  queueSlotPendingWrite,
  stopSaveTimer,
  type WorkspaceSaves,
} from './workspaceSaveQueue.ts';

export {
  canvasNodeToFocusSelection,
  compositionLayerToFocusSelection,
  mapNodeKindToFocusKind,
  type CasConflictInfo,
  type CompositionLoadState,
  type CompositionLoadStatus,
  type StaleNodeNotice,
};

export interface ScopedConflictReloadResult {
  canvas?: VideoCanvasDocument;
  composition?: { path: string; doc: CompositionDocument; hash: string };
  preservedNewerPending?: boolean;
}

/**
 * Pure scoped reload helper (`C-P0-04` + CAS concurrency merge):
 * snapshots pending draft version before awaiting disk read; if a newer edit
 * arrived while awaiting disk read, updates expectedHash and merges/preserves
 * the newer local pending edit instead of discarding it.
 */
export async function reloadSingleConflictedSlot(params: {
  conflict: Pick<CasConflictInfo, 'target' | 'path' | 'draftVersion'>;
  saves: WorkspaceSaves;
  port: Pick<VideoStudioPort, 'readCanvas' | 'readCanvasWithHash' | 'readComposition'>;
  ctx: StudioSessionCtx;
}): Promise<ScopedConflictReloadResult> {
  const { conflict, saves, port, ctx } = params;
  if (conflict.target === 'canvas') {
    const initialPending = saves.canvas.pending;
    const baselineVersion = conflict.draftVersion ?? initialPending?.version ?? 0;
    const next = port.readCanvasWithHash
      ? await port.readCanvasWithHash(ctx)
      : { doc: await port.readCanvas(ctx), hash: undefined };
    saves.canvas.hash = next.hash;
    const currentPending = saves.canvas.pending;
    if (
      currentPending &&
      (currentPending !== initialPending || (currentPending.version ?? 0) > baselineVersion)
    ) {
      currentPending.expectedHash = next.hash;
      return { canvas: currentPending.doc, preservedNewerPending: true };
    }
    stopSaveTimer(saves.canvas);
    saves.canvas.pending = undefined;
    return { canvas: next.doc };
  }
  const targetPath = conflict.path;
  if (!targetPath) return {};
  const slot = compositionSaveSlot(saves, targetPath);
  const initialPending = slot.pending;
  const baselineVersion = conflict.draftVersion ?? initialPending?.version ?? 0;
  const res = await port.readComposition(ctx, targetPath);
  slot.hash = res.hash;
  const currentPending = slot.pending;
  if (
    currentPending &&
    (currentPending !== initialPending || (currentPending.version ?? 0) > baselineVersion)
  ) {
    currentPending.expectedHash = res.hash;
    return {
      composition: { path: targetPath, doc: currentPending.doc, hash: res.hash },
      preservedNewerPending: true,
    };
  }
  stopSaveTimer(slot);
  slot.pending = undefined;
  return { composition: { path: targetPath, doc: res.doc, hash: res.hash } };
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
  const [casConflict, setCasConflict] = useState<CasConflictInfo | null>(null);
  const [scan, setScan] = useState<WorkspaceScanResult | null>(null);
  const [compositions, setCompositions] = useState<Record<string, CompositionDocument>>({});
  const [dirtyCompositions, setDirtyCompositions] = useState<Record<string, boolean>>({});
  const [compositionNotice, setCompositionNotice] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);

  const [selectedNodeIds, setSelectedNodeIds] = useState<string[]>([]);
  const [selectedEdgeId, setSelectedEdgeId] = useState<string | null>(null);
  const [selectedLayerId, setSelectedLayerId] = useState<string | null>(null);

  const ctxRef = useRef(ctx);
  ctxRef.current = ctx;
  const ctxKey = JSON.stringify([ctx.studio_id, ctx.workspace_id, ctx.root_path, ctx.thread_id, ctx.role_id]);

  const toastTimerRef = useRef<number | null>(null);
  const saveKey = JSON.stringify([port.mode, ctx.workspace_id, ctx.root_path]);
  const saves = useMemo(() => getWorkspaceSaves(saveKey), [saveKey]);
  const mountedSavesRef = useRef<WorkspaceSaves | null>(null);
  const loadSequenceRef = useRef(0);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    if (toastTimerRef.current !== null) window.clearTimeout(toastTimerRef.current);
    toastTimerRef.current = window.setTimeout(() => {
      setToast(null);
      toastTimerRef.current = null;
    }, 2600);
  }, []);

  const schedulePersistCanvas = useCallback(
    (doc: VideoCanvasDocument) => {
      const slot = saves.canvas;
      const draftVersion = queueSlotPendingWrite(
        slot,
        doc,
        (hash) => port.saveCanvas(ctxRef.current, doc, hash),
        'canvas.json',
      );
      stopSaveTimer(slot);
      slot.timer = window.setTimeout(() => {
        void flushSave(slot)
          .then(() => {
            if (mountedSavesRef.current === saves) {
              setCasConflict((prev) => (prev?.target === 'canvas' ? null : prev));
            }
          })
          .catch((err) => {
            if (mountedSavesRef.current === saves) {
              const message = err instanceof Error ? err.message : '保存画布失败';
              const meta = extractSaveConflictMeta(err);
              if (isCasConflictError(err)) {
                setCasConflict({
                  target: 'canvas',
                  path: meta?.docPath ?? 'canvas.json',
                  expectedHash: meta?.expectedHash ?? slot.hash,
                  draftVersion: meta?.draftVersion ?? draftVersion,
                  message: `画布版本冲突：${message}`,
                });
              }
              showToast(message);
            }
          });
      }, 280);
    },
    [port, saves, showToast],
  );

  const canvasActions = useCanvasDocumentActions({
    schedulePersistCanvas,
    selectedNodeIds,
    setSelectedNodeIds,
    setSelectedEdgeId,
    onFocusSelection,
    showToast,
  });
  const { canvas, hydrateCanvas, resetHistory, commitCanvas } = canvasActions;

  const reloadWorkspace = useCallback(async () => {
    const sequence = ++loadSequenceRef.current;
    const isCurrent = () => mountedSavesRef.current === saves && loadSequenceRef.current === sequence;
    setLoading(true);
    setError('');
    setCasConflict(null);
    try {
      await flushWorkspaceSaves(saves).catch((err) => {
        if (isCurrent()) {
          const message = err instanceof Error ? err.message : String(err);
          setCompositionNotice(message);
          if (isCasConflictError(err)) {
            const meta = extractSaveConflictMeta(err);
            const conflictedComp =
              meta?.docPath && meta.docPath !== 'canvas.json'
                ? [meta.docPath, saves.compositions.get(meta.docPath)] as const
                : Array.from(saves.compositions.entries()).find(([, s]) => s.pending);
            setCasConflict(
              conflictedComp
                ? {
                    target: 'composition',
                    path: conflictedComp[0],
                    expectedHash: meta?.expectedHash ?? conflictedComp[1]?.hash,
                    draftVersion: meta?.draftVersion,
                    message: `合成「${conflictedComp[0]}」版本冲突：${message}`,
                  }
                : {
                    target: 'canvas',
                    path: 'canvas.json',
                    expectedHash: meta?.expectedHash ?? saves.canvas.hash,
                    draftVersion: meta?.draftVersion,
                    message: `画布版本冲突：${message}`,
                  },
            );
          }
          showToast(message);
        }
      });
      const activeCtx = ctxRef.current;
      const [nextScan, canvasLoaded] = await Promise.all([
        port.scanWorkspace(activeCtx),
        port.readCanvasWithHash
          ? port.readCanvasWithHash(activeCtx)
          : port.readCanvas(activeCtx).then((doc) => ({ doc, hash: undefined })),
      ]);
      if (!isCurrent()) return;
      const currentCanvas = saves.canvas.pending?.doc ?? canvasLoaded.doc;
      if (!saves.canvas.pending) saves.canvas.hash = canvasLoaded.hash;
      setScan(nextScan);
      hydrateCanvas(currentCanvas);
      resetHistory();

      if (currentCanvas.rootComposition) {
        const path = currentCanvas.rootComposition;
        const slot = compositionSaveSlot(saves, path);
        const compRes = await port.readComposition(activeCtx, path).catch(() => null);
        if (!isCurrent()) return;
        if (compRes && !slot.pending) slot.hash = compRes.hash;
        const rootDoc = slot.pending?.doc ?? compRes?.doc;
        if (rootDoc) setCompositions((prev) => ({ ...prev, [path]: rootDoc }));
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
  }, [ctxKey, hydrateCanvas, port, resetHistory, saves, showToast]);

  const reloadConflictedDocument = useCallback(async () => {
    if (!casConflict) return;
    setCasConflict((prev) => (prev ? { ...prev, reloadError: undefined } : prev));
    try {
      const result = await reloadSingleConflictedSlot({
        conflict: casConflict,
        saves,
        port,
        ctx: ctxRef.current,
      });
      if (mountedSavesRef.current !== saves) return;
      if (result.canvas) {
        hydrateCanvas(result.canvas);
        if (!result.preservedNewerPending) {
          resetHistory();
        }
        showToast(
          result.preservedNewerPending
            ? '已刷新磁盘版本校验并保留加载期间的新增画布编辑'
            : '已重新加载画布最新版本，其余合成暂存未受影响',
        );
      } else if (result.composition) {
        const { path, doc } = result.composition;
        setCompositions((prev) => ({ ...prev, [path]: doc }));
        setDirtyCompositions((prev) => ({ ...prev, [path]: Boolean(result.preservedNewerPending) }));
        setCompositionNotice(
          result.preservedNewerPending
            ? `已同步「${path}」磁盘版本并保留并发修改`
            : `已加载「${path}」最新版本`,
        );
        showToast(
          result.preservedNewerPending
            ? `已同步「${path}」磁盘版本并保留并发修改`
            : `已加载「${path}」最新版本`,
        );
      }
      setCasConflict(null);
    } catch (err) {
      const msg = err instanceof Error ? err.message : '重新加载冲突文档失败';
      setCasConflict((prev) => (prev ? { ...prev, reloadError: msg } : prev));
      showToast(msg);
    }
  }, [casConflict, hydrateCanvas, port, resetHistory, saves, showToast]);

  const compareConflictedDocument = useCallback(async () => {
    if (!casConflict) return;
    setCasConflict((prev) => (prev ? { ...prev, comparing: true } : prev));
    try {
      if (casConflict.target === 'canvas') {
        const localDoc = saves.canvas.pending?.doc ?? canvas;
        const serverDoc = await port.readCanvas(ctxRef.current);
        const localSummary = localDoc
          ? `本地暂存：${localDoc.nodes.length} 节点 · ${localDoc.edges.length} 连线`
          : '本地暂存：空';
        const serverSummary = `磁盘最新：${serverDoc.nodes.length} 节点 · ${serverDoc.edges.length} 连线`;
        setCasConflict((prev) =>
          prev && prev.target === 'canvas'
            ? { ...prev, comparing: false, localSummary, serverSummary }
            : prev,
        );
      } else if (casConflict.path) {
        const path = casConflict.path;
        const localDoc = saves.compositions.get(path)?.pending?.doc ?? compositions[path];
        const serverRes = await port.readComposition(ctxRef.current, path);
        const localSummary = localDoc
          ? `本地暂存：${localDoc.layers.length} 图层 · ${localDoc.duration.toFixed(1)}s`
          : '本地暂存：空';
        const serverSummary = `磁盘最新：${serverRes.doc.layers.length} 图层 · ${serverRes.doc.duration.toFixed(1)}s`;
        setCasConflict((prev) =>
          prev && prev.target === 'composition' && prev.path === path
            ? { ...prev, comparing: false, localSummary, serverSummary }
            : prev,
        );
      }
    } catch (err) {
      setCasConflict((prev) => (prev ? { ...prev, comparing: false } : prev));
      showToast(err instanceof Error ? err.message : '对比最新版本失败');
    }
  }, [canvas, casConflict, compositions, port, saves, showToast]);

  const saveConflictedCopy = useCallback(async () => {
    if (!casConflict) return;
    const stamp = Date.now().toString(36);
    try {
      if (casConflict.target === 'composition' && casConflict.path) {
        const srcPath = casConflict.path;
        const localDoc = saves.compositions.get(srcPath)?.pending?.doc ?? compositions[srcPath];
        if (!localDoc) return;
        const base = srcPath.replace(/\.composition\.json$/i, '');
        const copyPath = `${base}.conflict-${stamp}.composition.json`;
        const copyDoc = {
          ...localDoc,
          id: `${localDoc.id}_copy_${stamp}`,
          name: `${localDoc.name}（冲突副本）`,
        };
        const res = await port.saveComposition(ctxRef.current, copyPath, copyDoc);
        if (res.persisted === false || !res.hash) {
          throw new Error(res.message || '冲突副本未能写入磁盘');
        }
        setCompositions((prev) => ({ ...prev, [copyPath]: copyDoc }));
        showToast(`已将本地编辑另存为副本：${copyPath}`);
      } else if (casConflict.target === 'canvas') {
        const localDoc = saves.canvas.pending?.doc ?? canvas;
        if (!localDoc) return;
        const copyPath = `canvas.conflict-${stamp}.json`;
        const res = await port.writeFile(ctxRef.current, {
          path: copyPath,
          text: JSON.stringify(localDoc, null, 2),
          create_if_missing: true,
        });
        if (!res?.hash) {
          throw new Error('冲突画布副本未能写入磁盘');
        }
        showToast(`已将本地画布另存为副本：${copyPath}`);
      }
      await reloadConflictedDocument();
    } catch (err) {
      showToast(err instanceof Error ? err.message : '另存冲突副本失败');
    }
  }, [canvas, casConflict, compositions, port, reloadConflictedDocument, saves, showToast]);

  const discardConflictedDocument = useCallback(async () => {
    if (!casConflict) return;
    if (casConflict.target === 'canvas') {
      stopSaveTimer(saves.canvas);
      saves.canvas.pending = undefined;
    } else if (casConflict.path) {
      const slot = saves.compositions.get(casConflict.path);
      if (slot) {
        stopSaveTimer(slot);
        slot.pending = undefined;
      }
    }
    await reloadConflictedDocument();
  }, [casConflict, reloadConflictedDocument, saves]);

  useEffect(() => {
    mountedSavesRef.current = saves;
    setCompositions({});
    setDirtyCompositions({});
    setCompositionNotice(null);
    setCasConflict(null);
    void reloadWorkspace();
    return () => {
      mountedSavesRef.current = null;
      if (toastTimerRef.current !== null) window.clearTimeout(toastTimerRef.current);
      void flushWorkspaceSaves(saves).catch((err) => {
        console.error(`工作区 ${ctx.workspace_id} 的修改尚未保存`, err);
      });
    };
  }, [reloadWorkspace, saves, ctx.workspace_id]);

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
      if (ids.length === 0) onFocusSelection(null);
    },
    [canvas, onFocusSelection],
  );

  const selectLayer = useCallback(
    (layer: CompositionLayer | null, compDoc?: CompositionDocument) => {
      setSelectedLayerId(layer?.id ?? null);
      if (layer && compDoc) onFocusSelection(compositionLayerToFocusSelection(layer, compDoc));
      else if (!layer) onFocusSelection(null);
    },
    [onFocusSelection],
  );

  const bridgeSync = useDirectorBridgeSync({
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
    onSelectLayer: selectLayer,
    showToast,
  });

  return {
    loading,
    error,
    casConflict,
    reloadConflictedDocument,
    compareConflictedDocument,
    saveConflictedCopy,
    discardConflictedDocument,
    scan,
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
    reloadWorkspace,
    selectNodes,
    selectLayer,
    ...canvasActions,
    ...bridgeSync,
  };
}
