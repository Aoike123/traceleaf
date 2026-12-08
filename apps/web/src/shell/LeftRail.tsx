/**
 * Left Navigation Rail (2-part bidirectional design):
 * 1. Top Fixed Vertical Plugin Stack (`部门/员工切换`, `全局资产库`,
 *    `做法与模型组合 Hub`, `引擎接入`, `偏好设置`), separated by a `1px` hairline divider.
 * 2. Dynamic `{leftSlot}` registered by the active `code` or `video` studio
 *    (renders ZERO blank gutter when `leftSlot` is `null` or undefined).
 * 3. Compact mode retains a clean, accessible project-tree expand trigger when `leftSlot != null`.
 */
import type { ReactNode } from 'react';
import { LEFT_PLUGIN_STACK } from '../app/spaces.ts';
import { useOptionalWorkbench } from '../app/WorkbenchContext.tsx';
import type { DepartmentRecord, EmployeeRecord, PluginOverlayId } from '../contracts/os.ts';
import type { BridgeStatus } from '../lib/bridge.ts';
import { t, type Locale } from '../lib/i18n.ts';
import {
  BotIcon,
  EngineIcon,
  FolderIcon,
  HubIcon,
  LibraryIcon,
  PanelLeftIcon,
  SettingsIcon,
} from './Icons.tsx';
import { describeBridgeStatus } from './shellTelemetryHelpers.ts';

export { describeBridgeStatus };

export interface LeftRailProps {
  lang: Locale;
  compact: boolean;
  activeOverlay: PluginOverlayId | null;
  activeDepartment?: DepartmentRecord | null;
  activeEmployee?: EmployeeRecord | null;
  activeWorkspaceTitle?: string | null;
  pendingCount: number;
  kernelConnected?: boolean;
  bridgeStatus?: BridgeStatus;
  bridgeError?: string;
  onSelectOverlay: (overlay: PluginOverlayId | null) => void;
  onToggleCompact: () => void;
  onExpandProjectTree?: () => void;
  leftSlot?: ReactNode;
}

function pluginIcon(id: PluginOverlayId) {
  switch (id) {
    case 'org':
      return <BotIcon size={14} />;
    case 'assets':
      return <LibraryIcon size={14} />;
    case 'combo_hub':
      return <HubIcon size={14} />;
    case 'engines':
      return <EngineIcon size={14} />;
    case 'settings':
      return <SettingsIcon size={14} />;
  }
}

export function LeftRail({
  lang,
  compact,
  activeOverlay,
  activeDepartment,
  activeEmployee,
  activeWorkspaceTitle: activeWorkspaceTitleProp,
  pendingCount,
  kernelConnected = false,
  bridgeStatus,
  bridgeError,
  onSelectOverlay,
  onToggleCompact,
  onExpandProjectTree,
  leftSlot,
}: LeftRailProps) {
  const wb = useOptionalWorkbench();
  const effectiveStatus: BridgeStatus =
    bridgeStatus ?? (kernelConnected ? 'connected' : 'preview');
  const statusInfo = describeBridgeStatus(effectiveStatus, bridgeError);
  const employeeMeta = activeEmployee
    ? activeDepartment?.name
      ? `${activeDepartment.name} · ${activeEmployee.name}`
      : activeEmployee.name
    : undefined;
  const activeWorkspaceTitle =
    activeWorkspaceTitleProp ??
    (wb
      ? (wb.tauriWorkspaces.find((w) => w.id === wb.activeWorkspaceId)?.display_name ??
        (wb.lastStudio === 'video'
          ? wb.derived.activeVideoProject.label
          : (wb.codeProjects.find((g) => g.workspaceId === wb.activeWorkspaceId)?.label ??
            wb.worktree)))
      : undefined);
  const highRiskPendingCount = wb
    ? wb.derived.approvalCards.filter(
        (card) => !wb.resolvedApprovals[card.id] && card.kind === 'ambiguous_alert',
      ).length
    : 0;

  return (
    <aside className={`left-rail ${compact ? 'is-rail-compact' : ''}`} aria-label="主导航">
      <nav className="left-plugin-stack" aria-label="全局插件栏">
        {LEFT_PLUGIN_STACK.map((plugin) => {
          const label = lang === 'zh' ? plugin.labelZh : plugin.labelEn;
          const isActive = activeOverlay === plugin.id;
          const orgTooltip =
            plugin.id === 'org' && employeeMeta
              ? `${label}（当前：${employeeMeta}）`
              : compact
                ? label
                : plugin.descriptionZh;
          const compactAriaLabel =
            plugin.id === 'org' && pendingCount > 0
              ? `${orgTooltip} · ${pendingCount} 项待确认`
              : orgTooltip;
          return (
            <button
              key={plugin.id}
              type="button"
              className={`nav-item left-plugin-btn ${isActive ? 'is-active' : ''}`}
              aria-pressed={isActive}
              aria-label={compact ? compactAriaLabel : undefined}
              title={orgTooltip}
              onClick={() => onSelectOverlay(isActive ? null : plugin.id)}
            >
              {pluginIcon(plugin.id)}
              <span className="nav-lbl ellipsis">{label}</span>
              {plugin.id === 'org' && employeeMeta && !compact && (
                <span className="nav-meta ellipsis">{employeeMeta}</span>
              )}
              {plugin.id === 'org' && pendingCount > 0 && (
                <span
                  className={`nav-badge num ${highRiskPendingCount > 0 ? 'is-high-risk' : ''}`}
                  aria-hidden={compact || undefined}
                  aria-label={
                    compact
                      ? undefined
                      : highRiskPendingCount > 0
                        ? `${pendingCount} 项待确认（含 ${highRiskPendingCount} 项高风险告警）`
                        : `${pendingCount} 项待确认`
                  }
                >
                  {pendingCount}
                </span>
              )}
            </button>
          );
        })}
      </nav>

      {compact && leftSlot != null && (
        <div className="left-compact-tree-wrap">
          <button
            type="button"
            className="left-compact-tree-btn"
            aria-label={
              activeWorkspaceTitle
                ? `展开项目目录（${activeWorkspaceTitle}）`
                : '展开项目目录'
            }
            title={
              activeWorkspaceTitle
                ? `展开项目目录（${activeWorkspaceTitle}）`
                : '展开项目目录'
            }
            onClick={onExpandProjectTree ?? onToggleCompact}
          >
            <FolderIcon size={15} />
          </button>
        </div>
      )}

      {leftSlot != null && (
        <>
          <div className="left-stack-divider" role="separator" />
          <div className="left-slot-scroll">
            {activeWorkspaceTitle && (
              <div className="left-workspace-summary">
                <span className="left-workspace-title ellipsis" title={activeWorkspaceTitle}>
                  {activeWorkspaceTitle}
                </span>
                {pendingCount > 0 && (
                  <span
                    className={`nav-badge num ${highRiskPendingCount > 0 ? 'is-high-risk' : ''}`}
                    title={
                      highRiskPendingCount > 0
                        ? `${pendingCount} 项待审批/核实（含 ${highRiskPendingCount} 项高风险）`
                        : `${pendingCount} 项待审批/核实`
                    }
                  >
                    {pendingCount}
                  </span>
                )}
              </div>
            )}
            {leftSlot}
          </div>
        </>
      )}

      <div className="left-foot">
        <div
          className="left-foot-row"
          style={{ justifyContent: compact ? 'center' : 'space-between', alignItems: 'center' }}
        >
          {!compact && (
            <span className="left-foot-status" title={statusInfo.title}>
              <span className={`sdot ${statusInfo.dotClass}`} aria-hidden="true" />
              <span>{statusInfo.label}</span>
            </span>
          )}
          <button
            type="button"
            className="tb-icon-btn"
            aria-pressed={compact}
            onClick={onToggleCompact}
            title={t(lang, 'rail.toggleCompact')}
            aria-label={t(lang, 'rail.toggleCompact')}
          >
            <PanelLeftIcon />
          </button>
        </div>
      </div>
    </aside>
  );
}
