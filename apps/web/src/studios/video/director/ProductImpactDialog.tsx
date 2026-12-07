/**
 * Inline pre-flight review for stale nodes.
 * Offers explicit creator decisions: `保留现版` (`keep_current`) or `忽略并允许导出` (`waive`).
 */
import type { StaleNodeNotice } from '../state/useVideoWorkspace.ts';

export interface ProductImpactDialogProps {
  open: boolean;
  staleNodes: StaleNodeNotice[];
  busy?: boolean;
  onLocateNode?: (nodeId: string) => void;
  onConfirmDecision: (decision: 'keep_current' | 'waive', nodeIds: string[]) => void;
  onClose: () => void;
}

export function ProductImpactDialog({
  open,
  staleNodes,
  busy = false,
  onLocateNode,
  onConfirmDecision,
  onClose,
}: ProductImpactDialogProps) {
  if (!open) return null;
  return (
    <section aria-label="上游素材变更影响预检" style={{ display: 'grid', gap: 8 }}>
      <div
        style={{
          padding: '10px 12px',
          borderRadius: 'var(--vw-r)',
          border: '1px solid rgba(229, 154, 56, 0.42)',
          background: 'var(--vw-warn-weak)',
          color: 'var(--vw-sel-2)',
          fontSize: 12.5,
        }}
      >
        检测到以下合成产物的上游文稿、配音或画面素材在最近一次合成后发生了变更。你可以选择保留当前成片版本，或先忽略提醒继续导出。
      </div>

      <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
        {staleNodes.map((item) => (
          <div
            key={item.nodeId}
            style={{
              padding: '10px 12px',
              borderRadius: 'var(--vw-r)',
              border: '1px solid var(--vw-line)',
              background: 'var(--vw-card)',
              display: 'flex',
              flexDirection: 'column',
              gap: 10,
            }}
          >
            <div style={{ display: 'flex', flexDirection: 'column', gap: 3, minWidth: 0 }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <strong style={{ fontSize: 13, color: 'var(--vw-text)' }}>{item.label}</strong>
                <span className="vw-badge is-warn">待核对</span>
              </div>
              <span style={{ fontSize: 12, color: 'var(--vw-text-2)' }}>{item.reason}</span>
              <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                {item.asset}
              </span>
            </div>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 4 }}>
              {onLocateNode && (
                <button type="button" className="vw-btn" onClick={() => onLocateNode(item.nodeId)}>
                  定位画布
                </button>
              )}
              <button type="button" className="vw-btn" disabled={busy} onClick={() => onConfirmDecision('keep_current', [item.nodeId])}>
                保留现版
              </button>
              <button type="button" className="vw-btn" disabled={busy} onClick={() => onConfirmDecision('waive', [item.nodeId])}>
                本次豁免
              </button>
            </div>
          </div>
        ))}
      </div>
      <button type="button" className="vw-btn" onClick={onClose}>收起核对</button>
    </section>
  );
}
