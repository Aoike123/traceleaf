/**
 * Declarative Space Registry for Meridian's 4-group, 7-entry global navigation,
 * top breadcrumbs, and Cmd/Ctrl+K Command Palette.
 */
import type { SpaceId } from '../contracts/os.ts';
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
  ceo: {
    id: 'ceo',
    navKey: 'nav.ceo',
    crumbRootZh: '指挥',
    crumbRootEn: 'Command',
    crumbCurrentZh: '总览与收件箱',
    crumbCurrentEn: 'Overview & Inbox',
    keywords: ['ceo', 'inbox', 'approval', 'browser', '总览', '收件箱', '审批', '浏览器', '账号', '日报'],
  },
  video: {
    id: 'video',
    navKey: 'nav.video',
    crumbRootZh: '视频项目',
    crumbRootEn: 'Video Project',
    crumbCurrentZh: '画布',
    crumbCurrentEn: 'Canvas',
    keywords: ['video', 'canvas', 'director', 'timeline', '视频', '画布', '导演台', '时间线'],
  },
  code: {
    id: 'code',
    navKey: 'nav.code',
    crumbRootZh: '代码项目',
    crumbRootEn: 'Code Project',
    crumbCurrentZh: '工作分支',
    crumbCurrentEn: 'Worktree',
    keywords: ['code', 'worktree', 'diff', 'pty', 'browser', '代码', '分支', '终端', '浏览器'],
  },
  assets: {
    id: 'assets',
    navKey: 'nav.assets',
    crumbRootZh: '跨项目库',
    crumbRootEn: 'Libraries',
    crumbCurrentZh: '片库',
    crumbCurrentEn: 'Asset Hub',
    keywords: ['assets', 'library', 'voice', 'timbre', 'template', '片库', '素材库', '音色', '模板', '回收站'],
  },
  workshop: {
    id: 'workshop',
    navKey: 'nav.workshop',
    crumbRootZh: '跨项目库',
    crumbRootEn: 'Libraries',
    crumbCurrentZh: '做法库',
    crumbCurrentEn: 'Workshop',
    keywords: ['workshop', 'method', 'sop', 'skill', '做法库', '标准流程', '步骤', '清洗'],
  },
  strategy: {
    id: 'strategy',
    navKey: 'nav.strategy',
    crumbRootZh: '机器配置',
    crumbRootEn: 'Configuration',
    crumbCurrentZh: '分工与策略',
    crumbCurrentEn: 'Strategy & Guardrails',
    keywords: ['strategy', 'roles', 'matrix', 'guardrails', '分工', '策略', '矩阵', '档位', '护栏'],
  },
  engines: {
    id: 'engines',
    navKey: 'nav.engines',
    crumbRootZh: '机器配置',
    crumbRootEn: 'Configuration',
    crumbCurrentZh: '引擎与模型',
    crumbCurrentEn: 'Engines & Providers',
    keywords: ['engines', 'pool', 'cli', 'api', 'tts', '引擎', '算力池', '账号', '密钥', '模型'],
  },
  settings: {
    id: 'settings',
    navKey: 'nav.settings',
    crumbRootZh: '机器配置',
    crumbRootEn: 'Configuration',
    crumbCurrentZh: '偏好设置',
    crumbCurrentEn: 'Preferences',
    keywords: ['settings', 'preferences', 'aspect', 'fps', '设置', '画幅', '语言', '快捷键'],
  },
};

export const PRIMARY_NAV_SPACES: readonly SpaceId[] = ['ceo'];
export const LIBRARY_NAV_SPACES: readonly SpaceId[] = ['assets', 'workshop'];
export const CONFIG_NAV_SPACES: readonly SpaceId[] = ['strategy', 'engines', 'settings'];
export const UTILITY_NAV_SPACES: readonly SpaceId[] = CONFIG_NAV_SPACES;
