/**
 * Top-level Meridian workbench shell: mounts WorkbenchProvider and composes the
 * 3-column agy-monochrome layout, CommandPalette, and accessibility status region.
 */
import { CenterStageRouter } from './app/CenterStageRouter.tsx';
import { SPACE_REGISTRY } from './app/spaces.ts';
import { WorkbenchProvider, useWorkbench } from './app/WorkbenchContext.tsx';
import { CommandPalette } from './shell/CommandPalette.tsx';
import { LeftRail } from './shell/LeftRail.tsx';
import { RightTelemetryRail } from './shell/RightTelemetryRail.tsx';
import { TitleBar } from './shell/TitleBar.tsx';

function WorkbenchShell() {
  const wb = useWorkbench();
  const isVideo = wb.space === 'video';
  const meta = SPACE_REGISTRY[wb.space];

  const crumbRoot = wb.lang === 'zh' ? meta.crumbRootZh : meta.crumbRootEn;
  const crumbCurrent = isVideo
    ? wb.derived.activeVideoProject.label
    : wb.space === 'code'
      ? `Meridian · ${wb.worktree}`
      : wb.lang === 'zh'
        ? meta.crumbCurrentZh
        : meta.crumbCurrentEn;

  return (
    <div className="app-frame">
      <TitleBar
        crumbRoot={crumbRoot}
        crumbCurrent={crumbCurrent}
        activeSpace={wb.space}
        videoMode={wb.videoMode}
        onChangeVideoMode={wb.setVideoMode}
        videoFrozen={!!wb.derived.videoAccount?.frozen}
        videoStaleCount={wb.videoStaleCount}
        onOpenVideoExport={() => {
          window.dispatchEvent(new CustomEvent('vw:open-export'));
        }}
        parallelCount={wb.derived.parallelCount}
        pendingCount={wb.derived.pendingCount}
        costUsd={wb.derived.liveCostUsd}
        lang={wb.lang}
        rightCollapsed={wb.rightCollapsed}
        onToggleRight={() => wb.setRightCollapsed((v) => !v)}
        onOpenInbox={() => {
          wb.setCeoTab('收件箱');
          wb.selectSpace('ceo');
        }}
        onOpenLive={() => wb.openRightTab('live')}
        onOpenOverview={() => wb.openRightTab('overview')}
        onOpenPalette={() => wb.setPaletteOpen(true)}
      />

      <div
        className={[
          'workspace-grid',
          isVideo ? 'is-video has-video-rail' : '',
          wb.leftCompact ? 'left-collapsed' : '',
          wb.rightCollapsed ? 'right-collapsed' : '',
        ]
          .filter(Boolean)
          .join(' ')}
      >
        <LeftRail
          lang={wb.lang}
          activeSpace={wb.space}
          activeWorktreeId={wb.activeWorktreeId}
          activeVideoProjectId={wb.activeVideoProjectId}
          videoProjects={wb.videoProjects}
          codeProjects={wb.codeProjects}
          compact={wb.leftCompact}
          expandedProjectIds={wb.expandedProjectIds}
          pendingCount={wb.derived.pendingCount}
          onSelectSpace={wb.selectSpace}
          onSelectWorktree={wb.handleSelectWorktree}
          onSelectVideoProject={wb.handleSelectVideoProject}
          onToggleProject={wb.handleToggleProject}
          onToggleCompact={() => wb.setLeftCompact((v) => !v)}
          onCreateVideoProject={wb.createVideoProject}
          onCreateWorktree={wb.createWorktree}
        />

        <CenterStageRouter />

        <RightTelemetryRail />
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
      <WorkbenchShell />
    </WorkbenchProvider>
  );
}
