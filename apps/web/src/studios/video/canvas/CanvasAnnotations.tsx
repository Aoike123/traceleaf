/**
 * Canvas Comment / Review Annotation Pins + Threaded Popover Replies.
 */
import { useMemo, useRef, useState } from 'react';
import { isImeComposingEvent } from '../../../app/contexts/shellLayoutState.ts';
import type { CanvasComment, CanvasNode } from '../../../contracts/video-studio.ts';
import { PortalPopover } from '../components/OverlayPortal.tsx';

export interface CanvasAnnotationsProps {
  comments: CanvasComment[];
  nodes: CanvasNode[];
  viewportK?: number;
  resizeNodeId?: string;
  activeCommentId: string | null;
  onSelectComment: (commentId: string | null, anchor?: { x: number; y: number }) => void;
  popoverAnchor: { x: number; y: number } | null;
  onReply: (commentId: string, text: string) => void;
  onToggleResolve: (commentId: string) => void;
}

export function CanvasAnnotations({
  comments,
  nodes,
  viewportK = 1,
  resizeNodeId,
  activeCommentId,
  onSelectComment,
  popoverAnchor,
  onReply,
  onToggleResolve,
}: CanvasAnnotationsProps) {
  const [replyDraft, setReplyDraft] = useState('');
  const replyComposingRef = useRef(false);
  const nodeMap = useMemo(() => new Map(nodes.map((n) => [n.id, n])), [nodes]);
  const staggerStep = 26 / Math.max(0.25, viewportK);
  const perNodeCount = new Map<string, number>();

  const activeComment = comments.find((c) => c.id === activeCommentId) ?? null;

  return (
    <>
      {comments.map((cm, index) => {
        const primary = cm.targets[0];
        const targetNode = primary ? nodeMap.get(primary.id) : undefined;
        const targetKey = targetNode?.id ?? 'stage';
        const seen = perNodeCount.get(targetKey) ?? 0;
        perNodeCount.set(targetKey, seen + 1);
        const resizing = targetNode && targetNode.id === resizeNodeId;
        const pinX = resizing
          ? targetNode.x + targetNode.w / 2 + Math.max(targetNode.w / 2, staggerStep) + (seen + 1) * 32 / viewportK
          : (targetNode ? targetNode.x + targetNode.w + 14 : 120 + index * 32) - seen * staggerStep;
        const pinY = resizing
          ? targetNode.y + targetNode.h / 2 - Math.max(targetNode.h / 2, staggerStep)
          : targetNode ? targetNode.y + 18 : 90;
        const x = primary?.anchor?.x !== undefined ? primary.anchor.x - seen * staggerStep : pinX;
        const y = primary?.anchor?.y ?? pinY;
        const isSel = cm.id === activeCommentId;
        const layerClass =
          targetNode?.kind === 'voice' || targetNode?.kind === 'audio'
            ? ' is-layer-audio'
            : targetNode?.kind === 'image' || targetNode?.kind === 'video'
              ? ' is-layer-camera'
              : ' is-layer-director';

        return (
          <button
            key={cm.id}
            type="button"
            className={`vw-pin${layerClass}${cm.resolved ? ' is-done' : ''}${isSel ? ' is-sel' : ''}`}
            style={{ left: x, top: y }}
            title={cm.text}
            aria-label={`审片批注 #${index + 1}：${cm.resolved ? '已解决' : '待处理'}`}
            onPointerDown={(e) => e.stopPropagation()}
            onClick={(e) => {
              e.stopPropagation();
              const rect = e.currentTarget.getBoundingClientRect();
              const anchor =
                e.clientX === 0 && e.clientY === 0
                  ? { x: rect.left + rect.width / 2, y: rect.bottom + 4 }
                  : { x: e.clientX + 12, y: e.clientY + 12 };
              onSelectComment(isSel ? null : cm.id, anchor);
            }}
          >
            <span className="vw-pin-dot">#{index + 1}</span>
          </button>
        );
      })}

      <PortalPopover
        open={Boolean(activeComment)}
        anchor={popoverAnchor}
        width={296}
        onClose={() => onSelectComment(null)}
      >
        {activeComment && (
          <div style={{ padding: 8, display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
              <span style={{ fontSize: 12, fontWeight: 600 }}>
                {activeComment.author ?? '导演'} · 审片批注
              </span>
              <span className={`vw-badge ${activeComment.resolved ? 'is-ok' : 'is-warn'}`}>
                {activeComment.resolved ? '已处理' : '待处理'}
              </span>
            </div>

            <p style={{ margin: 0, fontSize: 12.5, lineHeight: '18px', color: 'var(--vw-text)' }}>
              {activeComment.text}
            </p>

            {activeComment.replies.length > 0 && (
              <div
                style={{
                  display: 'flex',
                  flexDirection: 'column',
                  gap: 6,
                  paddingTop: 6,
                  borderTop: '1px solid var(--vw-line-1)',
                }}
              >
                {activeComment.replies.map((r) => (
                  <div key={r.id} style={{ fontSize: 11.5, color: 'var(--vw-text-2)' }}>
                    <strong style={{ color: 'var(--vw-text)' }}>{r.author}：</strong>
                    {r.text}
                  </div>
                ))}
              </div>
            )}

            <div style={{ display: 'flex', gap: 6 }}>
              <input
                type="text"
                className="vw-input"
                style={{ flex: 1, height: 26, fontSize: 12 }}
                value={replyDraft}
                placeholder="补充批注回复…"
                onCompositionStart={(event) => {
                  event.currentTarget.dataset.imeComposing = 'true';
                  replyComposingRef.current = true;
                }}
                onCompositionEnd={(event) => {
                  delete event.currentTarget.dataset.imeComposing;
                  replyComposingRef.current = false;
                }}
                onChange={(e) => setReplyDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (isImeComposingEvent(e, replyComposingRef.current)) return;
                  if (e.key === 'Enter' && replyDraft.trim()) {
                    onReply(activeComment.id, replyDraft);
                    setReplyDraft('');
                  }
                }}
              />
              <button
                type="button"
                className="vw-btn vw-btn-primary"
                style={{ height: 26, padding: '0 8px', fontSize: 11 }}
                disabled={!replyDraft.trim()}
                onClick={() => {
                  onReply(activeComment.id, replyDraft);
                  setReplyDraft('');
                }}
              >
                回复
              </button>
            </div>

            <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 6 }}>
              <button
                type="button"
                className="vw-btn vw-btn-ghost"
                onClick={() => onToggleResolve(activeComment.id)}
              >
                {activeComment.resolved ? '重新打开' : '标记已处理'}
              </button>
            </div>
          </div>
        )}
      </PortalPopover>
    </>
  );
}
