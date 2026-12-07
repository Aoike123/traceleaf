/**
 * 26px Optical Cue Strip & Tabular-Nums Timecode Formatters (`MM:SS.d` / `HH:MM:SS:FF`).
 */
import { useOptionalShellNavigation } from '../../../app/contexts/ShellNavigationContext.tsx';
import type { VideoFocusSelection, VideoModeTab } from '../../../contracts/video-studio.ts';
import { ChevronIcon, CloseIcon } from '../../../shell/Icons.tsx';

export type TimecodeFormat = 'auto' | 'smpte' | 'ruler' | 'voice';

export function formatTimecode(
  secondsRaw: number,
  fps = 30,
  mode: TimecodeFormat = 'auto',
): string {
  const s = Number.isFinite(secondsRaw) ? Math.max(0, secondsRaw) : 0;
  if (mode === 'ruler') {
    const mins = Math.floor(s / 60);
    const secs = Math.floor(s % 60);
    return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}`;
  }
  if (mode === 'smpte' || (mode === 'auto' && s >= 3600)) {
    const safeFps = Math.max(1, Math.round(fps));
    const totalFrames = Math.floor(s * safeFps + 1e-6);
    const frames = totalFrames % safeFps;
    const totalSec = Math.floor(totalFrames / safeFps);
    const secs = totalSec % 60;
    const mins = Math.floor(totalSec / 60) % 60;
    const hrs = Math.floor(totalSec / 3600);
    return `${String(hrs).padStart(2, '0')}:${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}:${String(frames).padStart(2, '0')}`;
  }
  const tenths = Math.floor((s * 10 + 1e-6) % 10);
  const totalSec = Math.floor(s + 1e-6);
  const secs = totalSec % 60;
  const mins = Math.floor(totalSec / 60);
  return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}.${tenths}`;
}

export interface OpticalCueStripProps {
  mode: VideoModeTab;
  playheadSec: number;
  durationSec: number;
  targetDurationSec: number;
  fps: number;
  focusedSelection: VideoFocusSelection | null;
  dirtyMessage?: string | null;
  statusText?: string | null;
  drawerCollapsed?: boolean;
  onToggleDrawer?: () => void;
  onClearSelection: () => void;
  onJumpToMode?: (mode: VideoModeTab) => void;
}

const MODE_HINT: Record<VideoModeTab, string> = {
  canvas: '画布 · 拖拽连线建立派生关系，双击卡片进入编辑',
  director: '导演台 · 空格播放 · J/K/L 变速 · S 分割片段',
};

export function OpticalCueStrip({
  mode,
  playheadSec,
  durationSec,
  targetDurationSec,
  fps,
  focusedSelection,
  dirtyMessage,
  statusText,
  drawerCollapsed,
  onToggleDrawer,
  onClearSelection,
}: OpticalCueStripProps) {
  const shellNav = useOptionalShellNavigation();
  const effectiveDuration = durationSec > 0 ? durationSec : targetDurationSec;
  const budgetOver = targetDurationSec > 0 && effectiveDuration > targetDurationSec + 0.05;

  return (
    <div className="vw-cue-strip" role="status" aria-live="polite">
      <div className="vw-cue-left">
        {onToggleDrawer && (
          <>
            <button
              type="button"
              className="btn-ghost is-compact"
              onClick={onToggleDrawer}
              aria-pressed={!drawerCollapsed}
              title={drawerCollapsed ? '展开左侧项目文件树' : '收起左侧项目文件树'}
            >
              <span>项目文件</span>
              <ChevronIcon size={10} />
            </button>
            <span aria-hidden="true" style={{ color: 'var(--vw-line)' }}>
              |
            </span>
          </>
        )}
        <span className="vw-cue-tc" title="当前时码">
          {formatTimecode(playheadSec, fps, 'auto')}
        </span>
        <span aria-hidden="true" style={{ color: 'var(--vw-line)' }}>
          |
        </span>
        {focusedSelection ? (
          <span
            className="vw-cue-lock"
            title={`已锁定上下文：${focusedSelection.label}（按 Esc 解除）`}
          >
            <span className="vw-cue-lock-dot" />
            <span style={{ overflow: 'hidden', textOverflow: 'ellipsis' }}>
              已锁定 · {focusedSelection.label}
            </span>
            <button
              type="button"
              className="vw-cue-lock-close"
              onClick={onClearSelection}
              aria-label="解除上下文锁定"
            >
              <CloseIcon size={10} />
            </button>
          </span>
        ) : (
          <span className="vw-cue-lock is-idle">
            <span className="vw-cue-lock-dot" />
            <span>未锁定对象</span>
          </span>
        )}
        <span
          className="vw-cue-hint"
          style={{
            overflow: 'hidden',
            textOverflow: 'ellipsis',
            whiteSpace: 'nowrap',
            color: 'var(--vw-text-3)',
          }}
        >
          {statusText || MODE_HINT[mode]}
        </span>
      </div>

      <div className="vw-cue-right">
        {shellNav && (
          <button
            type="button"
            className="btn-ghost is-compact"
            aria-pressed={shellNav.isFocusMode}
            aria-keyshortcuts="Shift+Backslash"
            title="切换专注模式 (Shift+\)"
            onClick={shellNav.toggleFocusMode}
          >
            {shellNav.isFocusMode ? '退出专注' : '专注'}
          </button>
        )}
        {dirtyMessage && (
          <span className="vw-badge is-warn" style={{ height: 18 }}>
            {dirtyMessage}
          </span>
        )}
        <span className="vw-cue-tc" title="成片时长 / 目标时长预算">
          成片{' '}
          <strong style={{ color: budgetOver ? 'var(--vw-warn)' : 'var(--vw-text)' }}>
            {formatTimecode(effectiveDuration, fps, 'auto')}
          </strong>{' '}
          / {formatTimecode(targetDurationSec, fps, 'auto')}
        </span>
      </div>
    </div>
  );
}
