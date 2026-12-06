import { AlertTriangle, Check, ChevronDown, ChevronUp, GitMerge, ShieldAlert, X } from 'lucide-react';
import { useState } from 'react';
import type { AttentionItem, AttentionKind } from '../contracts/os.ts';

interface AttentionBarProps {
  items: AttentionItem[];
  onResolve: (id: string, decision: string, note?: string) => void;
  onJumpThread: (threadId: string, studioId: 'video' | 'code') => void;
}

const KIND_LABELS: Record<AttentionKind, string> = {
  approval: '审批',
  ask_user: '提问',
  phase_gate: '阶段门禁',
  ambiguous_alert: '媒体熔断',
  merge_conflict: '合流冲突',
};

export function AttentionBar({ items, onResolve, onJumpThread }: AttentionBarProps) {
  const [expanded, setExpanded] = useState(false);
  const [replyByItem, setReplyByItem] = useState<Record<string, string>>({});

  const pending = items
    .filter((i) => i.status === 'pending')
    .sort((a, b) => b.priority - a.priority);

  if (pending.length === 0) {
    return (
      <div className="chip chip-ok" title="CEO 收件箱清空">
        <Check size={12} strokeWidth={1.8} />
        <span>CEO 待办 0</span>
      </div>
    );
  }

  const top = pending[0];

  return (
    <div style={{ position: 'relative', flex: 1, minWidth: 0 }}>
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          gap: 8,
          minWidth: 0,
        }}
      >
        <button
          type="button"
          className={`btn ${top.kind === 'ambiguous_alert' ? 'btn-danger' : 'btn-secondary'}`}
          style={{ height: 26, maxWidth: '100%' }}
          onClick={() => setExpanded((v) => !v)}
          aria-expanded={expanded}
        >
          {top.kind === 'ambiguous_alert' ? (
            <ShieldAlert size={13} strokeWidth={1.8} />
          ) : (
            <AlertTriangle size={13} strokeWidth={1.8} />
          )}
          <span className="mono">CEO 待办 {pending.length}</span>
          <span
            style={{
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              whiteSpace: 'nowrap',
              maxWidth: 340,
            }}
          >
            [{KIND_LABELS[top.kind]}] {top.summary}
          </span>
          {expanded ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
        </button>
      </div>

      {expanded && (
        <div
          role="region"
          aria-label="CEO 待办收件箱"
          style={{
            position: 'absolute',
            top: 34,
            left: 0,
            width: 'min(680px, 88vw)',
            maxHeight: '65vh',
            overflowY: 'auto',
            zIndex: 'var(--vw-z-sheet-drawer)',
            background: 'var(--vw-panel)',
            border: '1px solid var(--vw-control-bd)',
            borderRadius: 'var(--vw-r-lg)',
            boxShadow: 'var(--vw-shadow-sm)',
            padding: 12,
            display: 'flex',
            flexDirection: 'column',
            gap: 10,
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
            <span className="panel-title">CEO 收件箱 · {pending.length} 项待拍板</span>
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => setExpanded(false)}
              aria-label="关闭待办抽屉"
            >
              <X size={14} />
            </button>
          </div>

          {pending.map((item) => (
            <div
              key={item.id}
              className="card-specimen"
              style={{
                padding: 10,
                borderColor:
                  item.kind === 'ambiguous_alert' ? 'var(--vw-err)' : 'var(--vw-line)',
              }}
            >
              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 8,
                  marginBottom: 6,
                }}
              >
                <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                  <span
                    className={`chip ${
                      item.kind === 'ambiguous_alert'
                        ? 'chip-err'
                        : item.kind === 'phase_gate'
                          ? 'chip-amber'
                          : ''
                    }`}
                  >
                    {KIND_LABELS[item.kind]}
                  </span>
                  <span className="chip">{item.studio_id === 'video' ? '视频部' : '代码部'}</span>
                  <span className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                    P{item.priority}
                  </span>
                </div>
                <button
                  type="button"
                  className="btn btn-ghost"
                  onClick={() => {
                    onJumpThread(item.thread_id, item.studio_id);
                    setExpanded(false);
                  }}
                >
                  定位线程
                </button>
              </div>

              <div style={{ fontWeight: 500, marginBottom: 6 }}>{item.summary}</div>
              <pre
                className="mono"
                style={{
                  margin: '0 0 8px',
                  padding: '6px 8px',
                  fontSize: 11,
                  background: 'var(--vw-stage)',
                  borderRadius: 'var(--vw-r-sm)',
                  border: '1px solid var(--vw-line-1)',
                  whiteSpace: 'pre-wrap',
                }}
              >
                {JSON.stringify(item.payload_json, null, 2)}
              </pre>

              <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                {item.kind === 'ask_user' && (
                  <input
                    className="input-field"
                    style={{ flex: 1, minWidth: 180 }}
                    placeholder="输入给执行线程的答复..."
                    value={replyByItem[item.id] ?? ''}
                    onChange={(e) =>
                      setReplyByItem((prev) => ({ ...prev, [item.id]: e.target.value }))
                    }
                  />
                )}
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => onResolve(item.id, 'approve', replyByItem[item.id])}
                >
                  <Check size={13} />
                  <span>
                    {item.kind === 'ambiguous_alert'
                      ? '已核对账单并解除熔断'
                      : item.kind === 'merge_conflict'
                        ? '确认合流审阅'
                        : '批准放行'}
                  </span>
                </button>
                {item.kind !== 'ambiguous_alert' && (
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => onResolve(item.id, 'reject')}
                  >
                    <GitMerge size={13} />
                    <span>打回重做</span>
                  </button>
                )}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
