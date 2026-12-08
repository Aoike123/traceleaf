import { useUiCopy } from '../../lib/useUiCopy.ts';
import { VideoSaveConflict } from './VideoSaveConflict.tsx';
/**
 * Native Meridian Video Studio Stage (`D65 Optical Darkroom`, 3-column WorkspaceViewRegistry):
 * - Registers `leftSlot` (`WorkspaceFileTree` when visible, or `null` for zero blank gutter)
 * - Renders `centerStage` (`OpticalCueStrip` + `InfiniteCanvas` / `DirectorStage` + modals)
 * - Registers `rightSlot` (`VideoRightInspector`: Properties, AI image/video gen, AssetHub picker, Assistant)
 * - Registers `overviewSummary` (files, stale artifacts, active assistant runs)
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../app/contexts/ShellNavigationContext.tsx';
import { syncInertState } from '../../shell/popoverFocus.ts';
import { useOptionalVideoWorkspace } from '../../app/contexts/VideoWorkspaceContext.tsx';
import { useOptionalWorkbench } from '../../app/WorkbenchContext.tsx';
import { useRegisterWorkspaceView } from '../../app/WorkspaceViewRegistry.tsx';
import type { StudioSessionCtx } from '../../contracts/os.ts';
import type {
  CanvasNode,
  VideoStudioStageProps,
  WorkspaceFileEntry,
} from '../../contracts/video-studio.ts';
import { InfiniteCanvas } from './canvas/InfiniteCanvas.tsx';
import { OpticalCueStrip } from './components/OpticalCueStrip.tsx';
import { DirectorStage } from './director/DirectorStage.tsx';
import { ExportDialog } from './director/ExportDialog.tsx';
import {
  NodeDocumentModal,
  type NodeDocumentEditorHandle,
} from './editors/NodeDocumentModal.tsx';
import { VoiceStudioEditor } from './editors/VoiceStudioEditor.tsx';
import { VideoRightInspector } from './panels/VideoRightInspector.tsx';
import { WorkspaceFileTree } from './panels/WorkspaceFileTree.tsx';
import {
  createVideoStudioPort,
  inferVideoNodeKind,
  resolveDefaultVideoTrack,
} from './ports/videoStudioPort.ts';
import { useVideoWorkspace } from './state/useVideoWorkspace.ts';

const noop = () => {};

export type { VideoModeTab, VideoStudioStageProps } from '../../contracts/video-studio.ts';

export function VideoStudioStage(props: VideoStudioStageProps) {
  const {
    project,
    mode,
    frozen,
    kernelConnected = false,
    workspaceContext,
    activeThreadId,
    focusedSelection = null,
    pendingInspectorPatch = null,
    onChangeMode,
    onFocusSelection = noop,
    onClearPendingInspectorPatch = noop,
    onSendDirectorTurn,
    onForkDirectorThread,
  } = props;

  const shellNav = useOptionalShellNavigation();
  const isEn = shellNav?.lang === 'en';
  const wb = useOptionalWorkbench();
  const wbRef = useRef(wb);
  wbRef.current = wb;

  const explicitThread = wb?.threads.find(t => t.id === activeThreadId);
  const editorCtx = useMemo<StudioSessionCtx>(
    () => ({
      studio_id: 'video',
      workspace_id: workspaceContext?.workspace_id || project.workspaceId || project.id,
      root_path: workspaceContext?.root_path || project.rootPath || '',
      thread_id: activeThreadId || workspaceContext?.thread_id || '',
      role_id: explicitThread?.role_id || (workspaceContext?.thread_id && workspaceContext.role_id) ||
        wb?.activeEmployee?.role_id || workspaceContext?.role_id || 'video_director',
      focus_json: null,
    }),
    [
      workspaceContext?.workspace_id,
      workspaceContext?.root_path,
      workspaceContext?.thread_id,
      workspaceContext?.role_id,
      explicitThread?.role_id,
      wb?.activeEmployee?.role_id,
      project.workspaceId,
      project.id,
      project.rootPath,
      activeThreadId,
    ],
  );
  const sessionCtx = useMemo(
    () => ({ ...editorCtx, focus_json: workspaceContext?.focus_json ?? null }),
    [editorCtx, workspaceContext?.focus_json],
  );

  const hasWorkspace = Boolean(workspaceContext?.workspace_id || project.workspaceId);
  const port = useMemo(
    () =>
      createVideoStudioPort(kernelConnected, hasWorkspace, {
        endpoints: wb?.endpoints,
        roleRoutes: wb?.roleRoutes,
        comboHubs: wb?.comboHubs,
        methodComboBindings: wb?.methodComboBindings,
        projectMethodId: wb?.projectMethodId,
        activeEmployee: wb?.activeEmployee,
        model: wb?.model,
        effort: wb?.effort,
        getDefaultTrack: () => {
          const cur = wbRef.current;
          return resolveDefaultVideoTrack(
            {
              endpoints: cur?.endpoints,
              roleRoutes: cur?.roleRoutes,
              comboHubs: cur?.comboHubs,
              methodComboBindings: cur?.methodComboBindings,
              projectMethodId: cur?.projectMethodId,
              activeEmployee: cur?.activeEmployee,
              model: cur?.model,
              effort: cur?.effort,
            },
            editorCtx.role_id || cur?.activeEmployee?.role_id || 'video_director',
          );
        },
      }),
    [
      kernelConnected,
      hasWorkspace,
      wb?.endpoints,
      wb?.roleRoutes,
      wb?.comboHubs,
      wb?.methodComboBindings,
      wb?.projectMethodId,
      wb?.activeEmployee,
      editorCtx.role_id,
    ],
  );

  const copy = useUiCopy();
  const ws = useVideoWorkspace({
    copy,
    port,
    ctx: sessionCtx,
    focusedSelection,
    pendingInspectorPatch,
    onFocusSelection,
    onClearPendingInspectorPatch,
  });

  const videoWorkspaceCtx = useOptionalVideoWorkspace();
  const setVideoStaleCount = videoWorkspaceCtx?.setVideoStaleCount;
  useEffect(() => {
    if (!setVideoStaleCount) return;
    setVideoStaleCount(ws.staleNodes.length);
    return () => setVideoStaleCount(0);
  }, [setVideoStaleCount, ws.staleNodes.length]);

  const [localDrawerCollapsed, setLocalDrawerCollapsed] = useState(false);
  const drawerCollapsed = shellNav ? shellNav.videoDrawerCollapsed : localDrawerCollapsed;
  const setDrawerCollapsed = shellNav ? shellNav.setVideoDrawerCollapsed : setLocalDrawerCollapsed;
  const [playheadSec, setPlayheadSec] = useState(0);
  const [exportOpen, setExportOpen] = useState(false);
  const [voiceModalPath, setVoiceModalPath] = useState<string | null>(null);
  const [docModalNode, setDocModalNode] = useState<CanvasNode | null>(null);
  const documentEditor = useRef<NodeDocumentEditorHandle>(null);
  const workRef = useRef<HTMLDivElement | null>(null);
  const floatingEditorOpen = Boolean(voiceModalPath || docModalNode || exportOpen);
  useLayoutEffect(() => {
    syncInertState(workRef.current, floatingEditorOpen);
  }, [floatingEditorOpen]);

  const wsRef = useRef(ws);
  wsRef.current = ws;

  const hasSelection =
    ws.selectedNodeIds.length > 0 ||
    Boolean(ws.selectedEdgeId) ||
    Boolean(ws.selectedLayerId) ||
    Boolean(focusedSelection);

  useEscapeLayer(
    5,
    hasSelection && !exportOpen && !voiceModalPath && !docModalNode,
    () => {
      wsRef.current.selectNodes([]);
      wsRef.current.setSelectedEdgeId(null);
      wsRef.current.selectLayer(null);
      if (focusedSelection) onFocusSelection(null);
      return true;
    },
    'video-selection',
  );

  useEffect(() => {
    if (shellNav) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return;
      const target = e.target instanceof Element ? e.target : null;
      const typing = target?.closest('input, textarea, select, [contenteditable]:not([contenteditable="false"])');
      if (
        e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey && !e.repeat &&
        (e.code === 'Backslash' || e.key === '|' || e.key === '\\') && !typing
      ) {
        e.preventDefault();
        setLocalDrawerCollapsed((collapsed) => !collapsed);
        return;
      }
      if (e.key !== 'Escape') return;
      if (exportOpen || typing) return;
      if (hasSelection) {
        wsRef.current.selectNodes([]);
        wsRef.current.setSelectedEdgeId(null);
        wsRef.current.selectLayer(null);
        if (focusedSelection) onFocusSelection(null);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [shellNav, exportOpen, hasSelection, focusedSelection, onFocusSelection]);

  const [openedComposition, setOpenedComposition] = useState<{ path: string; sequence: number } | null>(null);
  const rootCompPath = ws.canvas?.rootComposition || 'main.composition.json';
  const rootCompDoc = ws.compositions[rootCompPath] ?? null;

  const voicePaths = useMemo(() => {
    const paths = new Set<string>();
    for (const n of ws.canvas?.nodes ?? []) {
      if (n.kind === 'voice' && n.asset) paths.add(n.asset);
    }
    for (const f of ws.workspaceFiles) {
      if (!f.dir && f.kind === 'voice') paths.add(f.path);
    }
    return Array.from(paths);
  }, [ws.canvas?.nodes, ws.workspaceFiles]);

  const openEditor = useCallback(async (node: CanvasNode) => {
    if (docModalNode?.asset === node.asset) return;
    if (documentEditor.current && !(await documentEditor.current.saveChanges())) return;
    setDocModalNode(node.kind === 'voice' ? null : node);
    setVoiceModalPath(node.kind === 'voice' ? node.asset : null);
  }, [docModalNode?.asset]);

  const handleOpenNode = useCallback(
    (node: CanvasNode) => {
      if (node.kind === 'composition') {
        setOpenedComposition(previous => ({ path: node.asset, sequence: (previous?.sequence ?? 0) + 1 }));
        wsRef.current.selectLayer(null);
        onChangeMode('director');
        return;
      }
      void openEditor(node);
    },
    [onChangeMode, openEditor],
  );

  const handleOpenFileEntry = useCallback(
    (entry: WorkspaceFileEntry) => {
      const kind = entry.kind ?? inferVideoNodeKind(entry.path);
      if (kind === 'composition') {
        setOpenedComposition(previous => ({ path: entry.path, sequence: (previous?.sequence ?? 0) + 1 }));
        wsRef.current.selectLayer(null);
        onChangeMode('director');
        return;
      }
      const existing = wsRef.current.canvas?.nodes.find((n) => n.asset === entry.path);
      void openEditor(
        existing ?? {
          id: `preview_${entry.path}`,
          kind,
          asset: entry.path,
          label: entry.name,
          x: 0,
          y: 0,
          w: 220,
          h: 140,
        },
      );
    },
    [onChangeMode, openEditor],
  );

  const selectedAsset = useMemo(() => {
    if (ws.selectedNodeIds.length !== 1 || !ws.canvas) return null;
    return ws.canvas.nodes.find((n) => n.id === ws.selectedNodeIds[0])?.asset ?? null;
  }, [ws.selectedNodeIds, ws.canvas]);

  const [movingFile, setMovingFile] = useState(false);
  const editable = !movingFile && port.mode === 'tauri' && !ws.loading && !ws.error && Boolean(ws.canvas);
  const exportReady = editable && Boolean(rootCompDoc?.layers.length);
  const actualDurationSec = rootCompDoc?.duration ?? project.durationSec;
  const fps = rootCompDoc?.fps ?? 30;
  const dirtyMsg = Object.values(ws.dirtyCompositions).some(Boolean)
    ? ws.compositionNotice || (isEn ? 'Unsaved timeline changes' : '存在未落盘的剪辑暂存')
    : null;

  useEffect(() => {
    const onOpenExport = () => exportReady && !frozen && setExportOpen((open) => !open);
    window.addEventListener('vw:open-export', onOpenExport);
    return () => window.removeEventListener('vw:open-export', onOpenExport);
  }, [exportReady, frozen]);

  const handleToggleDrawer = useCallback(() => {
    if (!shellNav) {
      setLocalDrawerCollapsed((c) => !c);
      return;
    }
    const isNarrow =
      typeof window !== 'undefined' &&
      Boolean(window.matchMedia?.('(max-width: 1040px)').matches);
    const currentlyHidden = drawerCollapsed || shellNav.leftCompact;
    if (currentlyHidden) {
      shellNav.setVideoDrawerCollapsed(false);
      shellNav.setLeftCompact(false);
    } else {
      shellNav.setVideoDrawerCollapsed(true);
      if (isNarrow) {
        shellNav.setLeftCompact(true);
      }
    }
  }, [drawerCollapsed, shellNav]);

  // Register Left Slot: `null` when hidden/collapsed -> renders ZERO blank gutter in LeftRail
  const leftSlot = useMemo(() => {
    if (!editable || drawerCollapsed) return null;
    return (
      <div className="video-left-slot">
        <WorkspaceFileTree
          collapsed={false}
          onToggleCollapse={() => {
            setDrawerCollapsed(true);
            if (
              shellNav &&
              typeof window !== 'undefined' &&
              window.matchMedia?.('(max-width: 1040px)').matches
            ) {
              shellNav.setLeftCompact(true);
            }
          }}
          files={ws.workspaceFiles}
          usedCounts={ws.usedAssetCounts}
          selectedAsset={selectedAsset}
          fsCrudEnabled={port.capabilities.fsCrud}
          onResolveStockedAudio={async (entry) => {
            let path = entry.path;
            if (entry.kind === 'voice') {
              const { doc } = await port.readVoice(editorCtx, path);
              const audio = doc.sentences.find((sentence) => sentence.audio?.file)?.audio;
              if (!audio && port.mode === 'tauri') return null;
              if (audio) path = audio.file;
            }
            const media = await port.resolveMediaUrl(editorCtx, path);
            return media.ok ? media.url : null;
          }}
          onSelectFile={(entry) => {
            const hit = wsRef.current.canvas?.nodes.find((n) => n.asset === entry.path);
            if (hit) wsRef.current.selectNodes([hit.id]);
          }}
          onOpenFile={handleOpenFileEntry}
          onPlaceOnCanvas={(entry) => {
            wsRef.current.addNodeToCanvas({
              asset: entry.path,
              label: entry.name,
              kind: entry.kind,
            });
            onChangeMode('canvas');
          }}
          onMutateFs={async op => {
            if (op.op !== 'rename' && op.op !== 'move') return ws.runFsOp(op);
            setMovingFile(true);
            try {
              const ok = await ws.runFsOp(op);
              if (ok) setOpenedComposition(null);
              return ok;
            } catch (cause) {
              ws.showToast(String(cause));
              return false;
            } finally {
              setMovingFile(false);
            }
          }}
        />
      </div>
    );
  }, [
    editable,
    drawerCollapsed,
    editorCtx,
    handleOpenFileEntry,
    onChangeMode,
    port,
    selectedAsset,
    setDrawerCollapsed,
    shellNav,
    wb?.activeDepartment?.name,
    wb?.activeEmployee?.id,
    wb?.activeEmployee?.name,
    ws.runFsOp,
    ws.usedAssetCounts,
    ws.workspaceFiles,
  ]);

  // Register Right Slot: VideoRightInspector (Properties, AI image/video gen, AssetHub, Assistant)
  const rightSlot = useMemo(() => {
    if (!editable || !wbRef.current) return null;
    return (
      <VideoRightInspector
        port={port}
        ctx={editorCtx}
        selection={focusedSelection}
        projectLabel={project.label}
        workspaceId={editorCtx.workspace_id}
        staleCount={ws.staleNodes.length}
        frozen={frozen}
        onPlaceOnCanvas={(payload) => {
          wsRef.current.addNodeToCanvas(payload);
          onChangeMode('canvas');
        }}
        onRefreshWorkspace={() => void wsRef.current.reloadWorkspace()}
        onOpenExport={exportReady ? () => setExportOpen(true) : undefined}
        onSendDirectorTurn={(text, focus, focusMode, observer) =>
          onSendDirectorTurn
            ? onSendDirectorTurn(text, focus ?? null, focusMode, observer)
            : Promise.resolve(false)
        }
        onForkDirectorThread={onForkDirectorThread}
      />
    );
  }, [
    editable,
    exportReady,
    editorCtx,
    focusedSelection,
    frozen,
    onChangeMode,
    onForkDirectorThread,
    onSendDirectorTurn,
    port,
    project.label,
    ws.staleNodes.length,
  ]);

  // Register Center-Right TitleBar `工作区活动` summary (deduplicated by thread ID)
  const activeVideoThread = wb?.derived.activeVideoThread;
  const videoRunning = activeVideoThread?.status === 'running';
  const overviewSummary = useMemo(
    () => ({
      subagentsCount: 0,
      filesCount: ws.workspaceFiles.length,
      tasksCount: videoRunning ? 1 : 0,
      activeTaskIds: videoRunning && activeVideoThread?.id ? [activeVideoThread.id] : [],
      artifactsCount: ws.staleNodes.length + (wb?.recentMediaJobs.length ?? 0),
      items: [
        ...(videoRunning && activeVideoThread?.id
          ? [
              {
                id: `task:${activeVideoThread.id}`,
                category: 'task' as const,
                title: activeVideoThread.title || (isEn ? 'Director task' : '视频导演任务'),
                meta: isEn ? 'Running' : '运行中',
              },
            ]
          : []),
        ...ws.staleNodes.slice(0, 3).map((node) => ({
          id: `stale:${node.nodeId}`,
          category: 'artifact' as const,
          title: node.label,
          meta: isEn ? 'Changed asset' : '待更新素材',
          actionLabel: isEn ? 'Locate' : '定位',
          onAction: () => {
            onChangeMode('canvas');
            wsRef.current.selectNodes([node.nodeId]);
          },
        })),
      ],
    }),
    [
      activeVideoThread?.id,
      activeVideoThread?.title,
      isEn,
      onChangeMode,
      videoRunning,
      wb?.recentMediaJobs.length,
      ws.staleNodes,
      ws.workspaceFiles.length,
    ],
  );

  const slots = useMemo(
    () => ({ leftSlot, rightSlot, overviewSummary, exportReady }),
    [leftSlot, overviewSummary, rightSlot, exportReady],
  );
  useRegisterWorkspaceView(slots);
  if (!editable) return (
    <section className="space-view" aria-busy={ws.loading || movingFile}>
      {movingFile ? <p role="status">{isEn ? 'Updating file references…' : '正在更新文件引用…'}</p> : ws.loading ? <p role="status">{isEn ? 'Loading canvas…' : '正在加载画布…'}</p> :
        <><p role="alert">{ws.error || (isEn ? 'Canvas unavailable' : '画布不可用')}</p>
          <button className="btn-inst" onClick={() => void ws.reloadWorkspace()}>{isEn ? 'Retry' : '重试'}</button></>}
    </section>
  );

  return (
    <section className="space-view" style={{ display: 'flex', flexDirection: 'column', height: '100%' }}>
      <div className="vw-root">
        {/* 26px Optical Cue Strip */}
        <OpticalCueStrip
          mode={mode}
          playheadSec={playheadSec}
          durationSec={actualDurationSec}
          targetDurationSec={project.durationSec}
          fps={fps}
          focusedSelection={focusedSelection}
          dirtyMessage={dirtyMsg}
          statusText={ws.error || undefined}
          drawerCollapsed={drawerCollapsed}
          onToggleDrawer={handleToggleDrawer}
          onClearSelection={() => {
            ws.selectNodes([]);
            ws.selectLayer(null);
          }}
        />

        <VideoSaveConflict ws={ws} isEn={isEn} />

        <div style={{ position: 'relative', flex: '1 1 auto', minHeight: 0, minWidth: 0, display: 'flex' }}>
        <div
          ref={workRef}
          className="vw-work"
          aria-hidden={floatingEditorOpen || undefined}
        >
          {mode === 'canvas' && ws.canvas && (
            <InfiniteCanvas
              doc={ws.canvas}
              port={port}
              ctx={sessionCtx}
              selectedNodeIds={ws.selectedNodeIds}
              selectedEdgeId={ws.selectedEdgeId}
              undoCount={ws.undoCount}
              redoCount={ws.redoCount}
              toast={ws.toast}
              suppressActionBar={Boolean(exportOpen || voiceModalPath || docModalNode)}
              onSelectNodes={ws.selectNodes}
              onSelectEdge={ws.setSelectedEdgeId}
              onViewportChange={ws.updateViewport}
              onMoveNodes={ws.moveNodes}
              onResizeNode={ws.resizeNode}
              onDropAsset={(payload) => ws.addNodeToCanvas(payload)}
              onOpenNode={handleOpenNode}
              onDeleteSelected={() => ws.deleteSelectedNodes()}
              onAddEdge={ws.addEdge}
              onUpdateEdge={ws.updateEdge}
              onRemoveEdge={ws.removeEdge}
              onToggleGroupCollapse={ws.toggleGroupCollapse}
              onRenameGroup={ws.renameGroup}
              onCreateGroup={() => ws.createGroupFromSelection()}
              onAddComment={(input) => ws.addComment(input)}
              onReplyComment={ws.replyComment}
              onToggleResolveComment={ws.toggleResolveComment}
              onResolveStale={ws.resolveStaleNode}
              onUndo={ws.undo}
              onRedo={ws.redo}
            />
          )}

          {mode === 'director' && (
            <DirectorStage
              rootCompositionPath={rootCompPath}
              key={JSON.stringify([rootCompPath, openedComposition?.sequence])}
              openedCompositionPath={openedComposition?.path}
              compositions={ws.compositions}
              compositionStates={ws.compositionStates}
              port={port}
              ctx={sessionCtx}
              comments={ws.canvas?.comments ?? []}
              selectedLayerId={ws.selectedLayerId}
              playheadSec={playheadSec}
              onPlayheadChange={setPlayheadSec}
              onSelectLayer={ws.selectLayer}
              onLoadComposition={ws.loadCompositionDoc}
              onSaveComposition={ws.saveCompositionDoc}
              onMutateComposition={ws.mutateCompositionDoc}
              getHistoryCounts={ws.getCompHistoryCounts}
              onUndoComposition={ws.undoCompositionDoc}
              onRedoComposition={ws.redoCompositionDoc}
              onAddFrameComment={(timeSec, text) =>
                ws.addComment({
                  targetId: ws.canvas?.nodes.find((n) => n.kind === 'composition')?.id ?? 'root',
                  text,
                  timeSec,
                })
              }
              onReturnToCanvas={() => onChangeMode('canvas')}
            />
          )}
        </div>

        {exportOpen && (
          <ExportDialog
            open
            frozen={frozen}
            projectId={project.id}
            projectLabel={project.label}
            compositionPath={rootCompPath}
            compositionDoc={rootCompDoc}
            port={port}
            ctx={editorCtx}
            onFlushCompositionSaves={ws.flushPendingCompositionSaves}
            staleNodes={ws.staleNodes}
            unresolvedComments={ws.unresolvedCommentCount}
            voicePaths={voicePaths}
            onResolveStaleNodes={(nodeIds, action) => {
              for (const id of nodeIds) ws.resolveStaleNode(id, action);
            }}
            onInspectVoice={(path) => handleOpenFileEntry({
              path, name: path.split('/').pop() || path, kind: 'voice', dir: false,
            })}
            onLocateNode={(nodeId) => {
              onChangeMode('canvas');
              ws.selectNodes([nodeId]);
            }}
            onClose={() => setExportOpen(false)}
          />
        )}
        </div>

        {voiceModalPath && (
          <VoiceStudioEditor
            key={voiceModalPath}
            open
            voicePath={voiceModalPath}
            port={port}
            ctx={editorCtx}
            rootCompositionPath={rootCompPath}
            rootComposition={rootCompDoc}
            onSaveComposition={ws.saveCompositionDoc}
            onClose={() => setVoiceModalPath(null)}
          />
        )}
        {docModalNode && (
          <NodeDocumentModal
            key={docModalNode.asset}
            ref={documentEditor}
            open
            node={docModalNode}
            port={port}
            ctx={editorCtx}
            onSaved={(path) => ws.showToast(`已保存：${path}`)}
            onClose={() => setDocModalNode(null)}
          />
        )}
      </div>
    </section>
  );
}
