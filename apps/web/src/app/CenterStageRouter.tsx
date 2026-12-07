/**
 * Center stage router consuming domain-specific workbench contexts.
 * Global IA: `ceo`, `video`, `code`, `assets`, `workshop`, `strategy`, `engines`, `settings`.
 * Browser collaboration lives in-thread (`InlineBrowserCard`); Cleanup lives inside RightRail History.
 */
import { ActivityLogBar } from '../shell/ActivityLogBar.tsx';
import { AssetHubStage } from '../stages/assets/AssetHubStage.tsx';
import { CeoInboxStage } from '../stages/ceo/CeoInboxStage.tsx';
import { EnginesStage } from '../stages/engines/EnginesStage.tsx';
import { SettingsStage } from '../stages/settings/SettingsStage.tsx';
import { StrategyStage } from '../stages/strategy/StrategyStage.tsx';
import { WorkshopStage } from '../stages/workshop/WorkshopStage.tsx';
import { CodeStudioStage } from '../studios/code/CodeStudioStage.tsx';
import { VideoStudioStage } from '../studios/video/VideoStudioStage.tsx';
import {
  useKernelSession,
  useOperationsCatalog,
  useShellNavigation,
  useVideoWorkspace,
} from './WorkbenchContext.tsx';

export function CenterStageRouter() {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const video = useVideoWorkspace();
  const session = useKernelSession();
  const { space } = nav;
  const { derived, actions } = session;
  const playbookError = ops.methodsError || ops.accountError || derived.bindings.error;

  const activeLogs =
    space === 'code' ? ops.codeLog : space === 'ceo' ? ops.ceoLog : [];

  return (
    <main className="center-stage">
      {space === 'ceo' && (
        <CeoInboxStage
          tab={nav.ceoTab}
          onChangeTab={nav.setCeoTab}
          viewData={ops.ceoViewData}
          runningTasks={derived.runningTasks}
          kernelConnected={ops.bridge.kernelConnected}
          approvals={derived.approvalCards}
          accounts={ops.accountsData}
          accountError={ops.accountError}
          inboxError={ops.inboxError}
          onAccountsChanged={ops.refreshOperations}
          resolvedApprovals={ops.resolvedApprovals}
          runningTaskIds={nav.runningTaskIds}
          browserState={video.browserState}
          queue={session.ceoQueue}
          model={nav.model}
          effort={nav.effort}
          route={nav.route}
          modelOptions={nav.modelOptions}
          effortOptions={nav.effortOptions}
          routeOptions={nav.routeOptions}
          parallelCount={derived.parallelCount}
          pendingCount={derived.pendingCount}
          liveCostUsd={derived.liveCostUsd}
          onResolveApproval={actions.handleResolveApproval}
          onOpenSpace={nav.selectSpace}
          onToggleRunning={(id) =>
            nav.setRunningTaskIds((prev) =>
              prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
            )
          }
          onSend={actions.handleCeoSend}
          onAddQueue={(text) =>
            session.setCeoQueue((prev) => [...prev, { id: `cq_${Date.now()}`, text }])
          }
          onRemoveQueue={(id) =>
            session.setCeoQueue((prev) => prev.filter((q) => q.id !== id))
          }
          onChangeModel={nav.setModel}
          onChangeEffort={nav.setEffort}
          onChangeRoute={nav.setRoute}
        />
      )}

      {space === 'code' && (
        <CodeStudioStage
          key={session.worktree}
          worktree={session.worktree}
          codePort={session.codePort}
          sessionCtx={session.codeSessionCtx}
          activeThread={derived.activeCodeThread}
          seedContext={ops.worktreeSeedContexts[session.worktree] ?? null}
          scope={derived.codeScope}
          methods={ops.methodsData}
          catalogError={ops.catalogError}
          run={ops.codeRuns[session.worktree]}
          onLaunch={session.launchCodeRun}
          messages={session.codeMessages}
          queue={session.codeQueue}
          model={nav.model}
          effort={nav.effort}
          route={nav.route}
          modelOptions={nav.modelOptions}
          effortOptions={nav.effortOptions}
          routeOptions={nav.routeOptions}
          onSend={actions.handleCodeSend}
          onSteerTurn={
            derived.activeCodeThread
              ? async (text) => { await session.steerTurn(derived.activeCodeThread!.id, text); }
              : undefined
          }
          onCancelTurn={
            derived.activeCodeThread
              ? () => session.cancelTurn(derived.activeCodeThread!.id)
              : undefined
          }
          onForkThread={
            derived.activeCodeThread
              ? async (fromNodeId, title) => {
                  await session.forkThread(derived.activeCodeThread!.id, fromNodeId, title);
                }
              : undefined
          }
          onAddQueue={(text) =>
            session.setCodeQueue((prev) => [...prev, { id: `kq_${Date.now()}`, text }])
          }
          onRemoveQueue={(id) =>
            session.setCodeQueue((prev) => prev.filter((q) => q.id !== id))
          }
          onChangeModel={nav.setModel}
          onChangeEffort={nav.setEffort}
          onChangeRoute={nav.setRoute}
          onNotify={(text) => actions.pushMessage('code', text)}
        />
      )}

      {space === 'video' && (
        <VideoStudioStage
          key={derived.activeVideoProject.id}
          project={derived.activeVideoProject}
          projects={ops.videoProjects}
          mode={video.videoMode}
          frozen={!!derived.videoAccount?.frozen}
          kernelConnected={ops.bridge.kernelConnected}
          workspaceContext={session.videoSessionCtx}
          activeThreadId={derived.activeVideoThread?.id ?? null}
          run={derived.videoRun}
          method={derived.currentMethod}
          version={derived.currentVersion}
          bindings={derived.bindings.data}
          playbookError={playbookError}
          focusedSelection={video.videoFocusSelection}
          pendingInspectorPatch={video.pendingInspectorPatch}
          onChangeMode={video.setVideoMode}
          onFocusSelection={video.setVideoFocusSelection}
          onClearPendingInspectorPatch={video.clearPendingInspectorPatch}
          onSendDirectorTurn={(text, focus) => session.handleAssistantSend(text, focus)}
          onForkDirectorThread={
            derived.activeVideoThread
              ? async (fromNodeId, title) => {
                  await session.forkThread(derived.activeVideoThread!.id, fromNodeId, title);
                }
              : undefined
          }
        />
      )}

      {space === 'assets' && (
        <AssetHubStage videoProjects={ops.videoProjects} />
      )}

      {space === 'workshop' && (
        <WorkshopStage
          methods={ops.methodsData}
          videoProjects={ops.videoProjects}
          activeVideoProjectId={video.activeVideoProjectId}
          onChange={ops.refreshOperations}
        />
      )}

      {space === 'strategy' && (
        <StrategyStage
          methods={ops.methodsData}
          accounts={ops.accountsData}
          profiles={ops.profilesData}
          error={ops.rolesError}
          onChange={ops.refreshOperations}
          roles={ops.rolesCatalog}
          routes={ops.roleRoutes}
          poolOptions={derived.poolOptions}
          onChangeRoute={actions.handleChangeRoute}
        />
      )}

      {space === 'engines' && (
        <EnginesStage
          endpoints={ops.endpoints}
          strategies={ops.poolStrategies}
          cliPresets={ops.cliPresets}
          kernelConnected={ops.bridge.kernelConnected}
          onToggleEndpoint={actions.handleToggleEndpoint}
          onSimulateCooldown={actions.handleSimulateCooldown}
          onChangeStrategy={actions.handleChangeStrategy}
          onAddEndpoint={actions.handleAddEndpoint}
          onAddCliEndpoint={actions.handleAddCliEndpoint}
        />
      )}

      {space === 'settings' && (
        <SettingsStage
          lang={nav.lang}
          leftCompact={nav.leftCompact}
          rightCollapsed={nav.rightCollapsed}
          videoAutoCompact={nav.videoAutoCompact}
          cacheBytes={derived.cacheBytes}
          kernelConnected={ops.bridge.kernelConnected}
          onChangeLang={nav.setLang}
          onToggleLeftCompact={nav.setLeftCompact}
          onToggleRightCollapsed={nav.setRightCollapsed}
          onToggleVideoAutoCompact={nav.setVideoAutoCompact}
          onOpenRightHistory={() => nav.openRightTab('history')}
        />
      )}

      {(space === 'ceo' || space === 'code') && (
        <ActivityLogBar
          lines={activeLogs}
          onClear={() => ops.clearLogs(space === 'code' ? 'code' : 'ceo')}
        />
      )}
    </main>
  );
}
