use super::*;
use std::{collections::BTreeMap, sync::LazyLock};
type Entries = &'static [(&'static str, &'static [&'static str])];
type Field = (
    &'static str,
    &'static str,
    Option<&'static str>,
    Option<bool>,
);
struct Metadata {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    supports: Entries,
    models: Entries,
    fields: &'static [Field],
    managed_voice: bool,
    inline: bool,
}
fn owned(entries: Entries) -> BTreeMap<String, Vec<String>> {
    entries
        .iter()
        .map(|(k, v)| ((*k).into(), v.iter().map(|s| (*s).to_owned()).collect()))
        .collect()
}
fn build(m: &Metadata) -> DriverDescriptor {
    let mut models = owned(m.models);
    for p in crate::profiles::model_profiles(m.id) {
        models
            .entry(p.operation.category().into())
            .or_default()
            .push(p.id.clone());
    }
    DriverDescriptor {
        id: m.id.into(),
        label: m.label.into(),
        description: Some(m.description.into()),
        categories: m.supports.iter().map(|(k, _)| (*k).into()).collect(),
        supports: owned(m.supports),
        fields: m
            .fields
            .iter()
            .map(|&(k, l, t, o)| DriverField {
                key: k.into(),
                label: l.into(),
                field_type: t.map(str::to_owned),
                optional: o,
            })
            .collect(),
        default_models: models,
        supports_managed_voice: m.managed_voice,
        inline_assets: m.inline,
    }
}

/// Each registered driver owns exactly one lazily-built descriptor. There is no
/// id-based lookup and therefore no panic path for an unregistered driver.
macro_rules! descriptor {
    ($name:ident, $meta:expr) => {
        pub(super) static $name: LazyLock<DriverDescriptor> = LazyLock::new(|| build(&$meta));
    };
}

descriptor!(
    CUSTOM,
    Metadata {
        id: "custom",
        label: "自定义（工作台生成协议）",
        description: "本机 llm-backend 网关，或任何实现工作台生成协议的服务（/v1/media/catalog + /jobs + /assets）。",
        supports: &[],
        models: &[],
        fields: &[
            (
                "allowPrivateHttp",
                "允许内网 HTTP",
                Some("boolean"),
                Some(true),
            ),
            (
                "allowNoKey",
                "允许本机回环地址免密",
                Some("boolean"),
                Some(true),
            ),
            ("base", "地址", None, None),
        ],
        managed_voice: true,
        inline: false,
    }
);
descriptor!(
    OPENAI_COMPATIBLE,
    Metadata {
        id: "openai-compatible",
        label: "OpenAI 兼容网关",
        description: "标准 OpenAI / New API / One API 兼容网关：支持生图、视频生成、语音合成、语音转写与模型列表拉取。",
        supports: &[
            (
                "generate_image",
                &[
                    "prompt",
                    "negative_prompt",
                    "reference_asset_ids",
                    "size",
                    "n",
                    "seed",
                ],
            ),
            (
                "generate_video",
                &[
                    "prompt",
                    "first_frame_asset_id",
                    "reference_asset_ids",
                    "duration_seconds",
                    "aspect_ratio",
                    "size",
                ],
            ),
            ("generate_speech", &["text", "voice", "speed", "format"]),
        ],
        models: &[
            ("image", &["gpt-image-1", "dall-e-3"]),
            ("video", &["sora-2"]),
            ("speech", &["gpt-4o-mini-tts", "tts-1"]),
            ("audio", &["whisper-1"]),
        ],
        fields: &[
            (
                "allowPrivateHttp",
                "允许内网 HTTP",
                Some("boolean"),
                Some(true),
            ),
            (
                "allowNoKey",
                "允许本机回环地址免密",
                Some("boolean"),
                Some(true),
            ),
            ("voiceCloneProtocol", "零样本克隆协议", None, Some(true)),
            ("voiceCloneEncoding", "参考音频编码", None, Some(true)),
            ("base", "接口地址", None, None),
            ("organization", "Organization ID", None, Some(true)),
            ("customHeaders", "自定义请求头（JSON）", None, Some(true)),
        ],
        managed_voice: true,
        inline: false,
    }
);
descriptor!(
    OPENROUTER,
    Metadata {
        id: "openrouter",
        label: "OpenRouter",
        description: "OpenRouter 统一多模态网关：支持分模态模型发现、require_parameters 严格路由及异步视频轮询。",
        supports: &[
            (
                "generate_image",
                &[
                    "prompt",
                    "reference_asset_ids",
                    "aspect_ratio",
                    "resolution",
                    "size",
                    "n",
                    "seed",
                ],
            ),
            (
                "generate_video",
                &[
                    "prompt",
                    "first_frame_asset_id",
                    "last_frame_asset_id",
                    "reference_asset_ids",
                    "duration_seconds",
                    "aspect_ratio",
                    "resolution",
                    "size",
                    "generate_audio",
                    "seed",
                ],
            ),
            ("generate_speech", &["text", "voice", "speed", "format"]),
        ],
        models: &[
            ("image", &["black-forest-labs/flux.2-pro"]),
            ("video", &["google/veo-3"]),
            ("speech", &["openai/gpt-4o-mini-tts"]),
        ],
        fields: &[
            ("base", "接口地址", None, None),
            ("siteUrl", "Site URL (HTTP-Referer)", None, Some(true)),
            ("appName", "App Name (X-Title)", None, Some(true)),
        ],
        managed_voice: false,
        inline: false,
    }
);
descriptor!(
    FAL,
    Metadata {
        id: "fal",
        label: "fal.ai",
        description: "fal.ai 队列推理平台：支持 OpenAPI 3.x 动态参数自省、fal.storage 分级上传、Queue 排队与取消。",
        supports: &[
            (
                "generate_image",
                &[
                    "prompt",
                    "negative_prompt",
                    "reference_asset_ids",
                    "aspect_ratio",
                    "size",
                    "n",
                    "seed",
                ],
            ),
            (
                "generate_video",
                &[
                    "prompt",
                    "first_frame_asset_id",
                    "last_frame_asset_id",
                    "reference_asset_ids",
                    "duration_seconds",
                    "aspect_ratio",
                    "resolution",
                    "seed",
                ],
            ),
            ("generate_speech", &["text", "voice", "speed"]),
        ],
        models: &[
            ("image", &["fal-ai/flux/dev"]),
            ("video", &["fal-ai/kling-video/v2/master/text-to-video"]),
            ("speech", &["fal-ai/f5-tts"]),
        ],
        fields: &[
            ("queueBase", "队列地址", None, None),
            ("apiBase", "目录接口地址", None, None),
            ("openApiBase", "OpenAPI 自省地址", None, Some(true)),
            (
                "allowPrivateHttp",
                "允许内网 HTTP",
                Some("boolean"),
                Some(true),
            ),
            ("storageBase", "存储上传地址", None, Some(true)),
        ],
        managed_voice: true,
        inline: false,
    }
);
descriptor!(
    REPLICATE,
    Metadata {
        id: "replicate",
        label: "Replicate",
        description: "Replicate Predictions 平台：支持 Cog openapi_schema（allOf + $ref + x-order）自省、Prefer: wait 同步回退与 /v1/files 上传。",
        supports: &[
            (
                "generate_image",
                &[
                    "prompt",
                    "negative_prompt",
                    "reference_asset_ids",
                    "aspect_ratio",
                    "seed",
                ],
            ),
            (
                "generate_video",
                &[
                    "prompt",
                    "first_frame_asset_id",
                    "duration_seconds",
                    "aspect_ratio",
                    "seed",
                ],
            ),
            ("generate_speech", &["text", "voice", "speed"]),
        ],
        models: &[
            ("image", &["black-forest-labs/flux-schnell"]),
            ("video", &["minimax/video-01"]),
            ("speech", &["resemble-ai/chatterbox"]),
        ],
        fields: &[
            ("base", "接口地址", None, None),
            (
                "preferWaitSeconds",
                "同步等待秒数（0–60）",
                None,
                Some(true),
            ),
        ],
        managed_voice: true,
        inline: false,
    }
);
descriptor!(
    DASHSCOPE,
    Metadata {
        id: "dashscope",
        label: "阿里云百炼（DashScope）",
        description: "支持万相 / Qwen 图像与视频、CosyVoice / Qwen3-TTS 语音。模型、服务地址与访问密钥必须处于同一地域（北京与新加坡密钥不通用）。",
        supports: &[
            (
                "generate_image",
                &[
                    "prompt",
                    "negative_prompt",
                    "reference_asset_ids",
                    "aspect_ratio",
                    "size",
                    "n",
                    "seed",
                ],
            ),
            (
                "generate_video",
                &[
                    "prompt",
                    "first_frame_asset_id",
                    "last_frame_asset_id",
                    "reference_asset_ids",
                    "duration_seconds",
                    "aspect_ratio",
                    "resolution",
                    "seed",
                ],
            ),
            (
                "generate_speech",
                &["text", "voice", "speed", "format", "seed"],
            ),
        ],
        models: &[],
        fields: &[("base", "地址", None, None)],
        managed_voice: true,
        inline: true,
    }
);
descriptor!(
    ARK,
    Metadata {
        id: "ark",
        label: "火山引擎方舟（Ark）",
        description: "支持 Seedream 图像与 Seedance 视频生成，以及火山语音合成。若语音合成与图像/视频使用不同密钥，请为语音单独添加一条服务商配置并仅挂载到语音能力。",
        supports: &[
            (
                "generate_image",
                &["prompt", "negative_prompt", "reference_asset_ids", "size"],
            ),
            (
                "generate_video",
                &[
                    "prompt",
                    "first_frame_asset_id",
                    "last_frame_asset_id",
                    "reference_asset_ids",
                    "duration_seconds",
                    "aspect_ratio",
                    "resolution",
                    "generate_audio",
                    "seed",
                ],
            ),
            ("generate_speech", &["text", "voice", "speed", "format"]),
        ],
        models: &[],
        fields: &[
            ("base", "方舟地址", None, None),
            ("speechBase", "语音合成地址", None, None),
        ],
        managed_voice: false,
        inline: true,
    }
);
descriptor!(
    MINIMAX,
    Metadata {
        id: "minimax",
        label: "MiniMax（海螺）",
        description: "支持海螺图像、视频与语音合成。中国站（api.minimax.cn）与国际站（api.minimax.io）需分开配置，密钥不保证通用。",
        supports: &[
            (
                "generate_image",
                &[
                    "prompt",
                    "reference_asset_ids",
                    "aspect_ratio",
                    "size",
                    "n",
                    "seed",
                ],
            ),
            (
                "generate_video",
                &[
                    "prompt",
                    "first_frame_asset_id",
                    "last_frame_asset_id",
                    "reference_asset_ids",
                    "duration_seconds",
                    "aspect_ratio",
                    "resolution",
                ],
            ),
            ("generate_speech", &["text", "voice", "speed", "format"]),
        ],
        models: &[],
        fields: &[("base", "地址", None, None)],
        managed_voice: true,
        inline: true,
    }
);
