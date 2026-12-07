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
  ) => void;
}) {
  if (alerts.length === 0) return null;

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
      {alerts.map((alert) => (
        <div key={alert.key} role="alert" className="inline-attention-card is-ambiguous">
          <div className="inline-attention-head">
            <span className="sdot is-crit" aria-hidden="true" />
            <strong>{alert.title}</strong>
          </div>
          <p className="dim" style={{ fontSize: 11.5, margin: '4px 0 8px' }}>
            {alert.detail}
          </p>
          {alert.attentionId && onResolveAttention ? (
            <div className="action-row">
              <button
                type="button"
                className="btn-ink is-compact"
                onClick={() =>
                  onResolveAttention(alert.attentionId!, '已人工核实结果并解除锁定', {
                    approved: true,
                    verified: true,
                  })
                }
              >
                确认已核实并解除锁定
              </button>
              <button
                type="button"
                className="btn-ghost is-compact"
                onClick={() =>
                  onResolveAttention(alert.attentionId!, '已确认未生效并解除锁定', {
                    approved: false,
                    verified: false,
                  })
                }
              >
                确认未生效
              </button>
            </div>
          ) : (
            <p className="dim" style={{ fontSize: 11, margin: 0 }}>
              已阻断自动重试，请人工核实媒体产物后再处置。
            </p>
          )}
        </div>
      ))}
    </div>
  );
}
