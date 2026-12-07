import { useState } from 'react';
import { buildAmbiguousResolutionPayload } from '../../../lib/bridge/attention-cards.ts';
import {
  collectAmbiguousMediaAlerts,
  type AmbiguousMediaAlertCardData,
} from './ambiguousAlerts.ts';

export { collectAmbiguousMediaAlerts, type AmbiguousMediaAlertCardData };

export function AmbiguousMediaAlertCards({
  alerts,
  onResolveAttention,
}: {
  alerts: readonly AmbiguousMediaAlertCardData[];
  onResolveAttention?: (
    id: string,
    decision: string,
    payload?: Record<string, unknown>,
  ) => Promise<{ ok: boolean; error?: string }> | void;
}) {
  const [busyId, setBusyId] = useState<string | null>(null);
  const [errorById, setErrorById] = useState<Record<string, { message: string; decision: string; payload: Record<string, unknown> }>>({});

  if (alerts.length === 0) return null;

  const submitResolve = async (id: string, decision: string, payload: Record<string, unknown>) => {
    if (!onResolveAttention || busyId) return;
    setBusyId(id);
    try {
      const res = await onResolveAttention(id, decision, payload);
      if (res && typeof res === 'object' && !res.ok) {
        setErrorById((prev) => ({
          ...prev,
          [id]: { message: res.error || '核实确认失败，请重试', decision, payload },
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
    <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
      {alerts.map((alert) => {
        const failed = alert.attentionId ? errorById[alert.attentionId] : undefined;
        return (
          <div key={alert.key} role="alert" className="inline-attention-card is-ambiguous">
            <div className="inline-attention-head">
              <span className="sdot is-crit" aria-hidden="true" />
              <strong>{alert.title}</strong>
            </div>
            <p className="dim" style={{ fontSize: 11.5, margin: '4px 0 8px' }}>
              {alert.detail}
            </p>
            {alert.attentionId && onResolveAttention ? (
              <>
                <div className="action-row">
                  <button
                    type="button"
                    className="btn-ink is-compact"
                    disabled={busyId === alert.attentionId}
                    onClick={() =>
                      void submitResolve(
                        alert.attentionId!,
                        '已人工核实供应商状态并确认已计费完成',
                        buildAmbiguousResolutionPayload('billed'),
                      )
                    }
                  >
                    确认已计费完成并解除锁定
                  </button>
                  <button
                    type="button"
                    className="btn-ghost is-compact"
                    disabled={busyId === alert.attentionId}
                    onClick={() =>
                      void submitResolve(
                        alert.attentionId!,
                        '已人工核实未扣费并确认作废',
                        buildAmbiguousResolutionPayload('not_billed'),
                      )
                    }
                  >
                    确认未扣费
                  </button>
                </div>
                {failed && (
                  <div className="error-banner" role="alert" style={{ marginTop: 8 }}>
                    <span>{failed.message}</span>
                    <button
                      type="button"
                      className="btn-inst is-compact"
                      disabled={busyId === alert.attentionId}
                      onClick={() => void submitResolve(alert.attentionId!, failed.decision, failed.payload)}
                    >
                      重试
                    </button>
                  </div>
                )}
              </>
            ) : (
              <p className="dim" style={{ fontSize: 11, margin: 0 }}>
                已阻断自动重试，请人工核实媒体产物后再处置。
              </p>
            )}
          </div>
        );
      })}
    </div>
  );
}
