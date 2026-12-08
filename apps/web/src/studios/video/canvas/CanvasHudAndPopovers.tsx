import type { CanvasEdge, CanvasNode, EdgeKind, VideoCanvasViewport } from '../../../contracts/video-studio.ts';
import { RedoIcon, UndoIcon, ZoomInIcon, ZoomOutIcon } from '../../../shell/Icons.tsx';
import { handleMenuKeyboardNav } from '../../../shell/shellTelemetryHelpers.ts';
import { PortalPopover } from '../components/OverlayPortal.tsx';
import { EDGE_KIND_LABELS } from './CanvasEdges.tsx';
import { clampZoom } from './useCanvasGestures.ts';

export interface CanvasHudAndPopoversProps {
  vp: VideoCanvasViewport;
  undoCount: number;
  redoCount: number;
  gridMode: 'full' | 'fade' | 'off';
  selectedCount: number;
  edgeMenu: { edge: CanvasEdge; anchor: { x: number; y: number } } | null;
  commentComposerNode: { nodeId: string; anchor: { x: number; y: number } } | null;
  newCommentText: string;
  contextMenu: { node: CanvasNode | null; x: number; y: number } | null;
  onUndo: () => void;
  onRedo: () => void;
  onViewportChange: (vp: VideoCanvasViewport) => void;
  onFitToScreen: () => void;
  onCycleGridMode: () => void;
  onCreateGroup: () => void;
  onCloseEdgeMenu: () => void;
  onUpdateEdge: (edgeId: string, patch: Partial<Pick<CanvasEdge, 'kind' | 'note'>>) => void;
  onRemoveEdge: (edgeId: string) => void;
  onCloseCommentComposer: () => void;
  onChangeCommentText: (text: string) => void;
  onSaveComment: (targetId: string, text: string) => void;
  onCloseContextMenu: () => void;
  onOpenNode: (node: CanvasNode) => void;
  onStartComment: (nodeId: string, anchor: { x: number; y: number }) => void;
  onDeleteSelected: () => void;
}

export function CanvasHudAndPopovers({
  vp,
  undoCount,
  redoCount,
  gridMode,
  selectedCount,
  edgeMenu,
  commentComposerNode,
  newCommentText,
  contextMenu,
  onUndo,
  onRedo,
  onViewportChange,
  onFitToScreen,
  onCycleGridMode,
  onCreateGroup,
  onCloseEdgeMenu,
  onUpdateEdge,
  onRemoveEdge,
  onCloseCommentComposer,
  onChangeCommentText,
  onSaveComment,
  onCloseContextMenu,
  onOpenNode,
  onStartComment,
  onDeleteSelected,
}: CanvasHudAndPopoversProps) {
  return (
    <>
      <div className="vw-canvas-hud-bottom" onPointerDown={(e) => e.stopPropagation()}>
        <button
          type="button"
          className="vw-iconbtn"
          style={{ width: 26, height: 24 }}
          disabled={undoCount === 0}
          title="撤销上一步画布操作"
          aria-label="撤销"
          onClick={onUndo}
        >
          <UndoIcon size={13} />
        </button>
        <button
          type="button"
          className="vw-iconbtn"
          style={{ width: 26, height: 24 }}
          disabled={redoCount === 0}
          title="重做画布操作"
          aria-label="重做"
          onClick={onRedo}
        >
          <RedoIcon size={13} />
        </button>
        <span aria-hidden="true" style={{ width: 1, height: 14, background: 'var(--vw-line)' }} />
        <button
          type="button"
          className="vw-iconbtn"
          style={{ width: 26, height: 24 }}
          title="缩小画布"
          aria-label="缩小画布"
          onClick={() => onViewportChange({ ...vp, k: clampZoom(vp.k * 0.85) })}
        >
          <ZoomOutIcon size={13} />
        </button>
        <button
          type="button"
          className="vw-btn vw-btn-ghost vw-mono"
          style={{ height: 24, padding: '0 6px', fontSize: 11 }}
          title="重置缩放至 100%"
          onClick={() => onViewportChange({ ...vp, k: 1 })}
        >
          {Math.round(vp.k * 100)}%
        </button>
        <button
          type="button"
          className="vw-iconbtn"
          style={{ width: 26, height: 24 }}
          title="放大画布"
          aria-label="放大画布"
          onClick={() => onViewportChange({ ...vp, k: clampZoom(vp.k * 1.15) })}
        >
          <ZoomInIcon size={13} />
        </button>
        <button type="button" className="vw-btn vw-btn-ghost" style={{ height: 24, fontSize: 11 }} onClick={onFitToScreen}>
          全览适应
        </button>
        <button type="button" className="vw-btn vw-btn-ghost" style={{ height: 24, fontSize: 11 }} onClick={onCycleGridMode}>
          网格：{gridMode === 'full' ? '标准' : gridMode === 'fade' ? '弱化' : '隐藏'}
        </button>
        {selectedCount > 1 && (
          <button type="button" className="vw-btn vw-btn-primary" style={{ height: 24, fontSize: 11 }} onClick={onCreateGroup}>
            合并分组（{selectedCount}）
          </button>
        )}
      </div>

      <PortalPopover open={Boolean(edgeMenu)} anchor={edgeMenu?.anchor ?? null} width={220} onClose={onCloseEdgeMenu}>
        {edgeMenu && (
          <div
            role="menu"
            aria-label="调整关系连线类型"
            style={{ padding: 6, display: 'flex', flexDirection: 'column', gap: 4 }}
            onKeyDown={(e) => handleMenuKeyboardNav(e, onCloseEdgeMenu)}
          >
            <div style={{ fontSize: 11, color: 'var(--vw-text-3)', padding: '2px 6px' }}>调整关系连线类型</div>
            {(['derive', 'reference', 'depend'] as const satisfies readonly EdgeKind[]).map((kind) => (
              <button
                key={kind}
                type="button"
                role="menuitem"
                className={`vw-menu-item${edgeMenu.edge.kind === kind ? ' is-selected' : ''}`}
                onClick={() => {
                  onUpdateEdge(edgeMenu.edge.id, { kind });
                  onCloseEdgeMenu();
                }}
              >
                <span>{EDGE_KIND_LABELS[kind]}关系</span>
              </button>
            ))}
            <button
              type="button"
              role="menuitem"
              className="vw-menu-item is-danger"
              onClick={() => {
                onRemoveEdge(edgeMenu.edge.id);
                onCloseEdgeMenu();
              }}
            >
              删除连线
            </button>
          </div>
        )}
      </PortalPopover>

      <PortalPopover open={Boolean(commentComposerNode)} anchor={commentComposerNode?.anchor ?? null} width={268} onClose={onCloseCommentComposer}>
        {commentComposerNode && (
          <div style={{ padding: 8, display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ fontSize: 12, fontWeight: 600 }}>添加卡片审片批注</div>
            <textarea
              className="vw-textarea"
              rows={2}
              autoFocus
              value={newCommentText}
              placeholder="输入修改意见，导出前会自动核对…"
              onChange={(e) => onChangeCommentText(e.target.value)}
            />
            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 6 }}>
              <button type="button" className="vw-btn vw-btn-ghost" onClick={onCloseCommentComposer}>
                取消
              </button>
              <button
                type="button"
                className="vw-btn vw-btn-primary"
                disabled={!newCommentText.trim()}
                onClick={() => {
                  onSaveComment(commentComposerNode.nodeId, newCommentText);
                  onCloseCommentComposer();
                }}
              >
                保存批注
              </button>
            </div>
          </div>
        )}
      </PortalPopover>

      {contextMenu && (
        <div
          className="vw-context-menu"
          role="menu"
          style={{
            left: Math.min(contextMenu.x, window.innerWidth - 188),
            top: Math.min(contextMenu.y, window.innerHeight - 150),
          }}
          onPointerDown={(e) => e.stopPropagation()}
          onKeyDown={(e) => handleMenuKeyboardNav(e, onCloseContextMenu)}
        >
          {contextMenu.node ? (
            <>
              <button
                type="button"
                role="menuitem"
                className="vw-context-menu-item"
                onClick={() => {
                  const target = contextMenu.node!;
                  onCloseContextMenu();
                  onOpenNode(target);
                }}
              >
                {contextMenu.node.kind === 'composition' ? '进入导演台' : '打开编辑'}
              </button>
              <button
                type="button"
                role="menuitem"
                className="vw-context-menu-item"
                onClick={() => {
                  const target = contextMenu.node!;
                  const anchor = { x: contextMenu.x, y: contextMenu.y + 8 };
                  onCloseContextMenu();
                  onStartComment(target.id, anchor);
                }}
              >
                添加审片批注
              </button>
              <button
                type="button"
                role="menuitem"
                className="vw-context-menu-item"
                onClick={() => {
                  onCloseContextMenu();
                  onCreateGroup();
                }}
              >
                建组
              </button>
              <button
                type="button"
                role="menuitem"
                className="vw-context-menu-item is-danger"
                onClick={() => {
                  onCloseContextMenu();
                  onDeleteSelected();
                }}
              >
                移除卡片
              </button>
            </>
          ) : (
            <>
              <button
                type="button"
                role="menuitem"
                className="vw-context-menu-item"
                onClick={() => {
                  onCloseContextMenu();
                  onFitToScreen();
                }}
              >
                全览适应画布
              </button>
              <button
                type="button"
                role="menuitem"
                className="vw-context-menu-item"
                onClick={() => {
                  onCloseContextMenu();
                  onCycleGridMode();
                }}
              >
                切换网格显示
              </button>
            </>
          )}
        </div>
      )}
    </>
  );
}
