/**
 * Center Stage Router:
 * - Resolves and renders the active employee's studio dynamically via `StudioDescriptorRegistry`
 *   (no hardcoded `code` vs `video` JSX branching).
 * - When a top-left plugin overlay (`org`, `assets`, `combo_hub`, `engines`, `settings`)
 *   is active, mounts a clean contextual overlay panel above the stage; `Esc` (Tier 2)
 *   or clicking "返回工作区" closes the overlay directly back to the active employee viewport.
 */
import { useEscapeLayer } from '../app/contexts/ShellNavigationContext.tsx';
import {
  DefaultRegisteredStudioHost,
  ensureBuiltinStudiosRegistered,
} from '../app/registerBuiltinStudios.tsx';
import { LEFT_PLUGIN_STACK } from '../app/spaces.ts';
import {
  useKernelSession,
  useOperationsCatalog,
  useShellNavigation,
} from '../app/WorkbenchContext.tsx';
import { useStudioDescriptor } from '../app/WorkspaceViewRegistry.tsx';
import { AssetHubStage } from '../stages/assets/AssetHubStage.tsx';
import { EnginesStage } from '../stages/engines/EnginesStage.tsx';
import { OrgSwitchDrawer } from '../stages/org/OrgSwitchDrawer.tsx';
import { SettingsStage } from '../stages/settings/SettingsStage.tsx';
import { StrategyStage } from '../stages/strategy/StrategyStage.tsx';

ensureBuiltinStudiosRegistered();

export function CenterStageRouter() {
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const session = useKernelSession();
  const { space, activeOverlay, setActiveOverlay } = nav;
  const { derived, actions } = session;

  useEscapeLayer(2, Boolean(activeOverlay), () => {
    setActiveOverlay(null);
    return true;
  });

  const activePluginMeta = activeOverlay
    ? LEFT_PLUGIN_STACK.find((p) => p.id === activeOverlay) ?? null
    : null;

  const effectiveStudio = session.activeEmployee?.view_kind ?? nav.lastStudio ?? space;
  const studioDescriptor = useStudioDescriptor(effectiveStudio);

  const stageProps = {
    studioId: effectiveStudio,
    activeEmployee: session.activeEmployee,
    activeThread: session.activeThread,
    kernelConnected: ops.bridge.kernelConnected,
    onNotify: (text: string) => actions.pushMessage(effectiveStudio === 'code' ? 'code' : 'ops', text),
  };

  return (
    <main className="center-stage">
      {studioDescriptor ? (
        studioDescriptor.renderCenterStage(stageProps)
      ) : (
        <DefaultRegisteredStudioHost {...stageProps} />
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
                mediaDriverDescriptors={ops.mediaDriverDescriptors}
                bridgeStatus={ops.bridgeStatus}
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
                bridgeStatus={ops.bridgeStatus}
                bridgeError={ops.bridgeError}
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
