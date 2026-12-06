// 统一的生成工具（G1/G2）：默认 UI 目录元数据与标准 Core 操作语义定义（非类目白名单或硬编码枚举上限）。
// 能力包（generation / voice）只通过 vw.providers.runtime() 消费能力声明与调用，不直接依赖本模块或具体服务商驱动。
import type { ProviderCategory } from '../../shared/provider-runtime.ts';

/** 默认常见类目的展示元数据目录；不作为类目白名单。 */
export const CATEGORIES: ReadonlyArray<{ id: ProviderCategory; label: string; summary: string }> = [
  { id: 'image', label: '图像', summary: '文生图，以及基于参考图的生成 / 编辑' },
  { id: 'video', label: '视频', summary: '文生视频、首帧 / 首尾帧生视频、参考生视频' },
  { id: 'speech', label: '语音与音色', summary: '语音合成；音色由工作台样音库维护' },
  { id: 'audio', label: '音频处理', summary: '人声分离、语音识别（看服务商是否提供）' },
];
export const CATEGORY_IDS: ProviderCategory[] = CATEGORIES.map((c) => c.id);
/** 模型选择属于用户；设置里选这一项，才允许 agent 在任务里用 model 指定。 */
export const AGENT_MODEL = '__agent__' as const;

const str = (description: string, extra: Record<string, unknown> = {}) => ({
  type: 'string',
  description,
  ...extra,
});
const assetIds = (description: string, extra: Record<string, unknown> = {}) => ({
  type: 'array',
  items: { type: 'string' },
  description,
  ...extra,
});
const COMMON = {
  request_id: str('这次生成的唯一 id（同一件事重试时不变；插件按它去重）', { title: '请求标识' }),
  model: str('模型由用户在项目设置里选定；只有项目把该能力设为「让 agent 选」时，这里的值才生效', {
    title: '模型',
  }),
  providerOptions: {
    type: 'object',
    title: '服务商扩展参数',
    description: '按驱动 ID 命名空间隔离的服务商特有参数（如 { fal: {...}, dashscope: {...} }）',
  },
  strictParameters: {
    type: 'boolean',
    title: '严格参数校验',
    description:
      '为 true 时，若目标模型原生不支持所传参数则拒绝或尝试下一路由（默认宽松降级并返回 warnings）',
  },
  options: {
    type: 'object',
    title: '兼容扩展参数',
    description: '兼容旧调用的服务商参数（建议改用 providerOptions[driverId]）',
  },
};

export const CANONICAL = {
  generate_image: {
    category: 'image',
    description:
      '生成图片；带 reference_asset_ids 时按参考图生成 / 编辑。返回任务号，用 get_job 取结果（同步出图的服务商会直接完成）。',
    schema: {
      type: 'object',
      properties: {
        request_id: COMMON.request_id,
        prompt: str('画面描述', { title: '画面描述' }),
        negative_prompt: str('不想要的内容', { title: '反向提示词' }),
        reference_asset_ids: assetIds('参考图（import_media 返回的 asset_id）', {
          title: '参考图列表',
        }),
        aspect_ratio: str('画幅，如 16:9、1:1、9:16', { title: '画幅比例' }),
        size: str('尺寸，如 1024x1024、2K；不写按模型默认', { title: '输出尺寸' }),
        n: { type: 'integer', title: '生成数量', minimum: 1, description: '张数，默认 1' },
        seed: { type: 'integer', title: '随机种子', description: '随机种子，用于复现相似画面' },
        model: COMMON.model,
        providerOptions: COMMON.providerOptions,
        strictParameters: COMMON.strictParameters,
        options: COMMON.options,
      },
      required: ['request_id', 'prompt'],
    },
  },
  generate_video: {
    category: 'video',
    description:
      '生成视频：只给 prompt 是文生视频；给 first_frame_asset_id（及 last_frame_asset_id）是首帧 / 首尾帧生视频；reference_asset_ids 是主体参考。返回任务号，用 get_job 轮询。',
    schema: {
      type: 'object',
      properties: {
        request_id: COMMON.request_id,
        prompt: str('镜头描述', { title: '镜头描述' }),
        first_frame_asset_id: str('首帧图（import_media 的 asset_id）', { title: '首帧图' }),
        last_frame_asset_id: str('尾帧图', { title: '尾帧图' }),
        reference_asset_ids: assetIds('主体 / 场景参考素材', { title: '参考图列表' }),
        duration_seconds: {
          type: 'number',
          title: '时长（秒）',
          description: '时长（秒）；各家支持的值不同，不支持时按严格度取最接近值或报错',
        },
        aspect_ratio: str('画幅，如 16:9、9:16、adaptive', { title: '画幅比例' }),
        resolution: {
          type: 'string',
          title: '分辨率档位',
          description: '分辨率档位（如 480p、720p、768P、1080p、2K、4K）',
        },
        fps: {
          type: 'integer',
          title: '帧率',
          description: '帧率（如 24、30；按目标模型支持情况生效）',
        },
        generate_audio: {
          type: 'boolean',
          title: '同时生成音轨',
          description: '是否同时生成视频音轨',
        },
        seed: { type: 'integer', title: '随机种子', description: '随机种子，用于复现相似镜头' },
        model: COMMON.model,
        providerOptions: COMMON.providerOptions,
        strictParameters: COMMON.strictParameters,
        options: COMMON.options,
      },
      required: ['request_id', 'prompt'],
    },
  },
  generate_speech: {
    category: 'speech',
    description:
      '语音合成：先用 vw_assets 在 voice.timbre 按层级找音色，再把 ID 传给 voice；名称只匹配本机库，不查询服务商目录。服务商须支持参考音频或内部注册。',
    schema: {
      type: 'object',
      properties: {
        request_id: COMMON.request_id,
        text: str('要念的文字', { title: '配音文本' }),
        voice: str(
          '声音包 voice.timbre 条目 ID 或唯一名称；省略时用服务默认音色，不接受服务商 ID、文件或 URL，先把样音登记进音色库',
          { title: '音色' },
        ),
        speed: { type: 'number', title: '语速', description: '语速倍率，默认 1' },
        format: {
          type: 'string',
          title: '输出格式',
          description: '音频格式（如 mp3、wav、ogg_opus、flac、pcm）',
        },
        seed: { type: 'integer', title: '随机种子', description: '随机种子' },
        model: COMMON.model,
        providerOptions: COMMON.providerOptions,
        strictParameters: COMMON.strictParameters,
        options: COMMON.options,
      },
      required: ['request_id', 'text'],
    },
  },
};
export const CANONICAL_NAMES = Object.keys(CANONICAL);
/** 统一字段里引用素材的那几个（提交前解析成各家能用的形式）。 */
export const ASSET_FIELDS = ['reference_asset_ids', 'first_frame_asset_id', 'last_frame_asset_id'];
