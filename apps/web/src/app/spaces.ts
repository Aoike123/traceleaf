/**
 * Declarative Space & Vertical Plugin Overlay Registry for Meridian's
 * 3-column WorkspaceViewRegistry shell and Cmd/Ctrl+K Command Palette.
 */
import type { PluginOverlayId, SpaceId } from '../contracts/os.ts';
import type { TranslationKey } from '../lib/i18n.ts';

export interface SpaceMeta {
  id: SpaceId;
  navKey: TranslationKey;
  crumbRootZh: string;
  crumbRootEn: string;
  crumbCurrentZh: string;
  crumbCurrentEn: string;
  keywords: string[];
}

export const SPACE_REGISTRY: Record<SpaceId, SpaceMeta> = {
  video: {
    id: 'video',
    navKey: 'nav.video',
    crumbRootZh: '视频制作',
    crumbRootEn: 'Video Studio',
    crumbCurrentZh: '画布与导演台',
    crumbCurrentEn: 'Canvas & Director',
    keywords: ['video', 'canvas', 'director', 'timeline', '视频', '画布', '导演台', '时间线'],
  },
  code: {
    id: 'code',
    navKey: 'nav.code',
    crumbRootZh: '代码研发',
    crumbRootEn: 'Code Studio',
    crumbCurrentZh: '工作分支',
    crumbCurrentEn: 'Worktree',
    keywords: ['code', 'worktree', 'diff', 'pty', 'browser', '代码', '分支', '终端', '浏览器'],
  },
  assets: {
    id: 'assets',
    navKey: 'nav.assets',
    crumbRootZh: '跨项目库',
    crumbRootEn: 'Libraries',
    crumbCurrentZh: '全局资产库',
    crumbCurrentEn: 'Asset Hub',
    keywords: ['assets', 'library', 'voice', 'timbre', 'template', '片库', '资产库', '音色', '模板', '回收站'],
  },
  workshop: {
    id: 'workshop',
    navKey: 'nav.workshop',
    crumbRootZh: '工作台插件',
    crumbRootEn: 'Plugins',
    crumbCurrentZh: '做法库',
    crumbCurrentEn: 'Workshop',
    keywords: ['workshop', 'method', 'sop', 'skill', '做法库', '标准流程', '步骤', '清洗'],
  },
  strategy: {
    id: 'strategy',
    navKey: 'nav.strategy',
    crumbRootZh: '工作台插件',
    crumbRootEn: 'Plugins',
    crumbCurrentZh: '做法与模型组合 Hub',
    crumbCurrentEn: 'Playbook & Combo Hub',
    keywords: ['strategy', 'roles', 'combo', 'hub', 'guardrails', '分工', '组合', '备用池', '护栏'],
  },
  engines: {
    id: 'engines',
    navKey: 'nav.engines',
    crumbRootZh: '工作台插件',
    crumbRootEn: 'Plugins',
    crumbCurrentZh: '引擎接入',
    crumbCurrentEn: 'Engines & Providers',
    keywords: ['engines', 'pool', 'cli', 'api', 'tts', '引擎', '算力池', '账号', '密钥', '模型'],
  },
  settings: {
    id: 'settings',
    navKey: 'nav.settings',
    crumbRootZh: '工作台插件',
    crumbRootEn: 'Plugins',
    crumbCurrentZh: '偏好设置',
    crumbCurrentEn: 'Preferences',
    keywords: ['settings', 'preferences', 'aspect', 'fps', '设置', '画幅', '语言', '快捷键'],
  },
};

export interface PluginEntryMeta {
  id: PluginOverlayId;
  labelZh: string;
  labelEn: string;
  descriptionZh: string;
  descriptionEn: string;
  keywords: string[];
}

export const LEFT_PLUGIN_STACK: readonly PluginEntryMeta[] = [
  {
    id: 'org',
    labelZh: '部门/员工切换',
    labelEn: 'Departments & Bots',
    descriptionZh: '按部门管理员工 (Bot)、角色与绑定工作区',
    descriptionEn: 'Manage departments, AI employees (bots), roles, and bound workspaces',
    keywords: ['department', 'employee', 'bot', 'org', '部门', '员工', '切换', '新建'],
  },
  {
    id: 'assets',
    labelZh: '全局资产库',
    labelEn: 'Global Asset Hub',
    descriptionZh: '跨项目复用画面、镜头、音色与模板，一键用到项目',
    descriptionEn: 'Reuse shots, clips, voices, and templates across projects',
    keywords: ['assets', 'library', 'voice', 'template', '资产库', '片库', '音色', '模板'],
  },
  {
    id: 'combo_hub',
    labelZh: '做法与模型组合 Hub',
    labelEn: 'Playbook & Combo Hub',
    descriptionZh: '配置 N:M 做法、ComboHub 备用池链与全局执行护栏',
    descriptionEn: 'Configure N:M playbooks, ComboHub fallback chains, and guardrails',
    keywords: ['combo', 'hub', 'method', 'sop', 'fallback', 'guardrails', '做法', '模型组合', '备用池'],
  },
  {
    id: 'engines',
    labelZh: '引擎接入',
    labelEn: 'Engine Connectors',
    descriptionZh: '管理对话引擎池、CLI 驱动、媒体/TTS 服务与真实测速',
    descriptionEn: 'Manage dialogue pools, CLI drivers, media/TTS providers, and probes',
    keywords: ['engines', 'pool', 'cli', 'api', 'tts', 'media', '引擎接入', '测速', '密钥'],
  },
  {
    id: 'settings',
    labelZh: '偏好设置',
    labelEn: 'Preferences',
    descriptionZh: 'D65 暗房语言、布局记忆、画幅默认值与系统诊断',
    descriptionEn: 'Obsidian theme language, layout memory, canvas defaults, and diagnostics',
    keywords: ['settings', 'preferences', 'language', '偏好设置', '快捷键', '诊断'],
  },
];

export const STUDIO_NAV_SPACES: readonly SpaceId[] = ['code', 'video'];
export const LIBRARY_NAV_SPACES: readonly SpaceId[] = ['assets', 'workshop'];
export const CONFIG_NAV_SPACES: readonly SpaceId[] = ['strategy', 'engines', 'settings'];
export const UTILITY_NAV_SPACES: readonly SpaceId[] = CONFIG_NAV_SPACES;

export interface ViewportSidebarYieldInput {
  viewportWidth: number;
  leftExpandedWidth?: number;
  leftCompactWidth?: number;
  rightExpandedWidth?: number;
  minCenterWidthNarrow?: number;
  minCenterWidthWide?: number;
}

export interface ViewportSidebarYieldPlan {
  viewportWidth: number;
  minCenterWidth: number;
  yieldRight: boolean;
  yieldLeft: boolean;
  overlaySidebars: boolean;
  effectiveLeftWidth: number;
  effectiveRightWidth: number;
  centerWidth: number;
}

/**
 * Computes narrow-viewport sidebar auto-yield so the center stage preserves
 * usable minimum width (>= 240px at 320px, >= 420px at 800px) without
 * crowding out primary navigation or workspace context.
 */
export function resolveViewportSidebarYield({
  viewportWidth,
  leftExpandedWidth = 236,
  leftCompactWidth = 52,
  rightExpandedWidth = 368,
  minCenterWidthNarrow = 240,
  minCenterWidthWide = 420,
}: ViewportSidebarYieldInput): ViewportSidebarYieldPlan {
  const safeViewport = Math.max(320, Math.round(viewportWidth));
  if (safeViewport <= 768) {
    const compactWidth = Math.min(leftCompactWidth, 48);
    const centerWidth = Math.max(minCenterWidthNarrow, safeViewport - compactWidth);
    return {
      viewportWidth: safeViewport,
      minCenterWidth: minCenterWidthNarrow,
      yieldRight: true,
      yieldLeft: true,
      overlaySidebars: true,
      effectiveLeftWidth: compactWidth,
      effectiveRightWidth: 0,
      centerWidth,
    };
  }

  if (leftExpandedWidth + rightExpandedWidth + minCenterWidthWide <= safeViewport) {
    return {
      viewportWidth: safeViewport,
      minCenterWidth: minCenterWidthWide,
      yieldRight: false,
      yieldLeft: false,
      overlaySidebars: false,
      effectiveLeftWidth: leftExpandedWidth,
      effectiveRightWidth: rightExpandedWidth,
      centerWidth: safeViewport - leftExpandedWidth - rightExpandedWidth,
    };
  }

  // First yield secondary right inspector so primary tree + center stage fit >= 420px (e.g. 800px)
  if (leftExpandedWidth + minCenterWidthWide <= safeViewport) {
    return {
      viewportWidth: safeViewport,
      minCenterWidth: minCenterWidthWide,
      yieldRight: true,
      yieldLeft: false,
      overlaySidebars: true,
      effectiveLeftWidth: leftExpandedWidth,
      effectiveRightWidth: 0,
      centerWidth: safeViewport - leftExpandedWidth,
    };
  }

  return {
    viewportWidth: safeViewport,
    minCenterWidth: minCenterWidthWide,
    yieldRight: true,
    yieldLeft: true,
    overlaySidebars: true,
    effectiveLeftWidth: leftCompactWidth,
    effectiveRightWidth: 0,
    centerWidth: Math.max(minCenterWidthWide, safeViewport - leftCompactWidth),
  };
}
