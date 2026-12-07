import { useState } from 'react';
import type { AttentionItem } from '../contracts/os.ts';
import { buildAmbiguousResolutionPayload } from '../lib/bridge/attention-cards.ts';

export interface InlineAttentionCardsProps {
  items: readonly AttentionItem[];
  onResolve?: (
    id: string,
    decision: string,
    payload?: Record<string, unknown>,
  ) => Promise<{ ok: boolean; error?: string }> | void;
  compactText?: boolean;
}

export function InlineAttentionCards({
  items,
  onResolve,
  compactText = false,
}: InlineAttentionCardsProps) {
  const [busyId, setBusyId] = useState<string | null>(null);
  const [errorById, setErrorById] = useState<
    Record<string, { message: string; decision: string; payload: Record<string, unknown> }>
  >({});

  if (items.length === 0) return null;

  const submitResolve = async (id: string, decision: string, payload: Record<string, unknown>) => {
    if (!onResolve || busyId) return;
    setBusyId(id);
    try {
      const res = await onResolve(id, decision, payload);
      if (res && typeof res === 'object' && !res.ok) {
        setErrorById((prev) => ({
          ...prev,
          [id]: { message: res.error || '提交确认失败，请重试', decision, payload },
        }));
      } else {
        setErrorById((prev) => {
          if (!(id in prev)) return prev;
          const next = { ...prev };
          delete next[id];
          return next;
        });
      }
    } finally {
      setBusyId(null);
    }
  };

  return (
    <>
      {items.map((item) => {
        const isAmbiguous = item.kind === 'ambiguous_alert';
        const failed = errorById[item.id];
        return (
          <div
            key={item.id}
            role="alert"
            className={`inline-attention-card ${isAmbiguous ? 'is-ambiguous' : ''}`}
          >
            <div className="inline-attention-head">
              <span
                className={`sdot ${isAmbiguous ? 'is-crit' : 'is-warn'}`}
                aria-hidden="true"
              />
              <strong>
                {typeof item.payload_json?.title === 'string' && item.payload_json.title
                  ? item.payload_json.title
                  : isAmbiguous
                    ? '待核实（已阻断自动重试）'
                    : '待人工确认'}
              </strong>
              {isAmbiguous && (
                <span className="attribution-pill">状态未明 · 已锁定</span>
              )}
            </div>
            <p className="dim" style={{ fontSize: compactText ? 11.5 : 12, margin: '4px 0 8px' }}>
              {item.summary}
            </p>
            <div className="action-row">
              <button
                type="button"
                className="btn-ink is-compact"
                disabled={busyId === item.id}
                onClick={() =>
                  void submitResolve(
                    item.id,
                    isAmbiguous ? '已人工核实供应商状态并确认已计费完成' : '已确认放行继续',
                    isAmbiguous
                      ? buildAmbiguousResolutionPayload('billed')
                      : { approved: true, verified: true, decision: 'approved' },
                  )
                }
              >
                {isAmbiguous ? '确认已计费并解除锁定' : '批准继续'}
              </button>
              <button
                type="button"
                className="btn-ghost is-compact"
                disabled={busyId === item.id}
                onClick={() =>
                  void submitResolve(
                    item.id,
                    isAmbiguous ? '已人工核实未扣费并确认作废' : '已拒绝取消',
                    isAmbiguous
                      ? buildAmbiguousResolutionPayload('not_billed')
                      : { approved: false, verified: false, decision: 'rejected' },
                  )
                }
              >
                {isAmbiguous ? '确认未扣费' : '驳回'}
              </button>
            </div>
            {failed && (
              <div className="error-banner" role="alert" style={{ marginTop: 8 }}>
                <span>{failed.message}</span>
                <button
                  type="button"
                  className="btn-inst is-compact"
                  disabled={busyId === item.id}
                  onClick={() => void submitResolve(item.id, failed.decision, failed.payload)}
                >
                  重试
                </button>
              </div>
            )}
          </div>
        );
      })}
    </>
  );
}
