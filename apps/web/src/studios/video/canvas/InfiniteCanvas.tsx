/**
 * Infinite Spatial Canvas:
 * Coordinates viewport camera, group frames, lineage edges, specimen cards,
 * annotation pins, and Canvas HUD popovers/context menus.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type MouseEvent } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../../app/contexts/ShellNavigationContext.tsx';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type {
  CanvasEdge,
  CanvasNode,
  EdgeKind,
  VideoCanvasDocument,
  VideoCanvasViewport,
  VideoNodeKind,
  VideoStudioPort,
} from '../../../contracts/video-studio.ts';
import { ResizeControls } from '../components/ResizeControls.tsx';
import { computeNodeResizeRect } from './canvasGestureGeometry.ts';
import { CanvasAnnotations } from './CanvasAnnotations.tsx';
import { CanvasEdges, type LiveEdgeSyncFn, type LiveNodePreviewOffset } from './CanvasEdges.tsx';
import { CanvasHudAndPopovers } from './CanvasHudAndPopovers.tsx';
import { CanvasNodeCard } from './CanvasNodeCard.tsx';
import { GroupFrame } from './GroupFrame.tsx';
import { computeActionBarPlacement } from './actionBarPlacement.ts';
import { computeFitViewport, useCanvasGestures, type MarqueeDomRefs } from './useCanvasGestures.ts';

export interface InfiniteCanvasProps {
  doc: VideoCanvasDocument;
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  selectedNodeIds: string[];
  selectedEdgeId: string | null;
  undoCount: number;
  redoCount: number;
  toast: string | null;
  suppressActionBar?: boolean;
  onSelectNodes: (ids: string[]) => void;
  onSelectEdge: (id: string | null) => void;
  onViewportChange: (vp: VideoCanvasViewport) => void;
  onMoveNodes: (positions: Record<string, { x: number; y: number }>, recordUndo?: boolean) => void;
  onResizeNode: (id: string, rect: { x: number; y: number; w: number; h: number }, recordUndo?: boolean) => void;
  onDropAsset: (asset: { asset: string; label: string; kind?: VideoNodeKind; x: number; y: number }) => void;
  onOpenNode: (node: CanvasNode) => void;
  onDeleteSelected: () => void;
  onAddEdge: (from: string, to: string, kind: EdgeKind) => void;
  onUpdateEdge: (edgeId: string, patch: Partial<Pick<CanvasEdge, 'kind' | 'note'>>) => void;
  onRemoveEdge: (edgeId: string) => void;
  onToggleGroupCollapse: (groupId: string) => void;
  onRenameGroup: (groupId: string, label: string) => void;
  onCreateGroup: () => void;
  onAddComment: (input: { targetId: string; text: string; x?: number; y?: number }) => void;
  onReplyComment: (commentId: string, text: string) => void;
  onToggleResolveComment: (commentId: string) => void;
  onResolveStale: (nodeId: string, action: 'keep_current' | 'waive') => void;
  onUndo: () => void;
  onRedo: () => void;
}

export function InfiniteCanvas({
  doc,
  port,
  ctx,
  selectedNodeIds,
  selectedEdgeId,
  undoCount,
  redoCount,
  toast,
  suppressActionBar = false,
  onSelectNodes,
  onSelectEdge,
  onViewportChange,
  onMoveNodes,
  onResizeNode,
  onDropAsset,
  onOpenNode,
  onDeleteSelected,
  onAddEdge,
  onUpdateEdge,
  onRemoveEdge,
  onToggleGroupCollapse,
  onRenameGroup,
  onCreateGroup,
  onAddComment,
  onReplyComment,
  onToggleResolveComment,
  onResolveStale,
  onUndo,
  onRedo,
}: InfiniteCanvasProps) {
  const stageRef = useRef<HTMLDivElement | null>(null);
  const camRef = useRef<HTMLDivElement | null>(null);
  const marqueeRefs = useRef<MarqueeDomRefs>({
    container: null,
    fill: null,
    top: null,
    bottom: null,
    left: null,
    right: null,
  });
  const liveEdgeSyncRef = useRef<LiveEdgeSyncFn | null>(null);
  const handleLiveNodeOffsets = useCallback((offsets: ReadonlyMap<string, LiveNodePreviewOffset>) => {
    liveEdgeSyncRef.current?.(offsets);
  }, []);
  const [gridMode, setGridMode] = useState<'full' | 'fade' | 'off'>('full');
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);
  const [mediaUrls, setMediaUrls] = useState<Record<string, string>>({});
  const [textExcerpts, setTextExcerpts] = useState<Record<string, string>>({});

  const [activeCommentId, setActiveCommentId] = useState<string | null>(null);
  const [commentAnchor, setCommentAnchor] = useState<{ x: number; y: number } | null>(null);
  const [commentComposerNode, setCommentComposerNode] = useState<{
    nodeId: string;
    anchor: { x: number; y: number };
  } | null>(null);
  const [newCommentText, setNewCommentText] = useState('');
  const [edgeMenu, setEdgeMenu] = useState<{ edge: CanvasEdge; anchor: { x: number; y: number } } | null>(null);
  const [contextMenu, setContextMenu] = useState<{ node: CanvasNode | null; x: number; y: number } | null>(null);
  const [pendingLinkFromId, setPendingLinkFromId] = useState<string | null>(null);
  const hasShellNav = Boolean(useOptionalShellNavigation());
  const didInitialFitProjectRef = useRef<string | null>(null);

  useLayoutEffect(() => {
    const stageEl = stageRef.current;
    if (!stageEl || !doc.nodes.length) return;
    if (didInitialFitProjectRef.current === doc.projectId) return;
    const applyInitialFit = () => {
      if (didInitialFitProjectRef.current === doc.projectId) return;
      const w = stageEl.clientWidth;
      const h = stageEl.clientHeight;
      if (w <= 0 || h <= 0) return;
      didInitialFitProjectRef.current = doc.projectId;
      if (w >= 600) {
        onViewportChange(computeFitViewport(doc.nodes, w, h));
      }
    };
    applyInitialFit();
    if (didInitialFitProjectRef.current !== doc.projectId && typeof ResizeObserver !== 'undefined') {
      const obs = new ResizeObserver(applyInitialFit);
      obs.observe(stageEl);
      return () => obs.disconnect();
    }
    return undefined;
  }, [doc.nodes, doc.projectId, onViewportChange]);

  const vp = doc.viewport;

  useEscapeLayer(
    2,
    Boolean(contextMenu),
    () => {
      setContextMenu(null);
      return true;
    },
    'canvas-context-menu',
    stageRef,
  );
  useEscapeLayer(
    2,
    Boolean(edgeMenu),
    () => {
      setEdgeMenu(null);
      return true;
    },
    'canvas-edge-menu',
    stageRef,
  );
  useEscapeLayer(
    2,
    Boolean(commentComposerNode),
    () => {
      setCommentComposerNode(null);
      return true;
    },
    'canvas-comment-composer',
    stageRef,
  );
  useEscapeLayer(
    2,
    Boolean(activeCommentId),
    () => {
      setActiveCommentId(null);
      return true;
    },
    'canvas-comment-popover',
    stageRef,
  );
  useEscapeLayer(
    3,
    Boolean(pendingLinkFromId),
    () => {
      setPendingLinkFromId(null);
      return true;
    },
    'canvas-link-mode',
    stageRef,
  );

  useEffect(() => {
    let alive = true;
    for (const node of doc.nodes) {
      if ((node.kind === 'image' || node.kind === 'video') && node.asset && !mediaUrls[node.asset]) {
        void port.resolveMediaUrl(ctx, node.asset).then((res) => {
          if (alive && res.ok) setMediaUrls((prev) => ({ ...prev, [node.asset]: res.url }));
        });
      }
      if ((node.kind === 'md' || node.kind === 'text' || node.kind === 'subtitle') && node.asset && textExcerpts[node.asset] === undefined) {
        void port.readFile(ctx, node.asset, { start: 1, end: 8 }).then((res) => {
          if (alive) setTextExcerpts((prev) => ({ ...prev, [node.asset]: res.text }));
        }).catch(() => {});
      }
    }
    return () => { alive = false; };
  }, [doc.nodes, port, ctx.workspace_id]);

  useEffect(() => {
    if (!contextMenu) return;
    const close = () => setContextMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (!hasShellNav && e.key === 'Escape') setContextMenu(null);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [contextMenu, hasShellNav]);

  const handlePortActivate = (node: CanvasNode) => {
    if (!pendingLinkFromId) {
      setPendingLinkFromId(node.id);
      return;
    }
    if (pendingLinkFromId === node.id) {
      setPendingLinkFromId(null);
      return;
    }
    onAddEdge(pendingLinkFromId, node.id, 'derive');
    setPendingLinkFromId(null);
  };

  const gestures = useCanvasGestures({
    stageRef,
    camRef,
    marqueeRefs,
    doc,
    selectedNodeIds,
    selectedEdgeId,
    onSelectNodes,
    onSelectEdge,
    onViewportChange,
    onMoveNodes,
    onResizeNode,
    onLiveNodeOffsets: handleLiveNodeOffsets,
    onDropAsset,
    onDeleteSelected,
    onCreateGroup,
    onAddEdge,
    onUndo,
    onRedo,
    onPortClick: handlePortActivate,
    onStageCleared: () => {
      setActiveCommentId(null);
      setEdgeMenu(null);
      setContextMenu(null);
      setPendingLinkFromId(null);
    },
  });

  useEscapeLayer(
    3,
    true,
    gestures.cancelActiveGesture,
    'canvas-gesture',
    stageRef,
  );

  useEscapeLayer(
    4,
    gestures.spaceDown || gestures.activeTool !== 'select',
    () => {
      gestures.resetTool();
      return true;
    },
    'canvas-tool',
    stageRef,
  );

  const collapsedGroupHiddenIds = useMemo(() => {
    const hidden = new Set<string>();
    for (const g of doc.groups) {
      if (g.collapsed) for (const id of g.members) hidden.add(id);
    }
    return hidden;
  }, [doc.groups]);

  const selectEdgeAt = useCallback((edge: CanvasEdge, anchor: { x: number; y: number }) => {
    onSelectEdge(edge.id);
    setEdgeMenu({ edge, anchor });
  }, [onSelectEdge]);
  const visibleNodes = useMemo(() => doc.nodes.filter(node => !collapsedGroupHiddenIds.has(node.id)),
    [doc.nodes, collapsedGroupHiddenIds]);
  const visibleEdges = useMemo(() => doc.edges.filter(edge =>
    !collapsedGroupHiddenIds.has(edge.from) && !collapsedGroupHiddenIds.has(edge.to)),
    [doc.edges, collapsedGroupHiddenIds]);

  const singleSelectedNode =
    selectedNodeIds.length === 1 ? doc.nodes.find((n) => n.id === selectedNodeIds[0]) ?? null : null;

  const gridClass = gridMode === 'fade' ? ' is-grid-fade' : gridMode === 'off' ? ' is-grid-off' : '';
  const lodClass = vp.k < 0.5 ? ' is-lod-hidden' : vp.k < 0.7 ? ' is-lod-compact' : '';

  const linkSourceNode = pendingLinkFromId
    ? doc.nodes.find((n) => n.id === pendingLinkFromId) ?? null
    : null;

  const invZoom = 1 / Math.max(0.25, vp.k);
  const actionBarRef = useRef<HTMLDivElement>(null);
  const showActionBar = singleSelectedNode && !collapsedGroupHiddenIds.has(singleSelectedNode.id)
    && !suppressActionBar && gestures.activeGesture !== 'move' && gestures.activeGesture !== 'resize';
  useLayoutEffect(() => {
    const bar = actionBarRef.current;
    const stage = stageRef.current;
    const wrap = stage?.parentElement;
    if (!bar || !stage || !wrap || !singleSelectedNode || gestures.isCameraMoving) return;
    const place = () => {
      if (window.matchMedia('(max-width: 768px)').matches) return; // CSS reserves a row.
      const gap = 8;
      const rect = stage.getBoundingClientRect();
      const width = bar.offsetWidth;
      const height = bar.offsetHeight;
      const obstacles = Array.from(
        wrap.querySelectorAll('.vw-handle, .vw-port, .vw-pin, .vw-node-outer-title, .vw-glabel, .vw-canvas-hud-bottom, .vw-edge-legend'),
      ).map((label) => label.getBoundingClientRect());
      const { left, top, docked } = computeActionBarPlacement({
        stageRect: rect,
        barWidth: width,
        barHeight: height,
        viewport: vp,
        node: singleSelectedNode,
        obstacles,
        gap,
      });
      // If every vertical slot inside the stage is occupied, reserve a row outside the stage.
      bar.toggleAttribute('data-docked', docked);
      bar.style.left = `${left}px`;
      bar.style.top = `${top ?? 0}px`;
    };
    place();
    const observer = new ResizeObserver(place);
    observer.observe(stage);
    observer.observe(bar);
    for (const label of stage.querySelectorAll('.vw-node-outer-title, .vw-glabel')) observer.observe(label);
    const groupEdits = new MutationObserver(place);
    for (const head of stage.querySelectorAll('.vw-groupframe-head')) groupEdits.observe(head, { childList: true });
    return () => {
      observer.disconnect();
      groupEdits.disconnect();
    };
  }, [showActionBar, singleSelectedNode, doc.groups, doc.nodes, vp, gestures.isCameraMoving]);

  return (
    <div className="vw-canvas-wrap">
      <div
        ref={stageRef}
        tabIndex={-1}
        className={`vw-figstage${gridClass}${lodClass}${gestures.spaceDown || gestures.activeTool === 'pan' ? ' is-panning' : ''}${gestures.draftLink || pendingLinkFromId ? ' is-linking' : ''}${gestures.dropActive ? ' is-drop' : ''}`}
      onKeyDown={gestures.handleStageKeyDown}
      onKeyUp={gestures.handleStageKeyUp}
      onBlur={gestures.handleStageBlur}
      onWheel={gestures.handleWheel}
      onPointerDown={gestures.handleStagePointerDown}
      onContextMenu={(e) => {
        e.preventDefault();
        setContextMenu({ node: null, x: e.clientX, y: e.clientY });
      }}
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes('application/x-meridian-asset')) {
          e.preventDefault();
          gestures.setDropActive(true);
        }
      }}
      onDragLeave={() => gestures.setDropActive(false)}
      onDrop={gestures.handleDrop}
    >
      <div className="vw-edge-legend" onPointerDown={(e) => e.stopPropagation()}>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
          <i style={{ width: 14, height: 2, background: 'var(--vw-sel)' }} />
          派生
        </span>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
          <i style={{ width: 14, borderTop: '2px dashed var(--vw-ok)' }} />
          参考
        </span>
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
          <i style={{ width: 14, borderTop: '2px dotted var(--vw-text-3)' }} />
          依赖
        </span>
      </div>

      <div
        ref={camRef}
        className={gestures.camera.className}
        style={{
          transform: gestures.camera.transform,
          '--k': vp.k,
          '--inv-zoom': invZoom,
        } as CSSProperties}
      >
        {doc.groups.map((grp) => (
          <GroupFrame
            key={grp.id}
            group={grp}
            members={doc.nodes.filter((n) => grp.members.includes(n.id))}
            onToggleCollapse={onToggleGroupCollapse}
            onRename={onRenameGroup}
          />
        ))}

        <CanvasEdges
          nodes={visibleNodes}
          edges={visibleEdges}
          selectedEdgeId={selectedEdgeId}
          draftLink={gestures.draftLink}
          invZoom={invZoom}
          liveEdgeSyncRef={liveEdgeSyncRef}
          onSelectEdge={selectEdgeAt}
        />

        {gestures.guides.v.map((x, idx) => <div key={`vg-${idx}`} className="vw-guide is-v" style={{ left: x }} />)}
        {gestures.guides.h.map((y, idx) => <div key={`hg-${idx}`} className="vw-guide is-h" style={{ top: y }} />)}

        {doc.nodes.map((node) => {
          if (collapsedGroupHiddenIds.has(node.id)) return null;
          const selected = selectedNodeIds.includes(node.id);
          return (
            <CanvasNodeCard
              zoom={vp.k}
              key={node.id}
              node={node}
              selected={selected}
              singleSelected={selectedNodeIds.length === 1}
              hovered={hoveredNodeId === node.id}
              isLinkSource={pendingLinkFromId === node.id}
              isLinkMode={Boolean(pendingLinkFromId)}
              mediaUrl={mediaUrls[node.asset]}
              excerpt={textExcerpts[node.asset]}
              onMouseEnter={() => setHoveredNodeId(node.id)}
              onMouseLeave={() => setHoveredNodeId((id) => (id === node.id ? null : id))}
              onPointerDown={(e) => {
                if (pendingLinkFromId && pendingLinkFromId !== node.id) {
                  e.stopPropagation();
                  return;
                }
                gestures.handleNodePointerDown(e, node);
              }}
              onClick={(e) => {
                if (pendingLinkFromId && pendingLinkFromId !== node.id) {
                  e.stopPropagation();
                  onAddEdge(pendingLinkFromId, node.id, 'derive');
                  setPendingLinkFromId(null);
                }
              }}
              onFocusSelect={() => {
                if (pendingLinkFromId && pendingLinkFromId !== node.id) {
                  onAddEdge(pendingLinkFromId, node.id, 'derive');
                  setPendingLinkFromId(null);
                  return;
                }
                const nextSelection = selectedNodeIds.includes(node.id)
                  ? selectedNodeIds.filter((id) => id !== node.id)
                  : [...selectedNodeIds, node.id];
                onSelectNodes(nextSelection);
              }}
              onOpenNode={() => {
                if (pendingLinkFromId && pendingLinkFromId !== node.id) {
                  onAddEdge(pendingLinkFromId, node.id, 'derive');
                  setPendingLinkFromId(null);
                  return;
                }
                onOpenNode(node);
              }}
              onContextMenu={(e) => {
                e.preventDefault();
                e.stopPropagation();
                if (!selectedNodeIds.includes(node.id)) onSelectNodes([node.id]);
                setContextMenu({ node, x: e.clientX, y: e.clientY });
              }}
              onResolveStale={() => onResolveStale(node.id, 'keep_current')}
              onPortPointerDown={(e) => gestures.handlePortDown(e, node)}
              onPortActivate={() => handlePortActivate(node)}
              onResizePointerDown={(e, dir) => gestures.handleResizeDown(e, node, dir)}
            />
          );
        })}

        <CanvasAnnotations
          comments={doc.comments}
          nodes={doc.nodes}
          viewportK={vp.k}
          resizeNodeId={singleSelectedNode?.id}
          activeCommentId={activeCommentId}
          popoverAnchor={commentAnchor}
          onSelectComment={(id, anchor) => {
            setActiveCommentId(id);
            if (anchor) setCommentAnchor(anchor);
          }}
          onReply={onReplyComment}
          onToggleResolve={onToggleResolveComment}
        />
      </div>

      <div
        ref={(el) => {
          marqueeRefs.current.container = el;
        }}
        className="vw-marquee"
        aria-hidden="true"
        hidden={!gestures.marqueeActive}
      >
        <div
          ref={(el) => {
            marqueeRefs.current.fill = el;
          }}
          className="vw-marquee-fill"
        />
        <div
          ref={(el) => {
            marqueeRefs.current.top = el;
          }}
          className="vw-marquee-edge is-top"
        />
        <div
          ref={(el) => {
            marqueeRefs.current.bottom = el;
          }}
          className="vw-marquee-edge is-bottom"
        />
        <div
          ref={(el) => {
            marqueeRefs.current.left = el;
          }}
          className="vw-marquee-edge is-left"
        />
        <div
          ref={(el) => {
            marqueeRefs.current.right = el;
          }}
          className="vw-marquee-edge is-right"
        />
      </div>

      {linkSourceNode && (
        <div className="vw-toast" role="status" aria-live="polite">
          连线模式：已选起点「{linkSourceNode.label}」，请点击或按回车选择目标节点（Esc 取消）
        </div>
      )}

      {toast && !linkSourceNode && <div className="vw-toast">{toast}</div>}
      </div>

      {showActionBar && (
        <div
          ref={actionBarRef}
          className="vw-actbar"
          onPointerDown={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            className="vw-btn vw-btn-primary"
            style={{ minHeight: 24, height: 24, padding: '0 8px', fontSize: 11 }}
            onClick={() => onOpenNode(singleSelectedNode)}
          >
            {singleSelectedNode.kind === 'composition' ? '进入导演台' : '打开编辑'}
          </button>
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            style={{ minHeight: 24, height: 24, fontSize: 11 }}
            onClick={(e: MouseEvent<HTMLButtonElement>) => {
              setNewCommentText('');
              setCommentComposerNode({ nodeId: singleSelectedNode.id, anchor: { x: e.clientX, y: e.clientY + 12 } });
            }}
          >
            批注
          </button>
          <button
            type="button"
            className="vw-btn vw-btn-ghost"
            style={{ minHeight: 24, height: 24, fontSize: 11 }}
            onClick={onCreateGroup}
          >
            建组
          </button>
          <button
            type="button"
            className={`vw-btn vw-btn-ghost${pendingLinkFromId === singleSelectedNode.id ? ' is-active' : ''}`}
            aria-pressed={pendingLinkFromId === singleSelectedNode.id}
            style={{ minHeight: 24, height: 24, fontSize: 11 }}
            onClick={() => handlePortActivate(singleSelectedNode)}
          >
            {pendingLinkFromId === singleSelectedNode.id ? '取消连线' : '连线'}
          </button>
          <ResizeControls label="调整节点尺寸" directions={[
            ['nw', '左上'], ['n', '上边'], ['ne', '右上'], ['e', '右边'],
            ['se', '右下'], ['s', '下边'], ['sw', '左下'], ['w', '左边'],
          ] as const} onStep={(dir, amount) => {
            const rect = computeNodeResizeRect(singleSelectedNode, dir,
              dir.includes('w') ? -amount : amount, dir.includes('n') ? -amount : amount);
            if (rect.w !== singleSelectedNode.w || rect.h !== singleSelectedNode.h) {
              onResizeNode(singleSelectedNode.id, rect, true);
            }
          }} />
          <button
            type="button"
            className="vw-btn vw-btn-danger"
            style={{ minHeight: 24, height: 24, padding: '0 8px', fontSize: 11 }}
            onClick={onDeleteSelected}
          >
            移除
          </button>
        </div>
      )}

      <CanvasHudAndPopovers
        vp={vp}
        undoCount={undoCount}
        redoCount={redoCount}
        gridMode={gridMode}
        selectedCount={selectedNodeIds.length}
        edgeMenu={edgeMenu}
        commentComposerNode={commentComposerNode}
        newCommentText={newCommentText}
        contextMenu={contextMenu}
        onUndo={onUndo}
        onRedo={onRedo}
        onZoomChange={gestures.zoomAtCenter}
        onFitToScreen={gestures.fitToScreen}
        onCycleGridMode={() => setGridMode((m) => (m === 'full' ? 'fade' : m === 'fade' ? 'off' : 'full'))}
        onCreateGroup={onCreateGroup}
        onCloseEdgeMenu={() => setEdgeMenu(null)}
        onUpdateEdge={onUpdateEdge}
        onRemoveEdge={onRemoveEdge}
        onCloseCommentComposer={() => setCommentComposerNode(null)}
        onChangeCommentText={setNewCommentText}
        onSaveComment={(targetId, text) => onAddComment({ targetId, text })}
        onCloseContextMenu={() => setContextMenu(null)}
        onOpenNode={onOpenNode}
        onStartComment={(nodeId, anchor) => {
          setNewCommentText('');
          setCommentComposerNode({ nodeId, anchor });
        }}
        onDeleteSelected={onDeleteSelected}
      />
    </div>
  );
}
