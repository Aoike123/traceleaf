import { useContext, useEffect, useMemo, useRef, type ReactNode } from 'react';
import { isImeComposingEvent } from './shellLayoutState.ts';
import { EFFORT_OPTIONS } from '../../lib/studio-options.ts';
import {
  ShellNavigationContext,
  useSurfaceHostId,
  type EscapeEntry,
  type EscapeScopeTarget,
  type EscapeTier,
  type EscapeHandler,
  type ShellNavigationContextValue,
} from './shellNavigationTypes.tsx';
import { useShellNavigationState } from './useShellNavigationState.ts';
export * from './shellNavigationTypes.tsx';
export function ShellNavigationProvider({ children }: { children: ReactNode }) {
  const {
    lang,
    setLang,
    videoAutoCompact,
    setVideoAutoCompact,
    expandedProjectIds,
    setExpandedProjectIds,
    space,
    rtab,
    setRtab,
    videoRightMode,
    setVideoRightMode,
    layoutState,
    leftCompact,
    rightCollapsed,
    videoDrawerCollapsed,
    isFocusMode,
    setLeftCompact,
    setVideoDrawerCollapsed,
    setRightCollapsed,
    paletteOpen,
    setPaletteOpen,
    pendingDrawerOpen,
    setPendingDrawerOpen,
    portalOverlays,
    registerModalInert,
    registerPortalOverlay,
    hasPortalModalInert,
    lastStudio,
    activeOverlay,
    setActiveOverlay,
    deepLinkTarget,
    setDeepLinkTarget,
    registerOverlayExitGuard,
    canCloseOverlay,
    requestNavigation,
    flushPendingNavigation,
    cancelPendingNavigation,
    activeDepartmentId,
    setActiveDepartmentId,
    activeEmployeeId,
    setActiveEmployeeId,
    lensPopoverOpen,
    setLensPopoverOpen,
    overviewPopoverOpen,
    setOverviewPopoverOpen,
    runningTaskIds,
    setRunningTaskIds,
    model,
    setModel,
    effort,
    setEffort,
    preferredTrackMode,
    setPreferredTrackMode,
    pendingComboHubId,
    setPendingComboHubId,
    pendingUsagePriority,
    setPendingUsagePriority,
    executionBaseline,
    executionBaselineCustomNote,
    executionBaselineError,
    cleanedIds,
    setCleanedIds,
    syncExecutionBaseline,
    updateExecutionBaseline,
    setExecutionBaseline,
    paletteOpenRef,
    pendingDrawerOpenRef,
    activeOverlayRef,
    escapeEntriesRef,
    registerEscapeLayer,
    isPortalOverlayInert,
    toggleFocusMode,
    selectSpace,
    openRightTab,
    handleToggleProject,
  } = useShellNavigationState();
  /* Global keyboard shortcuts: Cmd/Ctrl+K, Cmd/Ctrl+B, Cmd/Ctrl+\, Shift+\, 5-tier Esc stack */
  useEffect(() => {
    const resolveScopeEl = (entry: EscapeEntry): Element | null => {
      if (!entry.scopeTarget) return null;
      if (typeof entry.scopeTarget === 'function') return entry.scopeTarget();
      return entry.scopeTarget.current ?? null;
    };

    const isEntryForegroundEligible = (entry: EscapeEntry): boolean => {
      const scopeEl = resolveScopeEl(entry);
      if (scopeEl && scopeEl.closest('[inert], [aria-hidden="true"]')) {
        return false;
      }

      const paletteActive =
        paletteOpenRef.current || Boolean(document.querySelector('.cmd-palette-backdrop'));
      if (paletteActive) {
        return (
          entry.layerId === 'command-palette' ||
          entry.hostSurfaceId === 'command-palette' ||
          Boolean(scopeEl?.closest('.cmd-palette-backdrop'))
        );
      }

      const pendingActive =
        pendingDrawerOpenRef.current || Boolean(document.querySelector('.pending-drawer'));
      if (pendingActive) {
        return (
          entry.layerId === 'pending-drawer' ||
          entry.hostSurfaceId === 'pending-drawer' ||
          Boolean(scopeEl?.closest('.pending-drawer, .vw-modal-scrim'))
        );
      }

      const activePortalScrim = document.querySelector('.vw-overlay-root .vw-modal-scrim');
      if (activePortalScrim) {
        const portalModalLayers = new Set([
          'asset-empty-trash',
          'asset-perm-delete',
          'export-impact',
          'portal-dialog',
          'portal-select',
          'darkroom-select',
          'portal-popover',
        ]);
        return (
          Boolean(scopeEl?.closest('.vw-overlay-root')) ||
          (entry.layerId !== undefined && portalModalLayers.has(entry.layerId))
        );
      }

      const pluginOverlayActive =
        activeOverlayRef.current !== null ||
        Boolean(document.querySelector('.plugin-overlay-layer'));
      if (pluginOverlayActive) {
        if (entry.hostSurfaceId === 'center-stage') return false;
        if (entry.layerId === 'floating-editor') return false;
        if (scopeEl && scopeEl.closest('.center-stage-host')) return false;
        const backgroundStudioLayers = new Set([
          'floating-editor',
          'export-dialog',
          'export-impact',
          'canvas-context-menu',
          'canvas-edge-menu',
          'canvas-comment-composer',
          'canvas-comment-popover',
          'canvas-link-mode',
          'canvas-gesture',
          'canvas-tool',
          'timeline-menu',
          'timeline-gesture',
          'diff-menu',
          'strip-menu',
          'inline-rename',
          'group-rename',
          'right-sheet',
          'read-preview',
          'video-selection',
        ]);
        if (entry.layerId && backgroundStudioLayers.has(entry.layerId)) {
          return false;
        }
      }

      if (entry.tier === 1) {
        const blockingForegroundPopover = document.querySelector(
          '.dk-select-menu, .vw-context-menu, .vw-pop, .composer-popover:not([inert]), .tb-popover-card:not([inert]), .vw-modal-scrim, .plugin-overlay-layer, .cmd-palette, .pending-drawer',
        );
        if (blockingForegroundPopover) return false;
        const rightSheet = document.querySelector('.vw-right-sheet');
        if (
          rightSheet &&
          document.activeElement instanceof Element &&
          rightSheet.contains(document.activeElement)
        ) {
          return false;
        }
      }

      return true;
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (isImeComposingEvent(e)) return;
      const mod = e.metaKey || e.ctrlKey;
      const targetEl = e.target instanceof Element ? e.target : null;
      const modalScrimOpen = Boolean(
        pendingDrawerOpenRef.current ||
          document.querySelector('.vw-overlay-root .vw-modal-scrim'),
      );

      if (mod && e.key.toLowerCase() === 'k') {
        if (modalScrimOpen && !paletteOpenRef.current) return;
        e.preventDefault();
        setPaletteOpen((v) => !v);
        return;
      }

      if (e.key === 'Escape') {
        if (e.repeat || e.defaultPrevented) return;
        const ordered = [...escapeEntriesRef.current]
          .filter(isEntryForegroundEligible)
          .sort((a, b) =>
            a.tier !== b.tier
              ? a.tier - b.tier
              : a.rank !== b.rank
                ? b.rank - a.rank
                : b.id - a.id,
          );
        const runTier = (tier: EscapeTier): boolean => {
          for (const entry of ordered) {
            if (entry.tier !== tier) continue;
            if (entry.handler() !== false) return true;
          }
          return false;
        };

        // Tier 1: FloatingEditor (auto-save & close when foreground)
        if (runTier(1)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        // Tier 2: Popovers / Menus / Sheets / cy-drill / readPreview / Modals / Plugin Overlay
        if (runTier(2)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        const canRunStudioFallback =
          !paletteOpenRef.current &&
          !pendingDrawerOpenRef.current &&
          activeOverlayRef.current === null &&
          !document.querySelector('.vw-modal-scrim, .plugin-overlay-layer, .cmd-palette-backdrop');
        const readPreviewClose = canRunStudioFallback
          ? document.querySelector<HTMLButtonElement>('.read-preview-sheet button')
          : null;
        if (readPreviewClose && !readPreviewClose.closest('[inert], [aria-hidden="true"]')) {
          e.preventDefault();
          e.stopPropagation();
          readPreviewClose.click();
          return;
        }

        // Tier 3: Active page gestures (marquee, draftLink, node drag/resize, timeline drag/trim, inline rename)
        if (runTier(3)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        if (targetEl?.closest('input, textarea, select, [contenteditable]:not([contenteditable="false"])')) {
          return;
        }

        // Tier 4: Active canvas tool (reset to select)
        if (runTier(4)) {
          e.preventDefault();
          e.stopPropagation();
          return;
        }

        // Tier 5: Selection
        if (runTier(5)) {
          e.preventDefault();
          e.stopPropagation();
        }
        return;
      }

      const typing = targetEl?.closest('input, textarea, select, [contenteditable]:not([contenteditable="false"])');
      if (typing) return;

      const overlayBlockingGlobalShortcuts =
        paletteOpenRef.current ||
        pendingDrawerOpenRef.current ||
        activeOverlayRef.current !== null ||
        Boolean(
          targetEl?.closest(
            '.vw-overlay-root, .cmd-palette-backdrop, .plugin-overlay-layer, .vw-modal-scrim',
          ),
        ) ||
        Boolean(document.querySelector('.vw-modal-scrim, .cmd-palette-backdrop, .plugin-overlay-layer'));
      if (overlayBlockingGlobalShortcuts) return;

      if (
        e.shiftKey &&
        !mod &&
        !e.altKey &&
        !e.repeat &&
        (e.code === 'Backslash' || e.key === '|' || e.key === '\\')
      ) {
        e.preventDefault();
        toggleFocusMode();
      } else if (mod && e.key.toLowerCase() === 'b') {
        e.preventDefault();
        setLeftCompact((v) => !v);
      } else if (mod && e.key === '\\') {
        e.preventDefault();
        setRightCollapsed((v) => !v);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [setLeftCompact, setRightCollapsed, toggleFocusMode]);

  const effortOptions = useMemo(() => [...EFFORT_OPTIONS], []);

  const value = useMemo<ShellNavigationContextValue>(
    () => ({
      lang,
      setLang,
      space,
      selectSpace,
      rtab,
      setRtab,
      openRightTab,
      videoRightMode,
      setVideoRightMode,
      leftCompact,
      mobileViewport: layoutState.mobileViewport,
      setLeftCompact,
      rightCollapsed,
      setRightCollapsed,
      videoDrawerCollapsed,
      setVideoDrawerCollapsed,
      isFocusMode,
      toggleFocusMode,
      registerEscapeLayer,
      registerPortalOverlay,
      isPortalOverlayInert,
      portalOverlays,
      registerModalInert,
      hasPortalModalInert,
      videoAutoCompact,
      setVideoAutoCompact,
      paletteOpen,
      setPaletteOpen,
      pendingDrawerOpen,
      setPendingDrawerOpen,
      expandedProjectIds,
      setExpandedProjectIds,
      handleToggleProject,
      lastStudio,
      activeOverlay,
      setActiveOverlay,
      deepLinkTarget,
      setDeepLinkTarget,
      registerOverlayExitGuard,
      canCloseOverlay,
      requestNavigation,
      flushPendingNavigation,
      cancelPendingNavigation,
      activeDepartmentId,
      setActiveDepartmentId,
      activeEmployeeId,
      setActiveEmployeeId,
      lensPopoverOpen,
      setLensPopoverOpen,
      overviewPopoverOpen,
      setOverviewPopoverOpen,
      runningTaskIds,
      setRunningTaskIds,
      model,
      setModel,
      effort,
      setEffort,
      preferredTrackMode,
      setPreferredTrackMode,
      pendingComboHubId,
      setPendingComboHubId,
      pendingUsagePriority,
      setPendingUsagePriority,
      executionBaseline,
      setExecutionBaseline,
      executionBaselineCustomNote,
      executionBaselineError,
      updateExecutionBaseline,
      syncExecutionBaseline,
      effortOptions,
      cleanedIds,
      setCleanedIds,
    }),
    [
      lang,
      setLang,
      space,
      selectSpace,
      rtab,
      openRightTab,
      videoRightMode,
      leftCompact,
      layoutState.mobileViewport,
      rightCollapsed,
      setRightCollapsed,
      videoDrawerCollapsed,
      isFocusMode,
      toggleFocusMode,
      registerEscapeLayer,
      registerPortalOverlay,
      isPortalOverlayInert,
      portalOverlays,
      registerModalInert,
      hasPortalModalInert,
      videoAutoCompact,
      setVideoAutoCompact,
      paletteOpen,
      pendingDrawerOpen,
      expandedProjectIds,
      setExpandedProjectIds,
      handleToggleProject,
      lastStudio,
      activeOverlay,
      deepLinkTarget,
      registerOverlayExitGuard,
      canCloseOverlay,
      requestNavigation,
      flushPendingNavigation,
      cancelPendingNavigation,
      activeDepartmentId,
      setActiveDepartmentId,
      activeEmployeeId,
      setActiveEmployeeId,
      lensPopoverOpen,
      overviewPopoverOpen,
      runningTaskIds,
      model,
      effort,
      preferredTrackMode,
      pendingComboHubId,
      pendingUsagePriority,
      executionBaseline,
      setExecutionBaseline,
      executionBaselineCustomNote,
      executionBaselineError,
      updateExecutionBaseline,
      syncExecutionBaseline,
      effortOptions,
      cleanedIds,
    ],
  );

  return (
    <ShellNavigationContext.Provider value={value}>
      {children}
    </ShellNavigationContext.Provider>
  );
}

export function useShellNavigation(): ShellNavigationContextValue {
  const ctx = useContext(ShellNavigationContext);
  if (!ctx) throw new Error('useShellNavigation must be used inside ShellNavigationProvider');
  return ctx;
}

export function useOptionalShellNavigation(): ShellNavigationContextValue | null {
  return useContext(ShellNavigationContext);
}

/**
 * Registers an Escape handler at the specified priority tier (1..5) while `active` is true.
 * Falls back to a no-op when rendered outside ShellNavigationProvider.
 */
export function useEscapeLayer(
  tier: EscapeTier,
  active: boolean,
  handler: EscapeHandler,
  layerId?: string,
  scopeTarget?: EscapeScopeTarget,
): void {
  const nav = useOptionalShellNavigation();
  const hostSurfaceId = useSurfaceHostId();
  const handlerRef = useRef(handler);
  handlerRef.current = handler;
  const scopeRef = useRef(scopeTarget);
  scopeRef.current = scopeTarget;

  useEffect(() => {
    if (!nav || !active) return;
    return nav.registerEscapeLayer(
      tier,
      () => handlerRef.current(),
      layerId,
      scopeRef.current
        ? () => {
            const target = scopeRef.current;
            if (!target) return null;
            return typeof target === 'function' ? target() : (target.current ?? null);
          }
        : undefined,
      hostSurfaceId,
    );
  }, [nav, tier, active, layerId, hostSurfaceId]);
}

export function usePortalModalInert(active: boolean): void {
  const nav = useOptionalShellNavigation();
  useEffect(() => {
    if (!nav || !active) return;
    return nav.registerModalInert();
  }, [nav, active]);
}
