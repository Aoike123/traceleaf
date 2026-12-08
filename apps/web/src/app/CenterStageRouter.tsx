/**
 * Center Stage Router:
 * - Resolves and renders the active employee's studio dynamically via `StudioDescriptorRegistry`
 *   (no hardcoded `code` vs `video` JSX branching).
 * - When a top-left plugin overlay (`org`, `assets`, `combo_hub`, `engines`, `settings`)
 *   is active, mounts a clean contextual overlay panel above the stage; `Esc` (Tier 2)
 *   or clicking "返回工作区" closes the overlay directly back to the active employee viewport.
 */
import { useLayoutEffect, useRef } from 'react';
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
import { syncInertState } from '../shell/popoverFocus.ts';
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
  const studioHostRef = useRef<HTMLDivElement | null>(null);
  const overlayRef = useRef<HTMLElement | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const prevOverlayRef = useRef<typeof activeOverlay>(null);

  const requestCloseOverlay = () => {
    if (!nav.canCloseOverlay()) return;
    setActiveOverlay(null);
  };

  useEscapeLayer(
    2,
    Boolean(activeOverlay),
    () => {
      requestCloseOverlay();
      return true;
    },
    'plugin-overlay',
    overlayRef,
  );

  useLayoutEffect(() => {
    syncInertState(studioHostRef.current, Boolean(activeOverlay));
  }, [activeOverlay]);

  useLayoutEffect(() => {
    const prev = prevOverlayRef.current;
    prevOverlayRef.current = activeOverlay;
    if (activeOverlay && !prev) {
      openerRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      overlayRef.current?.focus({ preventScroll: true });
    } else if (!activeOverlay && prev) {
      const target = openerRef.current;
      openerRef.current = null;
      const active = document.activeElement;
      const ownedByOverlay =
        active === null ||
        active.tagName === 'BODY' ||
        Boolean(overlayRef.current?.contains(active));
      if (ownedByOverlay && target && target.isConnected) {
        target.focus({ preventScroll: true });
      }
    }
  }, [activeOverlay]);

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
      <div
        ref={studioHostRef}
        className="center-stage-host"
        aria-hidden={Boolean(activeOverlay)}
      >
        {studioDescriptor ? (
          studioDescriptor.renderCenterStage(stageProps)
        ) : (
          <DefaultRegisteredStudioHost {...stageProps} />
        )}
      </div>

      {activeOverlay && (
        <section
          ref={overlayRef}
          className="plugin-overlay-layer"
          role="dialog"
          aria-label={activePluginMeta?.labelZh ?? '工作台插件'}
          tabIndex={-1}
        >
          <header className="plugin-overlay-head">
            <div className="plugin-overlay-crumb">
              <strong>{activePluginMeta?.labelZh}</strong>
              <span className="dim">{activePluginMeta?.descriptionZh}</span>
            </div>
            <button
              type="button"
              className="btn-ghost is-compact"
              onClick={requestCloseOverlay}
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
