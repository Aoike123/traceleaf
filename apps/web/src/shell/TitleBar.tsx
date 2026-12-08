/**
 * Single 40px Meridian TitleBar: breadcrumb on left, contextual Video Canvas/Director
 * switcher in center when activeSpace === 'video', and center-right `工作区活动` +
 * far-right `agy-lens` floating popover triggers on the right.
 */
import type { ReactNode } from 'react';
import type { SpaceId } from '../contracts/os.ts';
import type { VideoModeTab } from '../contracts/video-studio.ts';
import { getQuickJumpShortcutLabel, t, type Locale } from '../lib/i18n.ts';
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
  pendingCount: number;
  pendingOpen?: boolean;
  lang: Locale;
  hasRightSlot: boolean;
  rightCollapsed: boolean;
  onToggleRight: () => void;
  onOpenPending?: () => void;
  onOpenPalette: () => void;
  overviewSlot?: ReactNode;
  lensSlot?: ReactNode;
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
  pendingCount,
  pendingOpen = false,
  lang,
  hasRightSlot,
  rightCollapsed,
  onToggleRight,
  onOpenPending,
  onOpenPalette,
  overviewSlot,
  lensSlot,
}: TitleBarProps) {
  const isVideo = activeSpace === 'video';
  const quickJumpShortcut = getQuickJumpShortcutLabel();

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
          <div className="tb-video-seg" role="tablist" aria-label={t(lang, 'titlebar.videoSegAria')}>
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
                  ? t(lang, 'titlebar.accountFrozen')
                  : videoStaleCount > 0
                    ? `${t(lang, 'titlebar.exportStaleTooltip')} (${videoStaleCount})`
                    : t(lang, 'titlebar.exportTooltip')
              }
            >
              <ExportIcon size={12} />
              <span>{videoFrozen ? t(lang, 'titlebar.accountFrozen') : t(lang, 'titlebar.exportFinal')}</span>
              {!videoFrozen && videoStaleCount > 0 && (
                <span className="sdot is-warn" aria-hidden="true" title={t(lang, 'titlebar.exportStaleTooltip')} />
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
          title={`${t(lang, 'titlebar.quickJump')} (${quickJumpShortcut})`}
        >
          <ZoomIcon size={11} />
          <span>{t(lang, 'titlebar.quickJump')}</span>
          <span className="tb-kbd">{quickJumpShortcut}</span>
        </button>

        {pendingCount > 0 && onOpenPending && (
          <button
            type="button"
            className={`tb-chip num is-clickable ${pendingOpen ? 'is-open' : ''}`}
            aria-expanded={pendingOpen}
            onClick={onOpenPending}
            title={t(lang, 'titlebar.pendingAria')}
          >
            <span className="sdot is-warn" aria-hidden="true" />
            <span>
              {t(lang, 'titlebar.pending')} {pendingCount}
            </span>
          </button>
        )}

        {overviewSlot}
        {lensSlot}

        {hasRightSlot && (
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
        )}
      </div>
    </header>
  );
}
