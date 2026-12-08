/**
 * Single 40px Meridian TitleBar: breadcrumb on left, contextual Video Canvas/Director
 * switcher in center when activeSpace === 'video', and center-right `工作区活动` +
 * far-right `agy-lens` floating popover triggers on the right.
 */
import {
  memo,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from 'react';
import { useEscapeLayer, useOptionalShellNavigation } from '../app/contexts/ShellNavigationContext.tsx';
import type { SpaceId } from '../contracts/os.ts';
import type { VideoModeTab } from '../contracts/video-studio.ts';
import { getQuickJumpShortcutLabel, t, type Locale } from '../lib/i18n.ts';
import { ExportIcon, MoreHorizontalIcon, PanelRightIcon, ZoomIcon } from './Icons.tsx';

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
  onOpenOverview?: () => void;
  onOpenLens?: () => void;
  onOverflowOpenChange?: (open: boolean) => void;
  overviewSlot?: ReactNode;
  lensSlot?: ReactNode;
}

export const TitleBar = memo(function TitleBar({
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
  onOpenOverview,
  onOpenLens,
  onOverflowOpenChange,
  overviewSlot,
  lensSlot,
}: TitleBarProps) {
  const nav = useOptionalShellNavigation();
  const hasShellNav = Boolean(nav);
  const isVideo = activeSpace === 'video';
  const quickJumpShortcut = getQuickJumpShortcutLabel();
  const [overflowOpen, setOverflowOpen] = useState(false);

  useEffect(() => {
    onOverflowOpenChange?.(overflowOpen);
    return () => onOverflowOpenChange?.(false);
  }, [onOverflowOpenChange, overflowOpen]);
  const overflowWrapRef = useRef<HTMLDivElement | null>(null);
  const overflowBtnRef = useRef<HTMLButtonElement | null>(null);
  const overflowMenuRef = useRef<HTMLDivElement | null>(null);
  const overflowMenuId = useId();

  const closeOverflow = useCallback((restoreFocus = false) => {
    setOverflowOpen(false);
    if (restoreFocus) {
      requestAnimationFrame(() => {
        overflowBtnRef.current?.focus({ preventScroll: true });
      });
    }
  }, []);

  useEscapeLayer(
    2,
    overflowOpen,
    () => {
      closeOverflow(true);
      return true;
    },
    'titlebar-overflow',
    overflowMenuRef,
  );

  useEffect(() => {
    if (!overflowOpen) return;
    const onPointerDown = (e: PointerEvent) => {
      if (overflowWrapRef.current && e.target instanceof Node && !overflowWrapRef.current.contains(e.target)) {
        setOverflowOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (!hasShellNav && e.key === 'Escape') {
        e.preventDefault();
        closeOverflow(true);
      }
    };
    window.addEventListener('pointerdown', onPointerDown);
    window.addEventListener('keydown', onKeyDown);
    const raf = requestAnimationFrame(() => {
      const firstItem = overflowMenuRef.current?.querySelector<HTMLButtonElement>('[role="menuitem"]');
      firstItem?.focus({ preventScroll: true });
    });
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener('pointerdown', onPointerDown);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [closeOverflow, hasShellNav, overflowOpen]);

  const handleOverflowMenuKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const items = Array.from(
      overflowMenuRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)') ?? [],
    );
    if (items.length === 0) return;
    const currentIdx = items.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      items[(currentIdx + 1) % items.length]?.focus({ preventScroll: true });
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      items[(currentIdx - 1 + items.length) % items.length]?.focus({ preventScroll: true });
    } else if (e.key === 'Home') {
      e.preventDefault();
      items[0]?.focus({ preventScroll: true });
    } else if (e.key === 'End') {
      e.preventDefault();
      items[items.length - 1]?.focus({ preventScroll: true });
    } else if (e.key === 'Tab') {
      setOverflowOpen(false);
    }
  };

  const triggerOverview = () => {
    setOverflowOpen(false);
    if (onOpenOverview) {
      onOpenOverview();
    } else if (nav) {
      nav.setLensPopoverOpen(false);
      nav.setOverviewPopoverOpen(true);
    }
  };

  const triggerLens = () => {
    setOverflowOpen(false);
    if (onOpenLens) {
      onOpenLens();
    } else if (nav) {
      nav.setOverviewPopoverOpen(false);
      nav.setLensPopoverOpen(true);
    }
  };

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
          className="tb-chip is-clickable tb-desktop-only"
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
            className={`tb-chip num is-clickable tb-desktop-only ${pendingOpen ? 'is-open' : ''}`}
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

        <div className="tb-popover-slots">
          {overviewSlot}
          {lensSlot}
        </div>

        {hasRightSlot && (
          <button
            type="button"
            className={`tb-icon-btn ${isVideo ? 'tb-desktop-only' : 'tb-mobile-primary'}`}
            onClick={onToggleRight}
            title={t(lang, 'titlebar.toggleRight')}
            aria-label={t(lang, 'titlebar.toggleRight')}
            aria-pressed={!rightCollapsed}
          >
            <PanelRightIcon />
          </button>
        )}

        {!hasRightSlot && !isVideo && (
          <button
            type="button"
            className="tb-icon-btn tb-mobile-only"
            onClick={onOpenPalette}
            title={`${t(lang, 'titlebar.quickJump')} (${quickJumpShortcut})`}
            aria-label={t(lang, 'titlebar.quickJump')}
          >
            <ZoomIcon size={13} />
          </button>
        )}

        <div className="tb-overflow-wrap" ref={overflowWrapRef}>
          <button
            ref={overflowBtnRef}
            type="button"
            className={`tb-icon-btn tb-overflow-btn ${overflowOpen ? 'is-open' : ''}`}
            aria-haspopup="menu"
            aria-expanded={overflowOpen}
            aria-controls={overflowOpen ? overflowMenuId : undefined}
            aria-label={lang === 'en' ? 'More titlebar actions' : '更多顶栏操作'}
            title={lang === 'en' ? 'More titlebar actions' : '更多顶栏操作'}
            onClick={() => setOverflowOpen((v) => !v)}
          >
            <MoreHorizontalIcon size={14} />
            {pendingCount > 0 && <span className="sdot is-warn tb-overflow-dot" aria-hidden="true" />}
          </button>

          {overflowOpen && (
            <div
              ref={overflowMenuRef}
              id={overflowMenuId}
              className="tb-overflow-menu"
              role="menu"
              aria-label={lang === 'en' ? 'Titlebar overflow menu' : '顶栏更多操作'}
              onKeyDown={handleOverflowMenuKeyDown}
            >
              <button
                type="button"
                role="menuitem"
                className="tb-overflow-item"
                onClick={() => {
                  setOverflowOpen(false);
                  onOpenPalette();
                }}
              >
                <span>{t(lang, 'titlebar.quickJump')}</span>
                <span className="tb-kbd">{quickJumpShortcut}</span>
              </button>

              {pendingCount > 0 && onOpenPending && (
                <button
                  type="button"
                  role="menuitem"
                  className="tb-overflow-item"
                  onClick={() => {
                    setOverflowOpen(false);
                    onOpenPending();
                  }}
                >
                  <span>
                    {t(lang, 'titlebar.pending')} ({pendingCount})
                  </span>
                  <span className="sdot is-warn" aria-hidden="true" />
                </button>
              )}

              {(overviewSlot || onOpenOverview) && (
                <button
                  type="button"
                  role="menuitem"
                  className="tb-overflow-item"
                  onClick={triggerOverview}
                >
                  <span>{lang === 'en' ? 'Workspace Activity' : '工作区活动'}</span>
                </button>
              )}

              {(lensSlot || onOpenLens) && (
                <button
                  type="button"
                  role="menuitem"
                  className="tb-overflow-item"
                  onClick={triggerLens}
                >
                  <span>{lang === 'en' ? 'Telemetry & Cost' : '算力与费用监测'}</span>
                </button>
              )}

              {hasRightSlot && isVideo && (
                <button
                  type="button"
                  role="menuitem"
                  className="tb-overflow-item"
                  onClick={() => {
                    setOverflowOpen(false);
                    onToggleRight();
                  }}
                >
                  <span>{t(lang, 'titlebar.toggleRight')}</span>
                </button>
              )}
            </div>
          )}
        </div>
      </div>
    </header>
  );
});
