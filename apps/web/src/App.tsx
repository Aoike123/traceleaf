/**
 * Top-level Meridian workbench shell: mounts WorkbenchProvider & WorkspaceViewRegistryProvider
 * and composes the dynamic 3-column layout (fixed top-left plugin stack + registered `leftSlot`,
 * center active employee studio + contextual plugin overlays, and zero-gutter dynamic `rightSlot`),
 * with center-right `Overview` & far-right `agy-lens` floating popovers in the 40px TitleBar.
 */
import { useLayoutEffect, useRef } from 'react';
import { CenterStageRouter } from './app/CenterStageRouter.tsx';
import { ensureBuiltinStudiosRegistered } from './app/registerBuiltinStudios.tsx';
import { WorkbenchProvider, useWorkbench } from './app/WorkbenchContext.tsx';
import {
  useStudioDescriptor,
  useWorkspaceSlots,
  WorkspaceViewRegistryProvider,
} from './app/WorkspaceViewRegistry.tsx';
import { CommandPalette } from './shell/CommandPalette.tsx';
import { LeftRail } from './shell/LeftRail.tsx';
import { PendingAttentionDrawer } from './shell/PendingAttentionDrawer.tsx';
import { syncInertState } from './shell/popoverFocus.ts';
import { DARKROOM_PORTAL_ROOT_ID } from './shell/shellTelemetryHelpers.ts';
import { TitleBar } from './shell/TitleBar.tsx';
import { AgyLensTitleCapsule, OverviewTitleTrigger } from './shell/TitleBarPopovers.tsx';

ensureBuiltinStudiosRegistered();

function WorkbenchShell() {
  const wb = useWorkbench();
  const slots = useWorkspaceSlots();
  const effectiveStudio = wb.activeEmployee?.view_kind ?? wb.lastStudio ?? wb.space;
  const studioDesc = useStudioDescriptor(effectiveStudio);
  const backendDesc = wb.studioDescriptors.find((s) => s.id === effectiveStudio);

  const crumbRootFallback =
    wb.lang === 'zh'
      ? (studioDesc?.crumbRootZh ?? backendDesc?.capabilities.crumb_root_zh ?? backendDesc?.label ?? effectiveStudio)
      : (studioDesc?.crumbRootEn ?? backendDesc?.label ?? effectiveStudio);
  const crumbRoot = wb.activeDepartment?.name ?? crumbRootFallback;
  const crumbTarget =
    studioDesc?.getCrumbTarget?.({
      worktree: wb.worktree,
      activeVideoProjectLabel: wb.derived.activeVideoProject.label,
    }) ?? effectiveStudio;
  const crumbCurrent = wb.activeEmployee
    ? `${wb.activeEmployee.name} · ${crumbTarget}`
    : crumbTarget;

  const hasRightSlot = Boolean(slots.rightSlot) && !wb.activeOverlay;
  const showRightColumn = hasRightSlot && !wb.rightCollapsed;
  const shellRootRef = useRef<HTMLDivElement | null>(null);
  const overlayRootRef = useRef<HTMLDivElement | null>(null);
  const modalBlocking = Boolean(
    wb.paletteOpen || wb.pendingDrawerOpen || wb.hasPortalModalInert,
  );
  const portalRootBlocked = Boolean(wb.paletteOpen);

  useLayoutEffect(() => {
    syncInertState(shellRootRef.current, modalBlocking);
    syncInertState(overlayRootRef.current, portalRootBlocked);
  }, [modalBlocking, portalRootBlocked]);

  return (
    <div className="app-frame">
      <div
        ref={shellRootRef}
        className="app-shell-root"
        aria-hidden={modalBlocking || undefined}
      >
        <TitleBar
          crumbRoot={crumbRoot}
          crumbCurrent={crumbCurrent}
          activeSpace={effectiveStudio}
          videoMode={wb.videoMode}
          onChangeVideoMode={wb.setVideoMode}
          videoFrozen={!!wb.derived.videoAccount?.frozen}
          videoStaleCount={wb.videoStaleCount}
          onOpenVideoExport={() => {
            window.dispatchEvent(new CustomEvent('vw:open-export'));
          }}
          pendingCount={wb.derived.pendingCount}
          pendingOpen={wb.pendingDrawerOpen}
          lang={wb.lang}
          hasRightSlot={hasRightSlot}
          rightCollapsed={wb.rightCollapsed}
          onToggleRight={() => wb.setRightCollapsed((v) => !v)}
          onOpenPending={() => wb.setPendingDrawerOpen((v) => !v)}
          onOpenPalette={() => wb.setPaletteOpen(true)}
          overviewSlot={<OverviewTitleTrigger summary={slots.overviewSummary} />}
          lensSlot={<AgyLensTitleCapsule />}
        />

        <div
          className={[
            'workspace-grid',
            `is-${effectiveStudio}`,
            wb.leftCompact ? 'left-collapsed' : '',
            showRightColumn ? 'has-right-slot' : 'right-collapsed',
          ]
            .filter(Boolean)
            .join(' ')}
        >
          <LeftRail
            lang={wb.lang}
            compact={wb.leftCompact}
            activeOverlay={wb.activeOverlay}
            activeDepartment={wb.activeDepartment}
            activeEmployee={wb.activeEmployee}
            pendingCount={wb.derived.pendingCount}
            kernelConnected={wb.bridge.kernelConnected}
            bridgeStatus={wb.bridgeStatus}
            bridgeError={wb.bridgeError}
            onSelectOverlay={wb.setActiveOverlay}
            onToggleCompact={() => wb.setLeftCompact((v) => !v)}
            onExpandProjectTree={() => wb.setLeftCompact(false)}
            leftSlot={wb.activeOverlay ? null : slots.leftSlot}
          />

          <CenterStageRouter />

          {showRightColumn && (
            <aside
              className="right-slot"
              aria-label={studioDesc?.rightColumnAriaLabel ?? `${effectiveStudio} 工作区辅助面板`}
            >
              {slots.rightSlot}
            </aside>
          )}
        </div>
      </div>

      <div
        id={DARKROOM_PORTAL_ROOT_ID}
        ref={overlayRootRef}
        className="vw-overlay-root"
        aria-hidden={portalRootBlocked || undefined}
      />
      <CommandPalette />
      <PendingAttentionDrawer />

      <span className="sr-only" aria-live="polite">
        {wb.bridgeStatus === 'connected'
          ? 'Tauri 内核已连接'
          : wb.bridgeStatus === 'connecting'
            ? '正在连接 Tauri 内核'
            : wb.bridgeStatus === 'error'
              ? `Tauri 内核连接失败：${wb.bridgeError ?? ''}`
              : '预览模式'}
      </span>
    </div>
  );
}

export function App() {
  return (
    <WorkbenchProvider>
      <WorkspaceViewRegistryProvider>
        <WorkbenchShell />
      </WorkspaceViewRegistryProvider>
    </WorkbenchProvider>
  );
}
