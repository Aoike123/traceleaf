/**
 * Static UI Option Registries & Default Constants.
 * Contains ONLY static option lists and UI descriptors — zero demo telemetry,
 * zero hardcoded threads/diffs, and zero project fixtures.
 */
import type { RightTabId, SpaceId } from '../contracts/os.ts';
import type {
  VideoModeTab,
  VideoNodeKind,
  VoiceTimbrePreset,
} from '../contracts/video-studio.ts';

export const DEFAULT_SPACE: SpaceId = 'ceo';
export const DEFAULT_RIGHT_TAB: RightTabId = 'overview';
export const DEFAULT_VIDEO_MODE: VideoModeTab = 'canvas';
export const DEFAULT_MODEL = 'gpt-5.4';
export const DEFAULT_EFFORT = 'High';
export const DEFAULT_ROUTE = '@自动矩阵';

export const MODEL_OPTIONS: readonly string[] = [
  'gpt-5.4',
  'gpt-5.4-mini',
  'gpt-6.2-astra',
  'gpt-6.2-sol',
  'gemini-3-pro',
];

export const EFFORT_OPTIONS: readonly string[] = ['Low', 'Medium', 'High', 'Max'];

export const ROUTE_OPTIONS: readonly string[] = [
  '@自动矩阵',
  '@视频导演',
  '@代码架构',
  '@配音子员工',
];

export const DRIVER_IDS = [
  'custom',
  'openai-compatible',
  'openrouter',
  'fal',
  'replicate',
  'dashscope',
  'ark',
  'minimax',
] as const;

export const VOICE_TIMBRES: readonly VoiceTimbrePreset[] = [
  {
    id: 'm_a1b2c3d4e5f60718293a4b5c6d7e8f01',
    label: '沉稳纪录片男声',
    toneTag: '纪录片 · 低沉',
    description: '适合发布会主片、产品叙事与节奏稳重的品牌旁白',
    sampleRate: 48000,
    previewDurationSec: 3.6,
    previewText: '每一次光学校准，都是为了还原真实画面质感。',
  },
  {
    id: 'm_b2c3d4e5f60718293a4b5c6d7e8f0202',
    label: '清亮解说女声',
    toneTag: '资讯 · 清晰',
    description: '语速明快、咬字清楚，适合快讯简报与功能讲解',
    sampleRate: 48000,
    previewDurationSec: 3.2,
    previewText: '三分钟带你看完本周模型架构与视频工坊的关键升级。',
  },
  {
    id: 'm_c3d4e5f60718293a4b5c6d7e8f030303',
    label: '温润财经男声',
    toneTag: '深度 · 理性',
    description: '停顿自然、句尾收束平稳，适合长段落数据解读',
    sampleRate: 48000,
    previewDurationSec: 3.8,
    previewText: '从成本归因到推理延迟，每一笔算力都能精准追踪。',
  },
  {
    id: 'm_d4e5f60718293a4b5c6d7e8f04040404',
    label: '活力科技旁白',
    toneTag: '预告 · 紧凑',
    description: '节奏感强，适合开场 5 秒钩子与高燃剪辑转场',
    sampleRate: 48000,
    previewDurationSec: 2.8,
    previewText: '全新工作台，从分镜到成片一次直出。',
  },
];

export interface VideoAspectPreset {
  id: string;
  label: string;
  width: number;
  height: number;
  aspect: string;
}

export const VIDEO_ASPECT_PRESETS: readonly VideoAspectPreset[] = [
  { id: '1080p', label: '16:9 高清横屏 (1920×1080)', width: 1920, height: 1080, aspect: '16:9' },
  { id: '9x16', label: '9:16 竖屏成片 (1080×1920)', width: 1080, height: 1920, aspect: '9:16' },
  { id: '1x1', label: '1:1 方形画幅 (1080×1080)', width: 1080, height: 1080, aspect: '1:1' },
  { id: '4k', label: '16:9 4K 母版 (3840×2160)', width: 3840, height: 2160, aspect: '16:9' },
];

export const VIDEO_FPS_PRESETS: readonly number[] = [24, 25, 30, 60];

export const VIDEO_EXPORT_FORMATS: readonly { id: 'mp4' | 'mov' | 'webm'; label: string }[] = [
  { id: 'mp4', label: 'MP4 (H.264 / AAC)' },
  { id: 'mov', label: 'MOV (ProRes / PCM)' },
  { id: 'webm', label: 'WebM (VP9 / Opus)' },
];

export interface VideoNodeKindDescriptor {
  kind: VideoNodeKind;
  label: string;
  category: '创作' | '声音' | '画面' | '文稿' | '文件';
  defaultSize: [number, number];
  editable: boolean;
}

export const VIDEO_NODE_KIND_META: Record<VideoNodeKind, VideoNodeKindDescriptor> = {
  composition: {
    kind: 'composition',
    label: '成片合成',
    category: '创作',
    defaultSize: [264, 176],
    editable: false,
  },
  voice: {
    kind: 'voice',
    label: '旁白配音',
    category: '声音',
    defaultSize: [248, 152],
    editable: true,
  },
  image: {
    kind: 'image',
    label: '参考图片',
    category: '画面',
    defaultSize: [220, 148],
    editable: false,
  },
  video: {
    kind: 'video',
    label: '视频素材',
    category: '画面',
    defaultSize: [240, 156],
    editable: false,
  },
  audio: {
    kind: 'audio',
    label: '音频素材',
    category: '声音',
    defaultSize: [220, 96],
    editable: false,
  },
  md: {
    kind: 'md',
    label: '脚本文稿',
    category: '文稿',
    defaultSize: [232, 156],
    editable: true,
  },
  subtitle: {
    kind: 'subtitle',
    label: '字幕文件',
    category: '文稿',
    defaultSize: [228, 144],
    editable: true,
  },
  text: {
    kind: 'text',
    label: '纯文本笔记',
    category: '文稿',
    defaultSize: [216, 132],
    editable: true,
  },
  file: {
    kind: 'file',
    label: '项目文件',
    category: '文件',
    defaultSize: [216, 88],
    editable: false,
  },
};

export const ASSISTANT_SUGGESTION_TEMPLATES: readonly string[] = [
  '根据当前选中内容润色文案或参数',
  '检查成片时间线节奏与转场衔接',
  '核对未完成配音句并对齐字幕时长',
];
