/**
 * Bilingual dictionary (zh / en) aligned with plain creator-first naming
 * across Command, Projects, Global Libraries, and Machine Config.
 */
export type Locale = 'zh' | 'en';

export const TRANSLATIONS = {
  zh: {
    'nav.ceo': '总览',
    'nav.video': '视频项目',
    'nav.code': '代码项目',
    'nav.assets': '片库',
    'nav.workshop': '做法库',
    'nav.strategy': '分工与策略',
    'nav.engines': '引擎与模型',
    'nav.settings': '偏好设置',

    'titlebar.parallel': '项进行中',
    'titlebar.pending': '待拍板',
    'titlebar.cost': '花费',
    'titlebar.quickJump': '快速跳转',
    'titlebar.toggleRight': '展开 / 收起右栏',
    'titlebar.openInbox': '前往总览收件箱',
    'titlebar.openLive': '查看进行中的任务',
    'titlebar.openOverview': '查看当前成本与额度',

    'rail.command': '指挥',
    'rail.videoProjects': '视频项目',
    'rail.codeProjects': '代码项目',
    'rail.libraries': '跨项目库',
    'rail.config': '机器配置',
    'rail.newVideo': '新建视频项目',
    'rail.newWorktree': '新建开发分支',
    'rail.toggleCompact': '展开 / 收拢主导航',
    'rail.videoPlaceholder': '输入新视频项目名称，回车创建',
    'rail.worktreePlaceholder': '输入分支任务名称，回车创建',
    'rail.forkBranch': '分叉',

    'rtab.assistant': '助手',
    'rtab.inspector': '属性',
    'rtab.telemetry': '遥测',
    'rtab.live': '实时',
    'rtab.overview': '成本与额度',
    'rtab.quota': '额度',
    'rtab.history': '历史',
    'rtab.refresh': '刷新数据',

    'palette.placeholder': '搜索页面、视频项目、代码分支、片库或操作…',
    'palette.empty': '没有找到匹配的条目',
    'palette.spaces': '工作区导航',
    'palette.video': '视频项目',
    'palette.code': '代码分支',
    'palette.actions': '快捷操作',

    'thread.fork': '分叉对话',
    'thread.forkedFrom': '分叉自',
    'thread.branchLeaf': '当前分支',
    'thread.reasoning': '思考过程',
    'thread.output': '回复正文',
    'thread.workedSteps': '执行轨迹',

    'code.worktreePrepare': '准备隔离副本',
    'code.worktreeRefresh': '刷新改动',
    'code.mergeCheck': '检查可合入性',
    'code.ptyRun': '运行命令',
    'code.ptyPlaceholder': '在当前隔离分支执行命令，按 Enter 运行…',
    'code.ptyAllocated': '交互终端',
    'code.ptyPipeMode': '管道模式',
    'code.revertFile': '还原此文件',
    'code.inspectFile': '查看文件',

    'video.modeCanvas': '画布',
    'video.modeDirector': '导演台',
    'video.phaseGateApprove': '确认进入下一阶段',
    'video.contextLocked': '已锁定上下文',
    'video.inspectorApply': '应用属性修改',
  },
  en: {
    'nav.ceo': 'Overview',
    'nav.video': 'Video Projects',
    'nav.code': 'Code Projects',
    'nav.assets': 'Asset Hub',
    'nav.workshop': 'Workshop',
    'nav.strategy': 'Strategy & Policy',
    'nav.engines': 'Engines & Models',
    'nav.settings': 'Preferences',

    'titlebar.parallel': 'running',
    'titlebar.pending': 'Pending',
    'titlebar.cost': 'Cost',
    'titlebar.quickJump': 'Quick Jump',
    'titlebar.toggleRight': 'Toggle Right Rail',
    'titlebar.openInbox': 'Open Overview Inbox',
    'titlebar.openLive': 'Inspect live runs',
    'titlebar.openOverview': 'Inspect cost & quota',

    'rail.command': 'Command',
    'rail.videoProjects': 'Video Projects',
    'rail.codeProjects': 'Code Projects',
    'rail.libraries': 'Libraries',
    'rail.config': 'Config',
    'rail.newVideo': 'New Video Project',
    'rail.newWorktree': 'New Worktree',
    'rail.toggleCompact': 'Expand / Collapse Navigation',
    'rail.videoPlaceholder': 'Video project title, press Enter',
    'rail.worktreePlaceholder': 'Task branch name, press Enter',
    'rail.forkBranch': 'Fork',

    'rtab.assistant': 'Assistant',
    'rtab.inspector': 'Inspector',
    'rtab.telemetry': 'Telemetry',
    'rtab.live': 'Live',
    'rtab.overview': 'Cost & Quota',
    'rtab.quota': 'Quota',
    'rtab.history': 'History',
    'rtab.refresh': 'Refresh data',

    'palette.placeholder': 'Jump to pages, video projects, branches, assets, or actions…',
    'palette.empty': 'No matching item or action',
    'palette.spaces': 'Navigation',
    'palette.video': 'Video Projects',
    'palette.code': 'Code Branches',
    'palette.actions': 'Quick Actions',

    'thread.fork': 'Fork Thread',
    'thread.forkedFrom': 'Forked from',
    'thread.branchLeaf': 'Active branch',
    'thread.reasoning': 'Reasoning',
    'thread.output': 'Output',
    'thread.workedSteps': 'Worked Steps',

    'code.worktreePrepare': 'Prepare Worktree',
    'code.worktreeRefresh': 'Refresh Diffs',
    'code.mergeCheck': 'Check Merge Readiness',
    'code.ptyRun': 'Run',
    'code.ptyPlaceholder': 'Run command inside worktree, press Enter…',
    'code.ptyAllocated': 'PTY',
    'code.ptyPipeMode': 'Pipes',
    'code.revertFile': 'Revert File',
    'code.inspectFile': 'Read File',

    'video.modeCanvas': 'Canvas',
    'video.modeDirector': 'Director',
    'video.phaseGateApprove': 'Confirm Next Phase',
    'video.contextLocked': 'Context Locked',
    'video.inspectorApply': 'Apply Patch',
  },
} as const;

export type TranslationKey = keyof typeof TRANSLATIONS.zh;

export function t(lang: Locale, key: TranslationKey): string {
  return TRANSLATIONS[lang][key];
}
