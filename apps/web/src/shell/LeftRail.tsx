/**
 * Left Navigation Rail (2-part bidirectional design):
 * 1. Top Fixed Vertical Plugin Stack (`部门/员工切换`, `全局资产库`,
 *    `做法与模型组合 Hub`, `引擎接入`, `偏好设置`), separated by a `1px` hairline divider.
 * 2. Dynamic `{leftSlot}` registered by the active `code` or `video` studio
 *    (renders ZERO blank gutter when `leftSlot` is `null` or undefined).
 */
import type { ReactNode } from 'react';
import { LEFT_PLUGIN_STACK } from '../app/spaces.ts';
import type { EmployeeRecord, PluginOverlayId } from '../contracts/os.ts';
import { t, type Locale } from '../lib/i18n.ts';
import {
  BotIcon,
  EngineIcon,
  HubIcon,
  LibraryIcon,
  PanelLeftIcon,
  SettingsIcon,
} from './Icons.tsx';

export interface LeftRailProps {
  lang: Locale;
  compact: boolean;
  activeOverlay: PluginOverlayId | null;
  activeEmployee?: EmployeeRecord | null;
  pendingCount: number;
  kernelConnected?: boolean;
  onSelectOverlay: (overlay: PluginOverlayId | null) => void;
  onToggleCompact: () => void;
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
  activeEmployee,
  pendingCount,
  kernelConnected = false,
  onSelectOverlay,
  onToggleCompact,
  leftSlot,
}: LeftRailProps) {
  return (
    <aside className={`left-rail ${compact ? 'is-rail-compact' : ''}`} aria-label="主导航">
      <nav className="left-plugin-stack" aria-label="全局插件栏">
        {LEFT_PLUGIN_STACK.map((plugin) => {
          const label = lang === 'zh' ? plugin.labelZh : plugin.labelEn;
          const isActive = activeOverlay === plugin.id;
          return (
            <button
              key={plugin.id}
              type="button"
              className={`nav-item left-plugin-btn ${isActive ? 'is-active' : ''}`}
              aria-pressed={isActive}
              aria-label={compact ? label : undefined}
              title={compact ? label : plugin.descriptionZh}
              onClick={() => onSelectOverlay(isActive ? null : plugin.id)}
            >
              {pluginIcon(plugin.id)}
              <span className="nav-lbl ellipsis">{label}</span>
              {plugin.id === 'org' && activeEmployee && !compact && (
                <span className="nav-meta ellipsis">{activeEmployee.name}</span>
              )}
              {plugin.id === 'org' && pendingCount > 0 && (
                <span className="nav-badge num" aria-label={`${pendingCount} 项待确认`}>
                  {pendingCount}
                </span>
              )}
            </button>
          );
        })}
      </nav>

      {leftSlot != null && (
        <>
          <div className="left-stack-divider" role="separator" />
          <div className="left-slot-scroll">{leftSlot}</div>
        </>
      )}

      <div className="left-foot">
        <div
          className="left-foot-row"
          style={{ justifyContent: compact ? 'center' : 'space-between', alignItems: 'center' }}
        >
          {!compact && (
            <span className="dim" style={{ fontSize: 11, display: 'inline-flex', alignItems: 'center', gap: 6 }}>
              <span className={`sdot ${kernelConnected ? 'is-ok' : 'is-idle'}`} aria-hidden="true" />
              <span>{kernelConnected ? '内核已连接' : '预览模式'}</span>
            </span>
          )}
          <button
            type="button"
            className="tb-icon-btn"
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
