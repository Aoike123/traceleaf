/**
 * Top-level Meridian workbench shell: mounts WorkbenchProvider & WorkspaceViewRegistryProvider
 * and composes the dynamic 3-column layout (fixed top-left plugin stack + registered `leftSlot`,
 * center active employee studio + contextual plugin overlays, and zero-gutter dynamic `rightSlot`),
 * with center-right `Overview` & far-right `agy-lens` floating popovers in the 40px TitleBar.
 */
import { memo, useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { hasTauriKernel } from './lib/bridge.ts';
import { useLocalPreference } from './app/useLocalPreference.ts';
import { CenterStageRouter } from './app/CenterStageRouter.tsx';
import { ensureBuiltinStudiosRegistered } from './app/registerBuiltinStudios.tsx';
import {
  useKernelSession,
  useOperationsCatalog,
  useShellNavigation,
  useVideoWorkspace,
  WorkbenchProvider,
} from './app/WorkbenchContext.tsx';
import {
  useExportReady,
  useStudioDescriptor,
  useWorkspaceSlots,
  WorkspaceViewRegistryProvider,
} from './app/WorkspaceViewRegistry.tsx';
import { CommandPalette } from './shell/CommandPalette.tsx';
import { LeftRail } from './shell/LeftRail.tsx';
import { PendingAttentionDrawer } from './shell/PendingAttentionDrawer.tsx';
import { syncInertState } from './shell/popoverFocus.ts';
import { DARKROOM_PORTAL_ROOT_ID } from './shell/shellTelemetryHelpers.ts';
import { TitleBar, type TitleBarProps } from './shell/TitleBar.tsx';
import { AgyLensTitleCapsule, OverviewTitleTrigger } from './shell/TitleBarPopovers.tsx';

ensureBuiltinStudiosRegistered();

const WorkbenchTitleBar = memo(function WorkbenchTitleBar(
  props: Omit<TitleBarProps, 'videoMode' | 'onChangeVideoMode' | 'videoStaleCount' | 'onOpenVideoExport'>,
) {
  const video = useVideoWorkspace();
  const exportReady = useExportReady();
  const handleOpenExport = useCallback(() => {
    window.dispatchEvent(new CustomEvent('vw:open-export'));
  }, []);
  return (
    <TitleBar
      {...props}
      videoMode={video.videoMode}
      onChangeVideoMode={video.setVideoMode}
      videoStaleCount={video.videoStaleCount}
      onOpenVideoExport={exportReady ? handleOpenExport : undefined}
    />
  );
});

function DisconnectedScreen() {
  const [lang] = useLocalPreference<'zh' | 'en'>('lang', 'zh');
  useLayoutEffect(() => { document.documentElement.lang = lang === 'en' ? 'en' : 'zh-CN'; }, [lang]);
  return (
    <main className="tauri-disconnected-screen" data-testid="tauri-disconnected-screen">
      <h1>{lang === 'en' ? 'Meridian desktop Tauri kernel required' : '需要 Meridian 桌面端（Tauri 内核）运行'}</h1>
    </main>
  );
}

export const WorkbenchShell = memo(function WorkbenchShell() {
  const ops = useOperationsCatalog();
  const en = useShellNavigation().lang === 'en';
  if (ops.bridgeStatus === 'error') return (
    <main className="tauri-disconnected-screen">
      <h1>{en ? 'Could not start the kernel' : '内核启动失败'}</h1>
      <p role="alert">{ops.bridgeError}</p>
      <button className="btn-inst" onClick={() => window.location.reload()}>{en ? 'Retry' : '重试'}</button>
    </main>
  );
  if (ops.bridgeStatus === 'connecting') return <main role="status">{en ? 'Connecting to kernel…' : '正在连接内核…'}</main>;
  if (ops.bridgeStatus === 'disconnected') return <DisconnectedScreen />;
  return <ConnectedWorkbenchShell />;
});

const ConnectedWorkbenchShell = memo(function ConnectedWorkbenchShell() {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const session = useKernelSession();
  const slots = useWorkspaceSlots();
  const effectiveStudio = session.activeEmployee?.view_kind ?? nav.lastStudio ?? nav.space;
  const studioDesc = useStudioDescriptor(effectiveStudio);
  const backendDesc = ops.studioDescriptors.find((s) => s.id === effectiveStudio);

  const crumbRootFallback =
    nav.lang === 'zh'
      ? (studioDesc?.crumbRootZh ?? backendDesc?.capabilities.crumb_root_zh ?? backendDesc?.label ?? effectiveStudio)
      : (studioDesc?.crumbRootEn ?? backendDesc?.label ?? effectiveStudio);
  const crumbRoot = session.activeDepartment?.name ?? crumbRootFallback;
  const crumbTarget =
    studioDesc?.getCrumbTarget?.({
      worktree: session.worktree,
      activeVideoProjectLabel: session.derived.activeVideoProject.label,
    }) ?? effectiveStudio;
  const crumbCurrent = session.activeEmployee
    ? `${session.activeEmployee.name} · ${crumbTarget}`
    : crumbTarget;

  const hasRightSlot = Boolean(slots.rightSlot) && !nav.activeOverlay;
  const showRightColumn = hasRightSlot && !nav.rightCollapsed;
  const shellRootRef = useRef<HTMLDivElement | null>(null);
  const workspaceGridRef = useRef<HTMLDivElement | null>(null);
  const overlayRootRef = useRef<HTMLDivElement | null>(null);
  const [overflowOpen, setOverflowOpen] = useState(false);
  const modalBlocking = Boolean(
    nav.paletteOpen || nav.pendingDrawerOpen || nav.hasPortalModalInert,
  );
  const titlebarPopoverBlocking = Boolean(
    nav.overviewPopoverOpen || nav.lensPopoverOpen || overflowOpen,
  );
  const portalRootBlocked = Boolean(nav.paletteOpen);

  useLayoutEffect(() => {
    syncInertState(shellRootRef.current, modalBlocking);
    syncInertState(workspaceGridRef.current, titlebarPopoverBlocking);
    syncInertState(overlayRootRef.current, portalRootBlocked);
  }, [modalBlocking, portalRootBlocked, titlebarPopoverBlocking]);

  const { setLeftCompact, setRightCollapsed, setPendingDrawerOpen, setPaletteOpen } = nav;
  const handleToggleRight = useCallback(() => setRightCollapsed((v) => !v), [setRightCollapsed]);
  const handleOpenPending = useCallback(() => setPendingDrawerOpen((v) => !v), [setPendingDrawerOpen]);
  const handleOpenPalette = useCallback(() => setPaletteOpen(true), [setPaletteOpen]);
  const handleToggleLeftCompact = useCallback(() => setLeftCompact((v) => !v), [setLeftCompact]);
  const handleExpandProjectTree = useCallback(() => setLeftCompact(false), [setLeftCompact]);

  const overviewSlot = useMemo(
    () => <OverviewTitleTrigger summary={slots.overviewSummary} />,
    [slots.overviewSummary],
  );
  const lensSlot = useMemo(() => <AgyLensTitleCapsule />, []);

  return (
    <div className="app-frame">
      <div
        ref={shellRootRef}
        className="app-shell-root"
        aria-hidden={modalBlocking || undefined}
      >
        <WorkbenchTitleBar
          crumbRoot={crumbRoot}
          crumbCurrent={crumbCurrent}
          activeSpace={effectiveStudio}
          videoFrozen={!!session.derived.videoAccount?.frozen}
          pendingCount={session.derived.pendingCount}
          pendingOpen={nav.pendingDrawerOpen}
          lang={nav.lang}
          hasRightSlot={hasRightSlot}
          rightCollapsed={nav.rightCollapsed}
          onToggleRight={handleToggleRight}
          onOpenPending={handleOpenPending}
          onOpenPalette={handleOpenPalette}
          onOverflowOpenChange={setOverflowOpen}
          overviewSlot={overviewSlot}
          lensSlot={lensSlot}
        />

        <div
          ref={workspaceGridRef}
          className={[
            'workspace-grid',
            `is-${effectiveStudio}`,
            nav.leftCompact ? 'left-collapsed' : '',
            showRightColumn ? 'has-right-slot' : 'right-collapsed',
          ]
            .filter(Boolean)
            .join(' ')}
        >
          <LeftRail
            lang={nav.lang}
            compact={nav.leftCompact}
            activeOverlay={nav.activeOverlay}
            activeDepartment={session.activeDepartment}
            activeEmployee={session.activeEmployee}
            pendingCount={session.derived.pendingCount}
            kernelConnected={ops.bridge.kernelConnected}
            bridgeStatus={ops.bridgeStatus}
            bridgeError={ops.bridgeError}
            onSelectOverlay={nav.setActiveOverlay}
            onToggleCompact={handleToggleLeftCompact}
            onExpandProjectTree={handleExpandProjectTree}
            leftSlot={nav.activeOverlay ? null : slots.leftSlot}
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
        {ops.bridgeStatus === 'connected'
          ? nav.lang === 'en'
            ? 'Tauri kernel connected'
            : 'Tauri 内核已连接'
          : ops.bridgeStatus === 'connecting'
            ? nav.lang === 'en'
              ? 'Connecting to Tauri kernel'
              : '正在连接 Tauri 内核'
            : nav.lang === 'en'
              ? `Tauri kernel connection failed: ${ops.bridgeError ?? ''}`
              : `Tauri 内核连接失败：${ops.bridgeError ?? ''}`}
      </span>
    </div>
  );
});

export function App() {
  if (!hasTauriKernel()) return <DisconnectedScreen />;
  return (
    <WorkbenchProvider>
      <WorkspaceViewRegistryProvider>
        <WorkbenchShell />
      </WorkspaceViewRegistryProvider>
    </WorkbenchProvider>
  );
}
