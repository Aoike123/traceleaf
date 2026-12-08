import type { CompositionTrack } from '../../../contracts/video-studio.ts';
import { MoreHorizontalIcon, MuteIcon, VolumeIcon } from '../../../shell/Icons.tsx';
import type { MultiTrackTimelineProps } from './MultiTrackTimeline.tsx';

export function TimelineTrackHeader({ track, onToggleTrackFlag, onMenu, menuOpen }: {
  track: CompositionTrack;
  onToggleTrackFlag: MultiTrackTimelineProps['onToggleTrackFlag'];
  onMenu: (x: number, y: number, trigger: HTMLElement) => void;
  menuOpen: boolean;
}) {
  return (
    <div
      className={`vw-dir-th${track.hidden || track.muted ? ' is-off' : ''}`}
      onContextMenu={(e) => {
        e.preventDefault();
        const trigger = Array.from(e.currentTarget.querySelectorAll('button')).find(b => b.getClientRects().length);
        onMenu(e.clientX, e.clientY, trigger ?? e.currentTarget);
      }}
    >
      <span
        className="vw-dir-th-bar"
        style={{ background: track.color ?? 'var(--vw-text-3)' }}
      />
      <span title={track.label}
        style={{
          flex: 1,
          minWidth: 0,
          overflow: 'hidden',
          textOverflow: 'ellipsis',
          whiteSpace: 'nowrap',
          fontSize: 12,
          color: track.hidden ? 'var(--vw-text-3)' : 'var(--vw-text)',
        }}
      >
        {track.label}
      </span>
      <button
        type="button"
        className={`vw-btn vw-btn-ghost${track.muted ? ' is-active' : ''}`}
        style={{
          minWidth: 24,
          height: 24,
          padding: '0 4px',
          fontSize: 11,
          color: track.muted ? 'var(--vw-err)' : undefined,
        }}
        aria-label="轨道静音"
        aria-pressed={Boolean(track.muted)}
        title="轨道静音"
        onClick={() => onToggleTrackFlag(track.id, 'muted')}
      >
        {track.muted ? <MuteIcon size={12} /> : <VolumeIcon size={12} />}
      </button>
      <button
        type="button"
        className={`vw-btn vw-btn-ghost${track.hidden ? ' is-active' : ''}`}
        style={{
          minWidth: 24,
          height: 24,
          padding: '0 4px',
          fontSize: 11,
          color: track.hidden ? 'var(--vw-warn)' : undefined,
        }}
        aria-label="隐藏轨道画面"
        aria-pressed={Boolean(track.hidden)}
        title="隐藏轨道画面"
        onClick={() => onToggleTrackFlag(track.id, 'hidden')}
      >
        <svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true">
          <path
            d="M1.5 8s2.4-4 6.5-4 6.5 4 6.5 4-2.4 4-6.5 4-6.5-4-6.5-4Z"
            stroke="currentColor"
            strokeWidth="1.4"
          />
          <circle cx="8" cy="8" r="1.8" fill="currentColor" />
          {track.hidden && (
            <path d="M2.5 13.5 13.5 2.5" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
          )}
        </svg>
      </button>
      <button
        type="button"
        className={`vw-btn vw-btn-ghost${track.locked ? ' is-active' : ''}`}
        style={{
          minWidth: 24,
          height: 24,
          padding: '0 4px',
          fontSize: 11,
          color: track.locked ? 'var(--vw-sel-2)' : undefined,
        }}
        aria-label="锁定轨道防止误拖"
        aria-pressed={Boolean(track.locked)}
        title="锁定轨道防止误拖"
        onClick={() => onToggleTrackFlag(track.id, 'locked')}
      >
        <svg width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true">
          <rect x="3" y="7" width="10" height="7" rx="1.5" stroke="currentColor" strokeWidth="1.4" />
          <path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2" stroke="currentColor" strokeWidth="1.4" />
        </svg>
      </button>
      <button type="button" className="vw-btn vw-btn-ghost vw-track-menu-trigger"
        aria-label={`${track.label} · 轨道菜单`} aria-haspopup="menu" aria-expanded={menuOpen}
        onClick={e => {
          e.stopPropagation();
          const rect = e.currentTarget.getBoundingClientRect();
          onMenu(rect.left, rect.bottom, e.currentTarget);
        }}>
        <MoreHorizontalIcon size={14} />
      </button>
    </div>
  );
}
