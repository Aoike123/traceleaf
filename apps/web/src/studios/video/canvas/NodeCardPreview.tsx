import type { CanvasNode } from '../../../contracts/video-studio.ts';
import { VIDEO_NODE_KIND_META } from '../../../lib/studio-options.ts';

export interface NodeCardPreviewProps {
  node: CanvasNode;
  mediaUrl?: string;
  excerpt?: string;
}

export function NodeCardPreview({ node, mediaUrl, excerpt }: NodeCardPreviewProps) {
  if (node.kind === 'image' || node.kind === 'video') {
    return (
      <div className="vw-node-media-box">
        {mediaUrl ? (
          node.kind === 'video' && !mediaUrl.startsWith('data:image/svg+xml') ? (
            <video src={mediaUrl} muted playsInline preload="metadata" />
          ) : (
            <img src={mediaUrl} alt={node.label} draggable={false} />
          )
        ) : (
          <div
            style={{
              padding: 12,
              textAlign: 'center',
              color: 'var(--vw-text-3)',
              fontSize: 11.5,
            }}
          >
            <div style={{ color: 'var(--vw-text-2)', fontWeight: 500, marginBottom: 4 }}>
              {node.kind === 'video' ? '视频素材' : '参考画面'}
            </div>
            <div>{node.summary || node.asset}</div>
          </div>
        )}
      </div>
    );
  }

  if (node.kind === 'voice' || node.kind === 'audio') {
    const bars = [0.35, 0.72, 0.55, 0.9, 0.62, 0.4, 0.85, 0.68, 0.45, 0.78, 0.92, 0.52, 0.66, 0.4, 0.74, 0.48];
    return (
      <div className="vw-node-body" style={{ justifyContent: 'space-between' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 6 }}>
          <span className="vw-badge is-ok">
            {node.kind === 'voice' ? '旁白配音' : '音频素材'}
          </span>
          {node.durationSec !== undefined && (
            <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-2)' }}>
              {`${node.durationSec.toFixed(1)}s`}
            </span>
          )}
        </div>
        <div className="vw-wave" aria-hidden="true">
          {bars.map((v, i) => (
            <i
              key={i}
              className={i < 10 ? 'is-played' : ''}
              style={{ height: `${Math.round(v * 100)}%` }}
            />
          ))}
        </div>
        <div style={{ fontSize: 11.5, color: 'var(--vw-text-2)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
          {node.summary || node.asset}
        </div>
      </div>
    );
  }

  if (node.kind === 'composition') {
    return (
      <div className="vw-node-body" style={{ justifyContent: 'space-between' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 6 }}>
          <span className="vw-badge is-warn">主成片合成</span>
          <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-sel-2)' }}>
            {`${(node.durationSec ?? 0).toFixed(1)}s`}
          </span>
        </div>
        <div
          style={{
            height: 52,
            borderRadius: 'var(--vw-r-sm)',
            background: 'var(--vw-monitor)',
            border: '1px solid var(--vw-line-1)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            gap: 6,
            padding: '0 8px',
          }}
        >
          <span style={{ flex: 1, height: 14, borderRadius: 'var(--vw-r-hair)', background: 'rgba(229, 154, 56, 0.25)', border: '1px solid rgba(229, 154, 56, 0.5)' }} />
          <span style={{ flex: 1.4, height: 14, borderRadius: 'var(--vw-r-hair)', background: 'rgba(56, 163, 157, 0.25)', border: '1px solid rgba(56, 163, 157, 0.45)' }} />
          <span style={{ flex: 0.9, height: 14, borderRadius: 'var(--vw-r-hair)', background: 'rgba(236, 238, 235, 0.14)', border: '1px solid rgba(255, 255, 255, 0.2)' }} />
        </div>
        <div style={{ fontSize: 11.5, color: 'var(--vw-text-2)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
          {node.summary || node.asset}
        </div>
      </div>
    );
  }

  return (
    <div className="vw-node-body">
      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 6 }}>
        <span className="vw-badge">{VIDEO_NODE_KIND_META[node.kind].label}</span>
        {node.wordCount !== undefined && (
          <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
            {`${node.wordCount} 字`}
          </span>
        )}
      </div>
      <div
        style={{
          fontSize: 12,
          lineHeight: '17px',
          color: 'var(--vw-text-2)',
          overflow: 'hidden',
          display: '-webkit-box',
          WebkitLineClamp: 4,
          WebkitBoxOrient: 'vertical',
        }}
      >
        {excerpt || node.summary || node.asset}
      </div>
    </div>
  );
}
