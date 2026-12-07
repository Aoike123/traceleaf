/**
 * Center Stage Router:
 * - Always renders the active digital employee's studio (`code` or `video`).
 * - When a top-left plugin overlay (`org`, `assets`, `combo_hub`, `engines`, `settings`)
 *   is active, mounts a clean contextual overlay panel above the stage; `Esc` (Tier 2)
 *   or clicking "返回工作区" closes the overlay directly back to the active employee viewport.
 */
import { useEscapeLayer } from '../app/contexts/ShellNavigationContext.tsx';
import { LEFT_PLUGIN_STACK } from '../app/spaces.ts';
import {
  useKernelSession,
  useOperationsCatalog,
  useShellNavigation,
  useVideoWorkspace,
} from '../app/WorkbenchContext.tsx';
import { AssetHubStage } from '../stages/assets/AssetHubStage.tsx';
import { EnginesStage } from '../stages/engines/EnginesStage.tsx';
import { OrgSwitchDrawer } from '../stages/org/OrgSwitchDrawer.tsx';
import { SettingsStage } from '../stages/settings/SettingsStage.tsx';
import { StrategyStage } from '../stages/strategy/StrategyStage.tsx';
import { CodeStudioStage } from '../studios/code/CodeStudioStage.tsx';
import { VideoStudioStage } from '../studios/video/VideoStudioStage.tsx';

export function CenterStageRouter() {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const video = useVideoWorkspace();
  const session = useKernelSession();
  const { space, activeOverlay, setActiveOverlay } = nav;
  const { derived, actions } = session;
  const playbookError = ops.methodsError || ops.accountError || derived.bindings.error;

  useEscapeLayer(2, Boolean(activeOverlay), () => {
    setActiveOverlay(null);
    return true;
  });

  const activePluginMeta = activeOverlay
    ? LEFT_PLUGIN_STACK.find((p) => p.id === activeOverlay) ?? null
    : null;

  const effectiveStudio =
    session.activeEmployee?.view_kind ?? (space === 'video' ? 'video' : 'code');

  return (
    <main className="center-stage">
      {effectiveStudio === 'code' ? (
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
          modelOptions={session.availableModels}
          effortOptions={nav.effortOptions}
          onSend={actions.handleCodeSend}
          onSteerTurn={
            derived.activeCodeThread
              ? async (text) => {
                  await session.steerTurn(derived.activeCodeThread!.id, text);
                }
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
          onNotify={(text) => actions.pushMessage('code', text)}
        />
      ) : (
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

      {activeOverlay && (
        <section
          className="plugin-overlay-layer"
          role="dialog"
          aria-label={activePluginMeta?.labelZh ?? '工作台插件'}
        >
          <header className="plugin-overlay-head">
            <div className="plugin-overlay-crumb">
              <strong>{activePluginMeta?.labelZh}</strong>
              <span className="dim">{activePluginMeta?.descriptionZh}</span>
            </div>
            <button
              type="button"
              className="btn-ghost is-compact"
              onClick={() => setActiveOverlay(null)}
            >
              返回当前工作区 · Esc
            </button>
          </header>

          <div className="plugin-overlay-body">
            {activeOverlay === 'org' && <OrgSwitchDrawer />}

            {activeOverlay === 'assets' && (
              <AssetHubStage videoProjects={ops.videoProjects} />
            )}

            {activeOverlay === 'combo_hub' && (
              <StrategyStage
                profiles={ops.profilesData}
                error={ops.rolesError}
                onChange={ops.refreshOperations}
                roles={ops.rolesCatalog}
                routes={ops.roleRoutes}
                poolOptions={derived.poolOptions}
                onChangeRoute={actions.handleChangeRoute}
              />
            )}

            {activeOverlay === 'engines' && (
              <EnginesStage
                endpoints={ops.endpoints}
                strategies={ops.poolStrategies}
                cliPresets={ops.cliPresets}
                onToggleEndpoint={actions.handleToggleEndpoint}
                onDeleteEndpoint={actions.handleDeleteEndpoint}
                onProbeEndpoint={actions.handleProbeEndpoint}
                onChangeStrategy={actions.handleChangeStrategy}
                onAddEndpoint={actions.handleAddEndpoint}
                onAddCliEndpoint={actions.handleAddCliEndpoint}
              />
            )}

            {activeOverlay === 'settings' && (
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
                onOpenRightHistory={() => {
                  setActiveOverlay(null);
                  nav.openRightTab('history');
                }}
              />
            )}
          </div>
        </section>
      )}
    </main>
  );
}
