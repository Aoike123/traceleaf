//! Commercial models and their parameter rules, in the upstream catalog order.
use crate::{DriverError, Operation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParameterRule {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, rename = "enum", skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(rename = "maxItems", skip_serializing_if = "Option::is_none")]
    pub max_items: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Durations {
    Range { min: u32, max: u32 },
    Choices(Vec<u32>),
}

impl Durations {
    pub fn nearest(&self, value: f64) -> u32 {
        let requested = value.round() as u32;
        match self {
            Self::Range { min, max } => requested.clamp(*min, *max),
            Self::Choices(values) => values
                .iter()
                .copied()
                .min_by_key(|n| n.abs_diff(requested))
                .unwrap_or(requested),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelProfile {
    pub driver: String,
    pub id: String,
    pub label: String,
    pub note: String,
    pub operation: Operation,
    pub parameters: Vec<ParameterRule>,
    pub aspect_ratios: Vec<String>,
    pub resolutions: Vec<String>,
    pub durations: Option<Durations>,
    /// Defaults for a plain request. Frame/reference modes can override the aspect ratio.
    pub defaults: Value,
    pub supports_managed_voice: bool,
}

impl ModelProfile {
    pub fn rule(&self, key: &str) -> Option<&ParameterRule> {
        self.parameters.iter().find(|p| p.key == key)
    }
}

#[derive(Deserialize)]
struct CatalogGroup {
    driver: String,
    operation: Operation,
    rules: Vec<Vec<ParameterRule>>,
    models: Vec<CatalogModel>,
}
#[derive(Deserialize)]
struct CatalogModel {
    id: String,
    label: String,
    note: String,
    rules: usize,
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).into()).collect()
}

fn choices(rules: &[ParameterRule], key: &str) -> Vec<String> {
    rules
        .iter()
        .find(|r| r.key == key)
        .into_iter()
        .flat_map(|r| &r.choices)
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

static CATALOG: LazyLock<Vec<ModelProfile>> = LazyLock::new(|| {
    let groups: Vec<CatalogGroup> = serde_json::from_str(include_str!("profiles/catalog.json"))
        .expect("compiled model catalog");
    let mut profiles = Vec::new();
    for group in groups {
        for model in group.models {
            let rules = group.rules[model.rules].clone();
            let mut resolutions = choices(&rules, "resolution");
            let aspects = choices(&rules, "aspect_ratio");
            let mut durations = rules.iter().find(|r| r.key == "duration_seconds").map(|r| {
                if let (Some(min), Some(max)) = (r.min, r.max) {
                    Durations::Range {
                        min: min as u32,
                        max: max as u32,
                    }
                } else {
                    Durations::Choices(
                        r.choices
                            .iter()
                            .filter_map(Value::as_u64)
                            .map(|n| n as u32)
                            .collect(),
                    )
                }
            });
            let mut defaults = json!({});
            let id = model.id.as_str();
            match (group.driver.as_str(), group.operation) {
                ("ark", Operation::Image) => {
                    resolutions =
                        strings(if id.contains("-5-0-pro") || id.contains("-5-0-flash") {
                            &["1K", "1.5K", "2K"]
                        } else if id.contains("-5-0") {
                            &["2K", "3K", "4K"]
                        } else if id.contains("-4-5") {
                            &["2K", "4K"]
                        } else {
                            &["1K", "2K", "4K"]
                        });
                    defaults["output_format"] = "jpeg".into();
                }
                ("ark", Operation::Speech) => defaults["format"] = "mp3".into(),
                ("dashscope", Operation::Image) => {
                    defaults["n"] = 1.into();
                    if id.starts_with("wan2.7-image") {
                        resolutions = strings(if id.ends_with("-pro") {
                            &["1K", "2K", "4K"]
                        } else {
                            &["1K", "2K"]
                        });
                    }
                }
                ("dashscope", Operation::Video) => {
                    resolutions = strings(dash_video_tiers(id));
                    durations = Some(if id.starts_with("wan2.5") {
                        Durations::Choices(vec![5, 10])
                    } else if id.starts_with("wan2.2") || id.starts_with("wanx2.1") {
                        Durations::Choices(vec![5])
                    } else {
                        Durations::Range {
                            min: 2,
                            max: if id == "wan2.6-r2v" { 10 } else { 15 },
                        }
                    });
                }
                ("dashscope", Operation::Speech) if id.starts_with("qwen") => {
                    defaults["voice"] = "Cherry".into()
                }
                ("minimax", Operation::Video) if id.starts_with("MiniMax-H3") => {
                    defaults =
                        json!({"duration_seconds":6,"resolution":"768P","aspect_ratio":"16:9"})
                }
                ("minimax", Operation::Video) if !id.starts_with("MiniMax-Hailuo") => {
                    durations = Some(Durations::Choices(vec![6]))
                }
                ("minimax", Operation::Speech) => {
                    defaults = json!({"voice":"male-qn-qingse","format":"mp3"})
                }
                _ => {}
            }
            profiles.push(ModelProfile {
                driver: group.driver.clone(),
                id: model.id,
                label: model.label,
                note: model.note,
                operation: group.operation,
                parameters: rules,
                aspect_ratios: aspects,
                resolutions,
                durations,
                defaults,
                supports_managed_voice: group.operation == Operation::Speech
                    && group.driver != "ark",
            });
        }
    }
    profiles
});

pub fn model_profiles(driver: &str) -> impl Iterator<Item = &'static ModelProfile> + '_ {
    CATALOG.iter().filter(move |p| p.driver == driver)
}

pub fn model_profile(driver: &str, id: &str) -> Option<&'static ModelProfile> {
    model_profiles(driver).find(|p| p.id == id)
}

pub(crate) fn dash_video_tiers(model: &str) -> &'static [&'static str] {
    match model {
        "wan2.2-t2v-plus" | "wan2.2-i2v-plus" => &["480p", "1080p"],
        "wanx2.1-t2v-turbo" => &["480p", "720p"],
        "wanx2.1-i2v-plus" => &["720p"],
        "wan2.5-t2v-preview" | "wan2.2-kf2v-flash" | "wanx2.1-kf2v-plus" => {
            &["480p", "720p", "1080p"]
        }
        _ => &["720p", "1080p"],
    }
}

pub(crate) fn image_dimensions(size: &str) -> Option<(u64, u64)> {
    let (w, h) = size.trim().split_once(['x', 'X', '*', '×'])?;
    let (w, h) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

pub(crate) fn ark_image_size(model: &str, size: &str) -> Result<String, DriverError> {
    let size = size.trim().to_ascii_uppercase();
    let profile = model_profile("ark", model);
    if size.ends_with('K')
        && ["1K", "1.5K", "2K", "3K", "4K"].contains(&size.as_str())
        && profile.is_none_or(|p| p.resolutions.contains(&size))
    {
        return Ok(size);
    }
    let (w, h) = image_dimensions(&size)
        .ok_or_else(|| DriverError::permanent("unsupported Ark image size"))?;
    let range = if model.contains("-pro") || model.contains("-flash") {
        921600..=4624220
    } else if model.contains("-4-0") {
        921600..=16777216
    } else {
        3686400..=16777216
    };
    if w > h.saturating_mul(16)
        || h > w.saturating_mul(16)
        || profile.is_some() && !range.contains(&w.saturating_mul(h))
    {
        return Err(DriverError::permanent(
            "Ark image dimensions outside model limits",
        ));
    }
    Ok(format!("{w}x{h}"))
}

pub(crate) fn dash_image_size(
    model: &str,
    size: Option<&str>,
    ratio: Option<&str>,
) -> Result<Option<String>, DriverError> {
    if let Some(size) = size {
        return Ok(Some(size.trim().replace(['x', 'X', '×'], "*")));
    }
    let Some(ratio) = ratio else {
        return Ok(None);
    };
    let large = model.starts_with("wan2.5-t2i") || model.starts_with("wan2.6-t2i");
    let result = match (ratio, large) {
        ("1:1", true) => "1280*1280",
        ("4:3", true) => "1472*1104",
        ("3:4", true) => "1104*1472",
        ("16:9", true) => "1696*960",
        ("9:16", true) => "960*1696",
        ("1:1", false) => "1024*1024",
        ("4:3", false) => "1152*864",
        ("3:4", false) => "864*1152",
        ("16:9", false) => "1280*720",
        ("9:16", false) => "720*1280",
        ("3:2", false) => "1248*832",
        ("2:3", false) => "832*1248",
        ("21:9", false) => "1344*576",
        _ => {
            return Err(DriverError::permanent(
                "unsupported DashScope image aspect ratio",
            ));
        }
    };
    Ok(Some(result.into()))
}

pub(crate) fn dash_video_size(
    model: &str,
    ratio: &str,
    resolution: &str,
) -> Result<(&'static str, &'static str), DriverError> {
    let tiers = dash_video_tiers(model);
    let dims = match ratio {
        "16:9" => ["832*480", "1280*720", "1920*1080"],
        "9:16" => ["480*832", "720*1280", "1080*1920"],
        "1:1" => ["624*624", "960*960", "1440*1440"],
        "4:3" => ["", "1088*832", "1632*1248"],
        "3:4" => ["", "832*1088", "1248*1632"],
        _ => return Err(DriverError::permanent("unsupported video aspect ratio")),
    };
    let rank = |v: &str| match v.to_ascii_lowercase().as_str() {
        "480p" => 0usize,
        "1080p" => 2,
        _ => 1,
    };
    tiers
        .iter()
        .copied()
        .filter(|v| {
            !dims[rank(v)].is_empty()
                && !(model.starts_with("wan2.2-t2v") && matches!(ratio, "4:3" | "3:4"))
        })
        .min_by_key(|tier| {
            (
                rank(tier).abs_diff(rank(resolution)),
                std::cmp::Reverse(rank(tier)),
            )
        })
        .map(|tier| (dims[rank(tier)], tier))
        .ok_or_else(|| DriverError::permanent("aspect ratio unavailable at model resolutions"))
}
