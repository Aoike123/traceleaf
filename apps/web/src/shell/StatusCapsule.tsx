import type { ExecutionTrack } from '../contracts/os.ts';
import { formatUsd } from '../lib/telemetry-math.ts';

interface StatusCapsuleProps {
  track: ExecutionTrack | undefined;
  contextPercent: number;
  tokPerSec: number | null;
  deliverableCostUsd: number;
  kernelConnected: boolean;
}

export function StatusCapsule({
  track,
  contextPercent,
  tokPerSec,
  deliverableCostUsd,
  kernelConnected,
}: StatusCapsuleProps) {
  const trackLabel = !track
    ? '未选线程'
    : track.track === 'native'
      ? `Track A · ${track.model}`
      : `Track B (${track.backend}) · ${track.model ?? 'default'}`;

  return (
    <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexShrink: 0 }}>
      <div
        className="chip mono"
        title="当前轨道/端点 · 上下文% · 流式吞吐 · 本交付物累计成本"
        style={{ gap: 8, height: 26, background: 'var(--vw-card)' }}
      >
        <span style={{ color: 'var(--vw-sel-2)' }}>{trackLabel}</span>
        <span style={{ color: 'var(--vw-line)' }}>|</span>
        <span>ctx {contextPercent.toFixed(0)}%</span>
        <span style={{ color: 'var(--vw-line)' }}>|</span>
        <span>{tokPerSec != null ? `${tokPerSec.toFixed(1)} tok/s` : '— tok/s'}</span>
        <span style={{ color: 'var(--vw-line)' }}>|</span>
        <span>{formatUsd(deliverableCostUsd)}</span>
      </div>
      <span
        className={`chip ${kernelConnected ? 'chip-ok' : 'chip-amber'}`}
        title={
          kernelConnected
            ? '已接入 Tauri v2 Rust OS 内核'
            : '浏览器交互预览态（Rust OS 内核待链接 MSVC 后在 Tauri 中启用）'
        }
      >
        {kernelConnected ? 'Rust 内核' : '预览态 · 未连 Rust 内核'}
      </span>
    </div>
  );
}
