/**
 * Human-readable Chinese display mappers for internal engine, pool, role,
 * sandbox, phase, node kind, thread status, and endpoint identifiers.
 */
import type { BindingSource, ProfileTierId, Sandbox, ThreadRecord } from '../contracts/os.ts';
import type { VideoFocusNodeKind, VideoNodeKind } from '../contracts/video-studio.ts';

const POOL_LABELS: Record<string, string> = {
  pool_api_sticky: '主力对话引擎池',
  pool_codex_oauth: 'Codex 多账号池',
  pool_media_drivers: '画面与配音引擎池',
  pool_cli_agy: '本地命令行 · Antigravity',
  pool_cli_codex: '本地命令行 · Codex',
  pool_cli_gemini: '本地命令行 · Gemini',
  pool_cli_dsh: '本地命令行 · DSH',
  pool_cli_custom: '本地命令行 · 自定义',
};

export function humanizePoolId(poolId: string): string {
  if (POOL_LABELS[poolId]) return POOL_LABELS[poolId];
  if (poolId.startsWith('pool_cli_')) return `本地命令行 · ${poolId.slice(9)}`;
  return poolId;
}

const TIER_SHORT: Record<ProfileTierId, string> = {
  flagship: '旗舰档',
  balanced: '均衡档',
  budget: '经济档',
};

const TIER_DETAIL: Record<ProfileTierId, string> = {
  flagship: '旗舰档（质量优先）',
  balanced: '均衡档（日常推荐）',
  budget: '经济档（省钱优先）',
};

export function humanizeTier(tierId: ProfileTierId, detailed = false): string {
  return detailed ? TIER_DETAIL[tierId] : TIER_SHORT[tierId];
}

export function humanizeSandbox(sandbox: Sandbox): string {
  return sandbox === 'read-only' ? '仅查看' : '可修改文件';
}

const PHASE_LABELS: Record<string, string> = {
  rough_cut: '粗剪',
  final_export: '最终导出',
  voice_sync: '配音对齐',
  script: '脚本定稿',
  qa: '质量检查',
  visual: '画面生成',
  voice: '旁白配音',
  research: '资料调研',
  design: '方案设计',
  implement: '功能开发',
  review: '代码审查',
};

export function humanizePhase(phase: string): string {
  return PHASE_LABELS[phase] ?? phase;
}

const NODE_KIND_LABELS: Record<VideoNodeKind | VideoFocusNodeKind, string> = {
  composition: '最终成片',
  ref: '画面参考',
  script: '脚本文稿',
  voice: '旁白配音',
  image: '参考图片',
  video: '视频素材',
  audio: '音频素材',
  md: '脚本文稿',
  subtitle: '字幕文件',
  text: '文本笔记',
  media: '媒体素材',
  file: '项目文件',
};

export function humanizeNodeKind(kind: VideoNodeKind | VideoFocusNodeKind): string {
  return NODE_KIND_LABELS[kind] ?? kind;
}

const ROLE_LABELS: Record<string, string> = {
  video_director: '视频导演',
  voice_actor: '配音助手',
  voice_worker: '配音助手',
  rust_architect: '代码开发',
  coder: '代码开发',
  code_reviewer: '代码审查',
  reviewer: '代码审查',
  researcher: '资料调研',
  writer: '脚本编剧',
  media_producer: '画面生成',
  qa_auditor: '质检审核',
  director: '架构设计',
  dept_head: '部门统筹',
};

export function humanizeRoleId(roleId: string): string {
  return ROLE_LABELS[roleId] ?? roleId;
}

const SOURCE_LABELS: Record<BindingSource, string> = {
  global: '默认全局设置',
  workspace: '当前项目设置',
  account: '当前账号设置',
  method: '当前流程专属设置',
  run: '本次任务临时调整',
};

export function humanizeSource(source: BindingSource): string {
  return SOURCE_LABELS[source];
}

const ENDPOINT_LABELS: Record<string, string> = {
  ep_openai_primary: 'OpenAI 主线路',
  ep_anthropic_backup: 'Claude 备用线路',
  ep_gemini_direct: 'Gemini 直连线路',
  ep_codex_acct_1: 'Codex 账号 1',
  ep_codex_acct_2: 'Codex 账号 2',
  ep_media_ark: '火山方舟视频引擎',
  ep_media_minimax: 'MiniMax 配音引擎',
};

export function humanizeEndpointName(id: string): string {
  return ENDPOINT_LABELS[id] ?? id;
}

const EFFORT_LABELS: Record<string, string> = {
  low: '轻量',
  medium: '均衡',
  high: '深度',
  xhigh: '超高',
  max: '极致',
  Low: '轻量',
  Medium: '均衡',
  High: '深度',
  Max: '极致',
};

export function humanizeEffort(effort: string): string {
  return EFFORT_LABELS[effort] ?? effort;
}

const EXECUTION_BASELINE_LABELS: Record<string, string> = {
  lean: '精简直出',
  risk_tested: '风险必测',
  custom: '自定义基线',
};

export function humanizeExecutionBaseline(mode: string): string {
  return EXECUTION_BASELINE_LABELS[mode] ?? mode;
}

const ROUTE_LABELS: Record<string, string> = {
  '@自动矩阵': '自动分配',
  '@视频导演': '交给视频导演',
  '@代码架构': '交给代码开发',
  '@配音演员': '交给配音助手',
  '@配音子员工': '交给配音助手',
};

export function humanizeRoute(route: string): string {
  return ROUTE_LABELS[route] ?? route;
}

const THREAD_STATUS_LABELS: Record<ThreadRecord['status'] | string, string> = {
  idle: '就绪',
  running: '执行中',
  blocked: '待确认',
  done: '已完成',
  error: '异常',
};

export function humanizeThreadStatus(status: string): string {
  return THREAD_STATUS_LABELS[status] ?? status;
}
