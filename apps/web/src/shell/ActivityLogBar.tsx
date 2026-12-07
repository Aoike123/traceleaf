/**
 * Collapsible single-line activity log bar for CEO Dispatch & Code Studio runtime traces.
 */
import { useState } from 'react';
import { ChevronIcon } from './Icons.tsx';

export interface ActivityLogBarProps {
  lines: string[];
  onClear: () => void;
}

export function ActivityLogBar({ lines, onClear }: ActivityLogBarProps) {
  const [expanded, setExpanded] = useState(false);

  if (lines.length === 0) return null;
  const latest = lines[lines.length - 1];

  return (
    <div className="activity-bar mono">
      <div className="activity-bar-head">
        <button
          type="button"
          className="activity-bar-toggle"
          aria-expanded={expanded}
          onClick={() => setExpanded((v) => !v)}
        >
          <span
            style={{
              display: 'inline-flex',
              transform: expanded ? 'rotate(90deg)' : 'none',
              transition: 'transform .15s var(--ease)',
            }}
          >
            <ChevronIcon className="chev" size={11} />
          </span>
          <span style={{ flex: 'none' }}>事件流 · {lines.length}</span>
          <span className="ellipsis">{latest}</span>
        </button>
        <button type="button" className="quiet-btn" style={{ minWidth: 24, minHeight: 24, height: 24 }} onClick={onClear}>
          清空
        </button>
      </div>
      {expanded && (
        <div className="activity-bar-list">
          {lines.map((line, i) => (
            <div key={i}>{line}</div>
          ))}
        </div>
      )}
    </div>
  );
}
