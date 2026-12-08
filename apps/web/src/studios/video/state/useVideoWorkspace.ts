import type { useUiCopy } from '../../../lib/useUiCopy.ts';
import { mergeDocument } from './mergeDocument.ts';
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

/** A later edit keeps the original base and write lock until the user resolves it. */
export async function reloadSingleConflictedSlot(params: {
  conflict: Pick<CasConflictInfo, 'target' | 'path' | 'draftVersion'>;
  saves: WorkspaceSaves;
  port: Pick<VideoStudioPort, 'readComposition'> & Partial<Pick<VideoStudioPort, 'readCanvas' | 'readCanvasWithHash'>>;
  ctx: StudioSessionCtx;
}): Promise<ScopedConflictReloadResult> {
  const { conflict, saves, port, ctx } = params;
  if (conflict.target === 'canvas') {
    const initialPending = saves.canvas.pending;
    const baselineVersion = conflict.draftVersion ?? initialPending?.version ?? 0;
    if (!port.readCanvasWithHash) throw new Error('The canvas revision is unavailable.');
    const next = await port.readCanvasWithHash(ctx);

    const currentPending = saves.canvas.pending;
    if (
      currentPending &&
      (currentPending !== initialPending || (currentPending.version ?? 0) > baselineVersion)
    ) {
      return { canvas: currentPending.doc, preservedNewerPending: true };
    }
    stopSaveTimer(saves.canvas);
    saves.canvas.hash = next.hash;
    saves.canvas.baseDoc = next.doc;
    saves.canvas.conflict = undefined;
    saves.canvas.pending = undefined;
    return { canvas: next.doc };
  }
  const targetPath = conflict.path;
  if (!targetPath) return {};
  const slot = compositionSaveSlot(saves, targetPath);
  const initialPending = slot.pending;
  const baselineVersion = conflict.draftVersion ?? initialPending?.version ?? 0;
  const res = await port.readComposition(ctx, targetPath);

  const currentPending = slot.pending;
  if (
    currentPending &&
    (currentPending !== initialPending || (currentPending.version ?? 0) > baselineVersion)
  ) {
    return {
      composition: { path: targetPath, doc: currentPending.doc, hash: res.hash },
      preservedNewerPending: true,
    };
  }
  stopSaveTimer(slot);
  slot.hash = res.hash;
  slot.baseDoc = res.doc;
  slot.conflict = undefined;
  slot.pending = undefined;
  return { composition: { path: targetPath, doc: res.doc, hash: res.hash } };
}

export interface UseVideoWorkspaceOptions {
  copy: ReturnType<typeof useUiCopy>;
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  focusedSelection: VideoFocusSelection | null;
  pendingInspectorPatch: Record<string, string> | null;
  onFocusSelection: (selection: VideoFocusSelection | null) => void;
  onClearPendingInspectorPatch: () => void;
}

export function useVideoWorkspace({
  copy,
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
      const saveCtx = ctxRef.current;
      const draftVersion = queueSlotPendingWrite(
        slot,
        doc,
        (hash) => port.saveCanvas(saveCtx, doc, hash),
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
              const message = err instanceof Error ? err.message : copy('save.CanvasFailed');
              const meta = extractSaveConflictMeta(err);
              if (isCasConflictError(err)) {
                setCasConflict({
                  target: 'canvas',
                  path: meta?.docPath ?? 'canvas.json',
                  expectedHash: meta?.expectedHash ?? slot.hash,
                  draftVersion: meta?.draftVersion ?? draftVersion,
                  message: copy('save.CanvasConflict', message),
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
                : undefined;
            setCasConflict(
              conflictedComp
                ? {
                    target: 'composition',
                    path: conflictedComp[0],
                    expectedHash: meta?.expectedHash ?? conflictedComp[1]?.hash,
                    draftVersion: meta?.draftVersion,
                    message: copy('save.CompositionConflict', conflictedComp[0], message),
                  }
                : {
                    target: 'canvas',
                    path: 'canvas.json',
                    expectedHash: meta?.expectedHash ?? saves.canvas.hash,
                    draftVersion: meta?.draftVersion,
                    message: copy('save.CanvasConflict', message),
                  },
            );
          }
          showToast(message);
        }
      });
      const activeCtx = ctxRef.current;
      const [nextScan, canvasLoaded] = await Promise.all([
        port.scanWorkspace(activeCtx),
        port.readCanvasWithHash(activeCtx),
      ]);
      if (!isCurrent()) return;
      const currentCanvas = saves.canvas.pending?.doc ?? canvasLoaded.doc;
      if (!saves.canvas.pending) { saves.canvas.hash = canvasLoaded.hash; saves.canvas.baseDoc = canvasLoaded.doc; }
      setScan(nextScan);
      hydrateCanvas(currentCanvas);
      resetHistory();

      if (currentCanvas.rootComposition) {
        const path = currentCanvas.rootComposition;
        const slot = compositionSaveSlot(saves, path);
        const compRes = await port.readComposition(activeCtx, path).catch(() => null);
        if (!isCurrent()) return;
        if (compRes && !slot.pending) { slot.hash = compRes.hash; slot.baseDoc = compRes.doc; }
        const rootDoc = slot.pending?.doc ?? compRes?.doc;
        setCompositions(prev => {
          if (rootDoc) return { ...prev, [path]: rootDoc };
          const next = { ...prev };
          delete next[path];
          return next;
        });
      }
      const pending = Array.from(saves.compositions).flatMap(([path, slot]) =>
        slot.pending ? [[path, slot.pending.doc] as const] : [],
      );
      setDirtyCompositions(Object.fromEntries(pending.map(([path]) => [path, true])));
      setCompositions((prev) => ({ ...prev, ...Object.fromEntries(pending) }));
    } catch (err) {
      if (isCurrent()) { hydrateCanvas(null); setError(err instanceof Error ? err.message : String(err)); }
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }, [ctxKey, hydrateCanvas, port, resetHistory, saves, showToast]);

  const reloadConflictedDocument = useCallback(async (copiedVersion?: number) => {
    if (!casConflict) return;
    setCasConflict((prev) => (prev ? { ...prev, reloadError: undefined } : prev));
    try {
      const result = await reloadSingleConflictedSlot({
        conflict: { ...casConflict, draftVersion: copiedVersion ?? (casConflict.target === 'canvas' ? saves.canvas.draftVersion : saves.compositions.get(casConflict.path ?? '')?.draftVersion) },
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
            ? copy('save.LocalCanvas')
            : copy('save.ReloadedCanvas'),
        );
      } else if (result.composition) {
        const { path, doc } = result.composition;
        setCompositions((prev) => ({ ...prev, [path]: doc }));
        setDirtyCompositions((prev) => ({ ...prev, [path]: Boolean(result.preservedNewerPending) }));
        setCompositionNotice(
          result.preservedNewerPending
            ? copy('save.LocalComposition', path)
            : copy('save.ReloadedComposition', path),
        );
        showToast(
          result.preservedNewerPending
            ? copy('save.LocalComposition', path)
            : copy('save.ReloadedComposition', path),
        );
      }
      if (!result.preservedNewerPending) setCasConflict(null);
    } catch (err) {
      const msg = err instanceof Error ? err.message : copy('save.ReloadFailed');
      setCasConflict((prev) => (prev ? { ...prev, reloadError: msg } : prev));
      showToast(msg);
    }
  }, [casConflict, hydrateCanvas, port, resetHistory, saves, showToast]);

  const mergeConflictedDocument = useCallback(async () => {
    if (!casConflict) return;
    const activeCtx = ctxRef.current;
    try {
      if (casConflict.target === 'canvas') {
        const slot = saves.canvas;
        const disk = await port.readCanvasWithHash(activeCtx);
        if (!disk?.hash || !slot.baseDoc || !slot.pending) throw new Error('Missing merge base');
        if (mountedSavesRef.current !== saves) return;
        const merged = mergeDocument(slot.baseDoc, slot.pending.doc, disk.doc);
        slot.hash = disk.hash;
        slot.baseDoc = disk.doc;
        slot.conflict = undefined;
        hydrateCanvas(merged);
        schedulePersistCanvas(merged);
        await flushSave(slot);
      } else if (casConflict.path) {
        const path = casConflict.path;
        const slot = compositionSaveSlot(saves, path);
        const disk = await port.readComposition(activeCtx, path);
        if (mountedSavesRef.current !== saves) return;
        if (!disk.hash || !slot.baseDoc || !slot.pending) throw new Error('Missing merge base');
        const merged = mergeDocument(slot.baseDoc, slot.pending.doc, disk.doc);
        slot.hash = disk.hash;
        slot.baseDoc = disk.doc;
        slot.conflict = undefined;
        queueSlotPendingWrite(slot, merged, hash => port.saveComposition(activeCtx, path, merged, hash), path);
        setCompositions(prev => ({ ...prev, [path]: merged }));
        await flushSave(slot);
        setDirtyCompositions(prev => ({ ...prev, [path]: Boolean(slot.pending) }));
      }
      setCasConflict(null);
    } catch (cause) {
      setCasConflict(prev => prev && { ...prev, reloadError: String(cause) });
    }
  }, [casConflict, saves, port, hydrateCanvas, schedulePersistCanvas]);

  const compareConflictedDocument = useCallback(async () => {
    if (!casConflict) return;
    setCasConflict((prev) => (prev ? { ...prev, comparing: true } : prev));
    try {
      if (casConflict.target === 'canvas') {
        const localDoc = saves.canvas.pending?.doc ?? canvas;
        const serverDoc = await port.readCanvas(ctxRef.current);
        const localSummary = JSON.stringify(localDoc, null, 2);
        const serverSummary = JSON.stringify(serverDoc, null, 2);
        setCasConflict((prev) =>
          prev && prev.target === 'canvas'
            ? { ...prev, comparing: false, localSummary, serverSummary }
            : prev,
        );
      } else if (casConflict.path) {
        const path = casConflict.path;
        const localDoc = saves.compositions.get(path)?.pending?.doc ?? compositions[path];
        const serverRes = await port.readComposition(ctxRef.current, path);
        const localSummary = JSON.stringify(localDoc, null, 2);
        const serverSummary = JSON.stringify(serverRes.doc, null, 2);
        setCasConflict((prev) =>
          prev && prev.target === 'composition' && prev.path === path
            ? { ...prev, comparing: false, localSummary, serverSummary }
            : prev,
        );
      }
    } catch (err) {
      setCasConflict((prev) => (prev ? { ...prev, comparing: false } : prev));
      showToast(err instanceof Error ? err.message : copy('save.CompareFailed'));
    }
  }, [canvas, casConflict, compositions, port, saves, showToast]);

  const saveConflictedCopy = useCallback(async () => {
    if (!casConflict) return;
    const copiedVersion = casConflict.target === 'canvas' ? saves.canvas.draftVersion : saves.compositions.get(casConflict.path ?? '')?.draftVersion;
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
          name: copy('save.CopyName', localDoc.name),
        };
        const res = await port.saveComposition(ctxRef.current, copyPath, copyDoc, 'missing');
        if (res.persisted === false || !res.hash) {
          throw new Error(res.message || copy('save.CopyFailed'));
        }
        setCompositions((prev) => ({ ...prev, [copyPath]: copyDoc }));
        showToast(copy('save.SavedCopy', copyPath));
      } else if (casConflict.target === 'canvas') {
        const localDoc = saves.canvas.pending?.doc ?? canvas;
        if (!localDoc) return;
        const copyPath = `canvas.conflict-${stamp}.json`;
        const res = await port.writeFile(ctxRef.current, {
          path: copyPath,
          text: JSON.stringify(localDoc, null, 2),
          create_if_missing: true,
          expected_hash: 'missing',
        });
        if (!res?.hash) {
          throw new Error(copy('save.CanvasCopyFailed'));
        }
        showToast(copy('save.SavedCanvasCopy', copyPath));
      }
      if (mountedSavesRef.current === saves) await reloadConflictedDocument(copiedVersion);
    } catch (err) {
      showToast(err instanceof Error ? err.message : copy('save.SaveCopyFailed'));
    }
  }, [canvas, casConflict, compositions, port, reloadConflictedDocument, saves, showToast]);

  const discardConflictedDocument = useCallback(async () => {
    if (!casConflict) return;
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
        console.error(copy('save.Unsaved', ctx.workspace_id), err);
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
    (layer: CompositionLayer | null, compDoc?: CompositionDocument, path?: string) => {
      setSelectedLayerId(layer?.id ?? null);
      if (layer && compDoc) onFocusSelection(compositionLayerToFocusSelection(layer, compDoc, path));
      else if (!layer) onFocusSelection(null);
    },
    [onFocusSelection],
  );

  const bridgeSync = useDirectorBridgeSync({
    reloadAfterRename: reloadWorkspace,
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
    mergeConflictedDocument,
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
