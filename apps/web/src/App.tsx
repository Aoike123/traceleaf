/**
 * Top-level Meridian workbench shell: mounts WorkbenchProvider & WorkspaceViewRegistryProvider
 * and composes the dynamic 3-column layout (fixed top-left plugin stack + registered `leftSlot`,
 * center active employee studio + contextual plugin overlays, and zero-gutter dynamic `rightSlot`),
 * with center-right `Overview` & far-right `agy-lens` floating popovers in the 40px TitleBar.
 */
import { CenterStageRouter } from './app/CenterStageRouter.tsx';
import { SPACE_REGISTRY } from './app/spaces.ts';
import { WorkbenchProvider, useWorkbench } from './app/WorkbenchContext.tsx';
import {
  useWorkspaceSlots,
  WorkspaceViewRegistryProvider,
} from './app/WorkspaceViewRegistry.tsx';
import { CommandPalette } from './shell/CommandPalette.tsx';
import { LeftRail } from './shell/LeftRail.tsx';
import { TitleBar } from './shell/TitleBar.tsx';
import { AgyLensTitleCapsule, OverviewTitleTrigger } from './shell/TitleBarPopovers.tsx';

function WorkbenchShell() {
  const wb = useWorkbench();
  const slots = useWorkspaceSlots();
  const effectiveStudio =
    wb.activeEmployee?.view_kind ?? (wb.space === 'video' ? 'video' : 'code');
  const isVideo = effectiveStudio === 'video';
  const meta = SPACE_REGISTRY[effectiveStudio];

  const crumbRoot = wb.activeDepartment?.name ?? (wb.lang === 'zh' ? meta.crumbRootZh : meta.crumbRootEn);
  const crumbTarget = isVideo
    ? wb.derived.activeVideoProject.label
    : wb.worktree;
  const crumbCurrent = wb.activeEmployee
    ? `${wb.activeEmployee.name} · ${crumbTarget}`
    : crumbTarget;

  const hasRightSlot = Boolean(slots.rightSlot) && !wb.activeOverlay;
  const showRightColumn = hasRightSlot && !wb.rightCollapsed;

  return (
    <div className="app-frame">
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
        lang={wb.lang}
        hasRightSlot={hasRightSlot}
        rightCollapsed={wb.rightCollapsed}
        onToggleRight={() => wb.setRightCollapsed((v) => !v)}
        onOpenPending={() => wb.setActiveOverlay('org')}
        onOpenPalette={() => wb.setPaletteOpen(true)}
        overviewSlot={<OverviewTitleTrigger summary={slots.overviewSummary} />}
        lensSlot={<AgyLensTitleCapsule />}
      />

      <div
        className={[
          'workspace-grid',
          isVideo ? 'is-video' : 'is-code',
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
          activeEmployee={wb.activeEmployee}
          pendingCount={wb.derived.pendingCount}
          kernelConnected={wb.bridge.kernelConnected}
          onSelectOverlay={wb.setActiveOverlay}
          onToggleCompact={() => wb.setLeftCompact((v) => !v)}
          leftSlot={wb.activeOverlay ? null : slots.leftSlot}
        />

        <CenterStageRouter />

        {showRightColumn && (
          <aside className="right-slot" aria-label={isVideo ? '视频检视与助手' : '代码工作区文件与分支'}>
            {slots.rightSlot}
          </aside>
        )}
      </div>

      <CommandPalette />

      <span className="sr-only" aria-live="polite">
        {wb.bridge.kernelConnected ? 'Tauri 内核已连接' : '预览模式'}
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
