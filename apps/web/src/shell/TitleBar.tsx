/**
 * Single 40px Meridian TitleBar: breadcrumb on left, contextual Video Canvas/Director
 * switcher in center when activeSpace === 'video', and global actions on right.
 */
import type { SpaceId } from '../contracts/os.ts';
import type { VideoModeTab } from '../contracts/video-studio.ts';
import { t, type Locale } from '../lib/i18n.ts';
import { ExportIcon, PanelRightIcon, ZoomIcon } from './Icons.tsx';

export interface TitleBarProps {
  crumbRoot: string;
  crumbCurrent: string;
  activeSpace: SpaceId;
  videoMode: VideoModeTab;
  onChangeVideoMode: (mode: VideoModeTab) => void;
  videoFrozen?: boolean;
  videoStaleCount?: number;
  onOpenVideoExport?: () => void;
  parallelCount: number;
  pendingCount: number;
  costUsd: number;
  lang: Locale;
  rightCollapsed: boolean;
  onToggleRight: () => void;
  onOpenInbox: () => void;
  onOpenLive: () => void;
  onOpenOverview: () => void;
  onOpenPalette: () => void;
}

export function TitleBar({
  crumbRoot,
  crumbCurrent,
  activeSpace,
  videoMode,
  onChangeVideoMode,
  videoFrozen = false,
  videoStaleCount = 0,
  onOpenVideoExport,
  parallelCount,
  pendingCount,
  costUsd,
  lang,
  rightCollapsed,
  onToggleRight,
  onOpenInbox,
  onOpenLive,
  onOpenOverview,
  onOpenPalette,
}: TitleBarProps) {
  const isVideo = activeSpace === 'video';

  return (
    <header className="titlebar">
      <div className="tb-left">
        <span className="tb-brand-dot" aria-hidden="true" />
        <div className="tb-crumb ellipsis">
          <span>{crumbRoot}</span>
          <span aria-hidden="true">/</span>
          <strong className="ellipsis">{crumbCurrent}</strong>
        </div>
      </div>

      {isVideo && (
        <div className="tb-center">
          <div className="tb-video-seg" role="tablist" aria-label="视频工作台视图">
            {(
              [
                ['canvas', t(lang, 'video.modeCanvas')],
                ['director', t(lang, 'video.modeDirector')],
              ] as ReadonlyArray<readonly [VideoModeTab, string]>
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                role="tab"
                aria-selected={videoMode === id}
                className="tb-video-seg-btn"
                onClick={() => onChangeVideoMode(id)}
              >
                {label}
              </button>
            ))}
          </div>
          {onOpenVideoExport && (
            <button
              type="button"
              className="btn-cta-final is-compact"
              disabled={videoFrozen}
              onClick={onOpenVideoExport}
              title={
                videoFrozen
                  ? '账号已暂停'
                  : videoStaleCount > 0
                    ? `打开成片导出队列（${videoStaleCount} 处素材已变更待重烘）`
                    : '打开成片导出队列'
              }
            >
              <ExportIcon size={12} />
              <span>{videoFrozen ? '账号已暂停' : '导出成片'}</span>
              {!videoFrozen && videoStaleCount > 0 && (
                <span className="sdot is-warn" aria-hidden="true" title={`${videoStaleCount} 处待更新`} />
              )}
            </button>
          )}
        </div>
      )}

      <div className="tb-right">
        <button
          type="button"
          className="tb-chip is-clickable"
          onClick={onOpenPalette}
          title={`${t(lang, 'titlebar.quickJump')} (Ctrl+K)`}
        >
          <ZoomIcon size={11} />
          <span>{t(lang, 'titlebar.quickJump')}</span>
          <span className="tb-kbd">⌘K</span>
        </button>

        <button
          type="button"
          className="tb-chip num is-clickable"
          onClick={onOpenLive}
          title={t(lang, 'titlebar.openLive')}
        >
          <span className="ring-pulse" aria-hidden="true" />
          <span>
            {parallelCount} {t(lang, 'titlebar.parallel')}
          </span>
        </button>

        <button
          type="button"
          className="tb-chip num is-clickable"
          onClick={onOpenInbox}
          title={t(lang, 'titlebar.openInbox')}
        >
          <span
            className={`sdot ${pendingCount > 0 ? 'is-warn' : 'is-ok'}`}
            aria-hidden="true"
          />
          <span>
            {t(lang, 'titlebar.pending')} {pendingCount}
          </span>
        </button>

        <button
          type="button"
          className="tb-chip num is-clickable"
          onClick={onOpenOverview}
          title={t(lang, 'titlebar.openOverview')}
        >
          <span>
            {t(lang, 'titlebar.cost')} ${costUsd.toFixed(2)}
          </span>
        </button>

        <button
          type="button"
          className="tb-icon-btn"
          onClick={onToggleRight}
          title={t(lang, 'titlebar.toggleRight')}
          aria-label={t(lang, 'titlebar.toggleRight')}
          aria-pressed={!rightCollapsed}
        >
          <PanelRightIcon />
        </button>
      </div>
    </header>
  );
}
