/**
 * Center stage router consuming WorkbenchContext directly.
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
import { useWorkbench } from './WorkbenchContext.tsx';

export function CenterStageRouter() {
  const wb = useWorkbench();
  const { space, derived, actions } = wb;

  const activeLogs =
    space === 'code' ? wb.codeLog : space === 'ceo' ? wb.ceoLog : [];

  return (
    <main className="center-stage">
      {space === 'ceo' && (
        <CeoInboxStage
          tab={wb.ceoTab}
          onChangeTab={wb.setCeoTab}
          viewData={wb.ceoViewData}
          runningTasks={derived.runningTasks}
          kernelConnected={wb.bridge.kernelConnected}
          approvals={derived.approvalCards}
          accounts={wb.accountsData}
          accountError={wb.accountError}
          inboxError={wb.inboxError}
          onAccountsChanged={wb.refreshOperations}
          resolvedApprovals={wb.resolvedApprovals}
          runningTaskIds={wb.runningTaskIds}
          browserState={wb.browserState}
          queue={wb.ceoQueue}
          model={wb.model}
          effort={wb.effort}
          route={wb.route}
          modelOptions={wb.modelOptions}
          effortOptions={wb.effortOptions}
          routeOptions={wb.routeOptions}
          parallelCount={derived.parallelCount}
          pendingCount={derived.pendingCount}
          liveCostUsd={derived.liveCostUsd}
          onResolveApproval={actions.handleResolveApproval}
          onOpenSpace={wb.selectSpace}
          onToggleRunning={(id) =>
            wb.setRunningTaskIds((prev) =>
              prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
            )
          }
          onSend={actions.handleCeoSend}
          onAddQueue={(text) =>
            wb.setCeoQueue((prev) => [...prev, { id: `cq_${Date.now()}`, text }])
          }
          onRemoveQueue={(id) =>
            wb.setCeoQueue((prev) => prev.filter((q) => q.id !== id))
          }
          onChangeModel={wb.setModel}
          onChangeEffort={wb.setEffort}
          onChangeRoute={wb.setRoute}
        />
      )}

      {space === 'code' && (
        <CodeStudioStage
          key={wb.worktree}
          worktree={wb.worktree}
          codePort={wb.codePort}
          sessionCtx={wb.codeSessionCtx}
          activeThread={derived.activeCodeThread}
          seedContext={wb.worktreeSeedContexts[wb.worktree] ?? null}
          scope={derived.codeScope}
          methods={wb.methodsData}
          catalogError={wb.catalogError}
          run={wb.codeRuns[wb.worktree]}
          onLaunch={wb.launchCodeRun}
          messages={wb.codeMessages}
          queue={wb.codeQueue}
          model={wb.model}
          effort={wb.effort}
          route={wb.route}
          modelOptions={wb.modelOptions}
          effortOptions={wb.effortOptions}
          routeOptions={wb.routeOptions}
          onSend={actions.handleCodeSend}
          onSteerTurn={
            derived.activeCodeThread
              ? async (text) => { await wb.steerTurn(derived.activeCodeThread!.id, text); }
              : undefined
          }
          onCancelTurn={
            derived.activeCodeThread
              ? () => wb.cancelTurn(derived.activeCodeThread!.id)
              : undefined
          }
          onForkThread={
            derived.activeCodeThread
              ? async (fromNodeId, title) => {
                  await wb.forkThread(derived.activeCodeThread!.id, fromNodeId, title);
                }
              : undefined
          }
          onAddQueue={(text) =>
            wb.setCodeQueue((prev) => [...prev, { id: `kq_${Date.now()}`, text }])
          }
          onRemoveQueue={(id) =>
            wb.setCodeQueue((prev) => prev.filter((q) => q.id !== id))
          }
          onChangeModel={wb.setModel}
          onChangeEffort={wb.setEffort}
          onChangeRoute={wb.setRoute}
          onNotify={(text) => actions.pushMessage('code', text)}
        />
      )}

      {space === 'video' && (
        <VideoStudioStage
          key={derived.activeVideoProject.id}
          project={derived.activeVideoProject}
          projects={wb.videoProjects}
          mode={wb.videoMode}
          frozen={!!derived.videoAccount?.frozen}
          kernelConnected={wb.bridge.kernelConnected}
          workspaceContext={wb.videoSessionCtx}
          activeThreadId={derived.activeVideoThread?.id ?? null}
          run={derived.videoRun}
          method={derived.currentMethod}
          version={derived.currentVersion}
          bindings={derived.bindings.data}
          playbookError={wb.playbookError}
          focusedSelection={wb.videoFocusSelection}
          pendingInspectorPatch={wb.pendingInspectorPatch}
          onChangeMode={wb.setVideoMode}
          onFocusSelection={wb.setVideoFocusSelection}
          onClearPendingInspectorPatch={wb.clearPendingInspectorPatch}
          onSendDirectorTurn={(text, focus) => wb.handleAssistantSend(text, focus)}
          onForkDirectorThread={
            derived.activeVideoThread
              ? async (fromNodeId, title) => {
                  await wb.forkThread(derived.activeVideoThread!.id, fromNodeId, title);
                }
              : undefined
          }
        />
      )}

      {space === 'assets' && (
        <AssetHubStage videoProjects={wb.videoProjects} />
      )}

      {space === 'workshop' && (
        <WorkshopStage
          methods={wb.methodsData}
          videoProjects={wb.videoProjects}
          activeVideoProjectId={wb.activeVideoProjectId}
          onChange={wb.refreshOperations}
        />
      )}

      {space === 'strategy' && (
        <StrategyStage
          methods={wb.methodsData}
          accounts={wb.accountsData}
          profiles={wb.profilesData}
          error={wb.rolesError}
          onChange={wb.refreshOperations}
          roles={wb.rolesCatalog}
          routes={wb.roleRoutes}
          poolOptions={derived.poolOptions}
          onChangeRoute={actions.handleChangeRoute}
        />
      )}

      {space === 'engines' && (
        <EnginesStage
          endpoints={wb.endpoints}
          strategies={wb.poolStrategies}
          cliPresets={wb.cliPresets}
          onToggleEndpoint={actions.handleToggleEndpoint}
          onSimulateCooldown={actions.handleSimulateCooldown}
          onChangeStrategy={actions.handleChangeStrategy}
          onAddEndpoint={actions.handleAddEndpoint}
          onAddCliEndpoint={actions.handleAddCliEndpoint}
        />
      )}

      {space === 'settings' && (
        <SettingsStage
          lang={wb.lang}
          leftCompact={wb.leftCompact}
          rightCollapsed={wb.rightCollapsed}
          videoAutoCompact={wb.videoAutoCompact}
          cacheBytes={derived.cacheBytes}
          kernelConnected={wb.bridge.kernelConnected}
          onChangeLang={wb.setLang}
          onToggleLeftCompact={wb.setLeftCompact}
          onToggleRightCollapsed={wb.setRightCollapsed}
          onToggleVideoAutoCompact={wb.setVideoAutoCompact}
          onOpenRightHistory={() => wb.openRightTab('history')}
        />
      )}

      {(space === 'ceo' || space === 'code') && (
        <ActivityLogBar
          lines={activeLogs}
          onClear={() => wb.clearLogs(space === 'code' ? 'code' : 'ceo')}
        />
      )}
    </main>
  );
}
