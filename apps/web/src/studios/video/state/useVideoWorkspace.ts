/**
 * Native Video Studio Workspace Hook:
 * Composes document save queues, canvas undo/redo/graph mutations, and Director bridge sync.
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
  type StaleNodeNotice,
} from './useDirectorBridgeSync.ts';
import {
  compositionSaveSlot,
  flushSave,
  flushWorkspaceSaves,
  getWorkspaceSaves,
  isCasConflictError,
  stopSaveTimer,
  type WorkspaceSaves,
} from './workspaceSaveQueue.ts';

export {
  canvasNodeToFocusSelection,
  compositionLayerToFocusSelection,
  mapNodeKindToFocusKind,
  type StaleNodeNotice,
};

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
  const [casConflict, setCasConflict] = useState<string | null>(null);
  const [scan, setScan] = useState<WorkspaceScanResult | null>(null);
  const [canvas, setCanvas] = useState<VideoCanvasDocument | null>(null);
  const [compositions, setCompositions] = useState<Record<string, CompositionDocument>>({});
  const [dirtyCompositions, setDirtyCompositions] = useState<Record<string, boolean>>({});
  const [compositionNotice, setCompositionNotice] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);

  const [selectedNodeIds, setSelectedNodeIds] = useState<string[]>([]);
  const [selectedEdgeId, setSelectedEdgeId] = useState<string | null>(null);
  const [selectedLayerId, setSelectedLayerId] = useState<string | null>(null);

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
      slot.pending = { doc, write: (hash) => port.saveCanvas(ctx, doc, hash) };
      stopSaveTimer(slot);
      slot.timer = window.setTimeout(() => {
        void flushSave(slot)
          .then(() => {
            if (mountedSavesRef.current === saves) setCasConflict(null);
          })
          .catch((err) => {
            if (mountedSavesRef.current === saves) {
              const message = err instanceof Error ? err.message : '保存画布失败';
              if (isCasConflictError(err)) setCasConflict(`画布版本冲突：${message}`);
              showToast(message);
            }
          });
      }, 280);
    },
    [port, ctx, saves, showToast],
  );

  const canvasActions = useCanvasDocumentActions({
    setCanvas,
    schedulePersistCanvas,
    selectedNodeIds,
    setSelectedNodeIds,
    setSelectedEdgeId,
    onFocusSelection,
    showToast,
  });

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
          if (isCasConflictError(err)) setCasConflict(message);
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
      canvasActions.resetHistory();

      if (currentCanvas.rootComposition) {
        const path = currentCanvas.rootComposition;
        const slot = compositionSaveSlot(saves, path);
        const compRes = await port.readComposition(ctx, path).catch(() => null);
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
  }, [port, ctx.workspace_id, ctx.root_path, saves, showToast, canvasActions.resetHistory]);

  const discardPendingAndReload = useCallback(async () => {
    saves.canvas.pending = undefined;
    for (const slot of saves.compositions.values()) slot.pending = undefined;
    setCasConflict(null);
    await reloadWorkspace();
  }, [reloadWorkspace, saves]);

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
    commitCanvas: canvasActions.commitCanvas,
    focusedSelection,
    pendingInspectorPatch,
    onFocusSelection,
    onClearPendingInspectorPatch,
    showToast,
  });

  return {
    loading,
    error,
    casConflict,
    discardPendingAndReload,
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
    reloadWorkspace,
    selectNodes,
    selectLayer,
    ...canvasActions,
    ...bridgeSync,
  };
}
