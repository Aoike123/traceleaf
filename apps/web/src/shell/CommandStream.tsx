import {
  ArrowRightLeft,
  ChevronDown,
  ChevronRight,
  GitFork,
  ImagePlus,
  Layers,
  ListPlus,
  Lock,
  Send,
  Square,
  Trash2,
  X,
} from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type {
  ExecutionTrack,
  FollowupItem,
  ThreadNode,
  ThreadRecord,
  WorkedStep,
} from '../contracts/os.ts';
import { formatUsd } from '../lib/telemetry-math.ts';
import { traceNodeAncestry } from '../lib/thread-tree.ts';

interface AttachedImage {
  id: string;
  name: string;
  url: string;
}

interface CommandStreamProps {
  thread: ThreadRecord | undefined;
  childThreads: ThreadRecord[];
  nodes: ThreadNode[];
  followups: FollowupItem[];
  focusLabel: string | null;
  onClearFocus: () => void;
  onSendTurn: (text: string, imageNames: string[]) => void;
  onEnqueueFollowup: (text: string) => void;
  onRemoveFollowup: (id: string) => void;
  onForkFromNode: (nodeId: string) => void;
  onSwitchTrack: (nextTrack: ExecutionTrack) => void;
  onCancelThread: () => void;
}

function WorkedBlocks({ steps }: { steps: WorkedStep[] }) {
  const [open, setOpen] = useState(false);

  return (
    <div
      style={{
        marginTop: 6,
        border: '1px solid var(--vw-line)',
        borderRadius: 'var(--vw-r)',
        background: 'var(--vw-strip)',
      }}
    >
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        style={{
          width: '100%',
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          padding: '5px 8px',
          background: 'transparent',
          border: 'none',
          cursor: 'pointer',
          fontSize: 11,
          color: 'var(--vw-text-2)',
        }}
      >
        <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
          {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
          <span>执行过程 worked-blocks（{steps.length} 步）</span>
        </span>
        <span className="mono" style={{ color: 'var(--vw-ok-soft)' }}>
          {steps.every((s) => s.ok !== false) ? '校验通过' : '含异常'}
        </span>
      </button>

      {open && (
        <div style={{ padding: '4px 8px 8px', display: 'flex', flexDirection: 'column', gap: 6 }}>
          {steps.map((step) => (
            <div
              key={step.id}
              style={{
                padding: '6px 8px',
                borderRadius: 'var(--vw-r-sm)',
                background: 'var(--vw-card)',
                border: '1px solid var(--vw-line-1)',
                fontSize: 11,
              }}
            >
              <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8 }}>
                <span style={{ fontWeight: 500 }}>{step.title}</span>
                {typeof step.duration_ms === 'number' && (
                  <span className="mono" style={{ color: 'var(--vw-text-3)' }}>
                    {step.duration_ms}ms
                  </span>
                )}
              </div>
              <div style={{ color: 'var(--vw-text-2)', marginTop: 2 }}>{step.detail}</div>
              {step.wrote_targets && step.wrote_targets.length > 0 && (
                <div className="mono" style={{ marginTop: 4, color: 'var(--vw-sel-2)', fontSize: 10 }}>
                  wrote: {step.wrote_targets.join(', ')}
                </div>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export function CommandStream({
  thread,
  childThreads,
  nodes,
  followups,
  focusLabel,
  onClearFocus,
  onSendTurn,
  onEnqueueFollowup,
  onRemoveFollowup,
  onForkFromNode,
  onSwitchTrack,
  onCancelThread,
}: CommandStreamProps) {
  const [draft, setDraft] = useState('');
  const [trayOpen, setTrayOpen] = useState(false);
  const [images, setImages] = useState<AttachedImage[]>([]);
  const [lightboxUrl, setLightboxUrl] = useState<string | null>(null);
  const imagesRef = useRef<AttachedImage[]>([]);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  imagesRef.current = images;

  useEffect(() => {
    return () => {
      for (const img of imagesRef.current) {
        URL.revokeObjectURL(img.url);
      }
    };
  }, []);

  useEffect(() => {
    if (!lightboxUrl) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setLightboxUrl(null);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [lightboxUrl]);

  const threadNodes = thread ? nodes.filter((n) => n.thread_id === thread.id) : [];
  const activeChain = thread ? traceNodeAncestry(threadNodes, thread.active_leaf_id) : [];
  const threadFollowups = thread ? followups.filter((f) => f.thread_id === thread.id) : [];

  const allWrittenTargets = Array.from(
    new Set(
      activeChain.flatMap((n) =>
        (n.payload.worked_steps ?? []).flatMap((s) => s.wrote_targets ?? []),
      ),
    ),
  );

  const handleAttachFiles = (files: FileList | null) => {
    if (!files) return;
    const next: AttachedImage[] = [];
    for (const file of Array.from(files)) {
      if (!file.type.startsWith('image/')) continue;
      next.push({
        id: `${Date.now()}_${Math.random().toString(16).slice(2)}`,
        name: file.name,
        url: URL.createObjectURL(file),
      });
    }
    if (next.length > 0) {
      setImages((prev) => [...prev, ...next]);
    }
  };

  const removeImage = (id: string) => {
    setImages((prev) => {
      const target = prev.find((i) => i.id === id);
      if (target) URL.revokeObjectURL(target.url);
      return prev.filter((i) => i.id !== id);
    });
  };

  const submitPrimary = () => {
    const trimmed = draft.trim();
    if (!trimmed && images.length === 0) return;
    if (thread?.status === 'running') {
      onEnqueueFollowup(trimmed);
    } else {
      onSendTurn(
        trimmed,
        images.map((i) => i.name),
      );
      for (const img of images) URL.revokeObjectURL(img.url);
      setImages([]);
    }
    setDraft('');
  };

  const handleQuickTrackToggle = () => {
    if (!thread) return;
    if (thread.track.track === 'native') {
      onSwitchTrack({
        track: 'external_cli',
        backend: 'codex',
        pool_id: 'pool_codex_oauth',
        model: 'gpt-6.2-astra',
        reasoning_effort: 'max',
      });
    } else {
      onSwitchTrack({
        track: 'native',
        pool_id: 'pool_api_sticky',
        model: 'gpt-5.4',
        reasoning_effort: 'high',
      });
    }
  };

  return (
    <aside className="command-stream" aria-label="统一指挥流">
      <div className="panel-header">
        <div style={{ minWidth: 0 }}>
          <div className="panel-title">指挥流 · Command Stream</div>
          <div
            style={{
              fontSize: 11,
              color: 'var(--vw-text-3)',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              whiteSpace: 'nowrap',
            }}
          >
            {thread ? thread.title : '未选择线程'}
          </div>
        </div>
        {thread && (
          <button
            type="button"
            className="btn btn-secondary"
            style={{ height: 24, fontSize: 11 }}
            title="在 Track A (NativeLoop) 与 Track B (Codex CLI) 间切换并生成 Handoff 摘要"
            onClick={handleQuickTrackToggle}
          >
            <ArrowRightLeft size={12} />
            <span>{thread.track.track === 'native' ? '切至 Codex' : '切至 Native'}</span>
          </button>
        )}
      </div>

      {/* Transcript along active leaf ancestry */}
      <div
        style={{
          flex: 1,
          overflowY: 'auto',
          padding: 10,
          display: 'flex',
          flexDirection: 'column',
          gap: 10,
        }}
      >
        {activeChain.map((node) => {
          const isUser = node.payload.role === 'user';
          const isHandoff = node.payload.role === 'system_handoff';
          return (
            <div
              key={node.id}
              style={{
                padding: '9px 10px',
                borderRadius: 'var(--vw-r-lg)',
                background: isHandoff
                  ? 'var(--vw-sel-weak)'
                  : isUser
                    ? 'var(--vw-raise)'
                    : 'var(--vw-card)',
                border: isHandoff
                  ? '1px dashed var(--vw-sel)'
                  : '1px solid var(--vw-line-1)',
              }}
            >
              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 6,
                  marginBottom: 4,
                  fontSize: 11,
                  color: 'var(--vw-text-3)',
                }}
              >
                <span style={{ fontWeight: 600, color: isUser ? 'var(--vw-sel-2)' : 'var(--vw-text-2)' }}>
                  {isUser ? 'CEO 指令' : isHandoff ? '跨轨道 Handoff' : '执行代理'}
                </span>
                <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                  {node.payload.track_label && (
                    <span className="mono" style={{ fontSize: 10 }}>
                      {node.payload.track_label}
                    </span>
                  )}
                  <button
                    type="button"
                    className="btn btn-ghost"
                    style={{ height: 20, padding: '0 5px', fontSize: 10 }}
                    title="从此节点分叉新线程 (pi-style Fork)"
                    onClick={() => onForkFromNode(node.id)}
                  >
                    <GitFork size={11} />
                    <span>Fork</span>
                  </button>
                </div>
              </div>

              {node.payload.focus_label && (
                <div style={{ marginBottom: 4 }}>
                  <span className="chip chip-amber" style={{ height: 18, fontSize: 10 }}>
                    <Lock size={10} />
                    {node.payload.focus_label}
                  </span>
                </div>
              )}

              <div style={{ whiteSpace: 'pre-wrap', wordBreak: 'break-word' }}>
                {node.payload.text}
              </div>

              {node.payload.image_names && node.payload.image_names.length > 0 && (
                <div style={{ display: 'flex', flexWrap: 'wrap', gap: 4, marginTop: 6 }}>
                  {node.payload.image_names.map((name) => (
                    <span key={name} className="chip">
                      {name}
                    </span>
                  ))}
                </div>
              )}

              {node.payload.worked_steps && node.payload.worked_steps.length > 0 && (
                <WorkedBlocks steps={node.payload.worked_steps} />
              )}

              {(node.payload.tokens_summary || typeof node.payload.cost_usd === 'number') && (
                <div
                  className="mono"
                  style={{
                    marginTop: 6,
                    fontSize: 10,
                    color: 'var(--vw-text-3)',
                    display: 'flex',
                    justifyContent: 'space-between',
                  }}
                >
                  <span>{node.payload.tokens_summary ?? ''}</span>
                  <span>
                    {typeof node.payload.cost_usd === 'number'
                      ? formatUsd(node.payload.cost_usd)
                      : ''}
                  </span>
                </div>
              )}
            </div>
          );
        })}
      </div>

      {/* Followup Queue */}
      {threadFollowups.length > 0 && (
        <div
          style={{
            padding: '6px 10px',
            borderTop: '1px solid var(--vw-line-1)',
            background: 'var(--vw-strip)',
            display: 'flex',
            flexDirection: 'column',
            gap: 4,
          }}
        >
          <span style={{ fontSize: 10, fontWeight: 600, color: 'var(--vw-text-3)' }}>
            追问排队 Followup Queue ({threadFollowups.length})
          </span>
          {threadFollowups.map((item) => (
            <div
              key={item.id}
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 6,
                padding: '3px 6px',
                background: 'var(--vw-card)',
                borderRadius: 'var(--vw-r-sm)',
                border: '1px solid var(--vw-line-1)',
                fontSize: 11,
              }}
            >
              <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                {item.text}
              </span>
              <button
                type="button"
                className="btn btn-ghost"
                style={{ height: 18, padding: '0 4px' }}
                onClick={() => onRemoveFollowup(item.id)}
                aria-label="移除排队追问"
              >
                <Trash2 size={11} />
              </button>
            </div>
          ))}
        </div>
      )}

      {/* Above-composer Subagent & Changed-Files Tray */}
      <div
        style={{
          padding: '6px 10px',
          borderTop: '1px solid var(--vw-line)',
          background: 'var(--vw-panel)',
          display: 'flex',
          flexDirection: 'column',
          gap: 6,
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 6 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
            <button
              type="button"
              className="chip"
              style={{ cursor: 'pointer' }}
              onClick={() => setTrayOpen((v) => !v)}
            >
              <Layers size={11} />
              <span>
                子员工 {childThreads.length} · 改动 {allWrittenTargets.length}
              </span>
            </button>
            {focusLabel && (
              <span className="chip chip-amber">
                <Lock size={10} />
                <span>{focusLabel}</span>
                <button
                  type="button"
                  onClick={onClearFocus}
                  aria-label="解锁上下文"
                  style={{
                    border: 'none',
                    background: 'transparent',
                    cursor: 'pointer',
                    padding: 0,
                    display: 'inline-flex',
                  }}
                >
                  <X size={10} />
                </button>
              </span>
            )}
          </div>
        </div>

        {trayOpen && (
          <div
            style={{
              padding: 8,
              borderRadius: 'var(--vw-r)',
              background: 'var(--vw-strip)',
              border: '1px solid var(--vw-line-1)',
              fontSize: 11,
              display: 'flex',
              flexDirection: 'column',
              gap: 6,
            }}
          >
            <div>
              <strong style={{ color: 'var(--vw-text-2)' }}>活动子员工：</strong>
              {childThreads.length === 0
                ? '暂无'
                : childThreads.map((c) => `${c.role_id} (${c.status})`).join(' · ')}
            </div>
            <div className="mono" style={{ fontSize: 10, color: 'var(--vw-text-3)' }}>
              <strong>已写目标：</strong>
              {allWrittenTargets.length === 0 ? '无' : allWrittenTargets.join(' | ')}
            </div>
          </div>
        )}

        {/* Image previews */}
        {images.length > 0 && (
          <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
            {images.map((img) => (
              <div
                key={img.id}
                style={{
                  position: 'relative',
                  width: 48,
                  height: 48,
                  borderRadius: 'var(--vw-r-sm)',
                  overflow: 'hidden',
                  border: '1px solid var(--vw-line)',
                }}
              >
                <img
                  src={img.url}
                  alt={img.name}
                  style={{ width: '100%', height: '100%', objectFit: 'cover', cursor: 'pointer' }}
                  onClick={() => setLightboxUrl(img.url)}
                />
                <button
                  type="button"
                  aria-label={`移除图片 ${img.name}`}
                  onClick={() => removeImage(img.id)}
                  style={{
                    position: 'absolute',
                    top: 1,
                    right: 1,
                    width: 16,
                    height: 16,
                    borderRadius: '50%',
                    border: 'none',
                    background: 'rgba(10, 11, 14, 0.8)',
                    color: '#fff',
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'center',
                    cursor: 'pointer',
                  }}
                >
                  <X size={10} />
                </button>
              </div>
            ))}
          </div>
        )}

        <textarea
          className="textarea-field"
          rows={3}
          placeholder={
            thread?.status === 'running'
              ? '当前运行中：输入追加指令将加入 Followup 队列...'
              : '向当前部门主控下达指令（Enter 发送，Shift+Enter 换行）...'
          }
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault();
              submitPrimary();
            }
          }}
        />

        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
            <input
              ref={fileInputRef}
              type="file"
              accept="image/*"
              multiple
              style={{ display: 'none' }}
              onChange={(e) => {
                handleAttachFiles(e.target.files);
                e.target.value = '';
              }}
            />
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => fileInputRef.current?.click()}
            >
              <ImagePlus size={13} />
              <span>参考图</span>
            </button>
            <button
              type="button"
              className="btn btn-secondary"
              disabled={!draft.trim()}
              onClick={() => {
                if (!draft.trim()) return;
                onEnqueueFollowup(draft.trim());
                setDraft('');
              }}
            >
              <ListPlus size={13} />
              <span>排队追问</span>
            </button>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
            {thread?.status === 'running' && (
              <button type="button" className="btn btn-danger" onClick={onCancelThread}>
                <Square size={12} />
                <span>中断</span>
              </button>
            )}
            <button type="button" className="btn btn-primary" onClick={submitPrimary}>
              <Send size={12} />
              <span>{thread?.status === 'running' ? '入队' : '发送'}</span>
            </button>
          </div>
        </div>
      </div>

      {lightboxUrl && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          onClick={() => setLightboxUrl(null)}
        >
          <div className="modal-card" onClick={(e) => e.stopPropagation()}>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <span className="panel-title">参考图片预览（Esc 关闭）</span>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => setLightboxUrl(null)}
              >
                <X size={14} />
              </button>
            </div>
            <img
              src={lightboxUrl}
              alt="参考图放大"
              style={{ maxWidth: '82vw', maxHeight: '76vh', objectFit: 'contain' }}
            />
          </div>
        </div>
      )}
    </aside>
  );
}
