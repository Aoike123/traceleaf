//! Wire representation, validation and display of persisted annotation anchors.

use super::{ANCHOR_JSON_MAX, AnnotationError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegionBounds {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstancePathStep {
    #[serde(default)]
    pub composition: String,
    #[serde(default)]
    pub layer: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationAnchor {
    Text {
        quote: String,
        prefix: Option<String>,
        suffix: Option<String>,
    },
    Region {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    },
    CompositionFrame {
        composition_path: Option<String>,
        frame: Option<f64>,
        time: Option<f64>,
        region: Option<RegionBounds>,
    },
    CompositionLayer {
        composition_path: Option<String>,
        instance_path: Vec<InstancePathStep>,
        layer_id: Option<String>,
        layer_name: Option<String>,
        frame: Option<f64>,
        time: Option<f64>,
        region: Option<RegionBounds>,
        source_path: Option<String>,
        doc_hash: Option<String>,
        code_hash: Option<String>,
    },
    Custom {
        kind: String,
        data: serde_json::Map<String, serde_json::Value>,
    },
}

#[derive(Serialize, Deserialize)]
struct TextAnchorPayload {
    quote: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suffix: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct RegionAnchorPayload {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompositionFramePayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    composition_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frame: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    region: Option<RegionBounds>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompositionLayerPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    composition_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    instance_path: Vec<InstancePathStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frame: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    region: Option<RegionBounds>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    doc_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code_hash: Option<String>,
}

impl Serialize for AnnotationAnchor {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut map = match self {
            Self::Text {
                quote,
                prefix,
                suffix,
            } => {
                let val = serde_json::to_value(TextAnchorPayload {
                    quote: quote.clone(),
                    prefix: prefix.clone(),
                    suffix: suffix.clone(),
                })
                .map_err(serde::ser::Error::custom)?;
                val.as_object().cloned().unwrap_or_default()
            }
            Self::Region { x, y, w, h } => {
                let val = serde_json::to_value(RegionAnchorPayload {
                    x: *x,
                    y: *y,
                    w: *w,
                    h: *h,
                })
                .map_err(serde::ser::Error::custom)?;
                val.as_object().cloned().unwrap_or_default()
            }
            Self::CompositionFrame {
                composition_path,
                frame,
                time,
                region,
            } => {
                let val = serde_json::to_value(CompositionFramePayload {
                    composition_path: composition_path.clone(),
                    frame: *frame,
                    time: *time,
                    region: region.clone(),
                })
                .map_err(serde::ser::Error::custom)?;
                val.as_object().cloned().unwrap_or_default()
            }
            Self::CompositionLayer {
                composition_path,
                instance_path,
                layer_id,
                layer_name,
                frame,
                time,
                region,
                source_path,
                doc_hash,
                code_hash,
            } => {
                let val = serde_json::to_value(CompositionLayerPayload {
                    composition_path: composition_path.clone(),
                    instance_path: instance_path.clone(),
                    layer_id: layer_id.clone(),
                    layer_name: layer_name.clone(),
                    frame: *frame,
                    time: *time,
                    region: region.clone(),
                    source_path: source_path.clone(),
                    doc_hash: doc_hash.clone(),
                    code_hash: code_hash.clone(),
                })
                .map_err(serde::ser::Error::custom)?;
                val.as_object().cloned().unwrap_or_default()
            }
            Self::Custom { data, .. } => data.clone(),
        };
        map.insert(
            "kind".to_string(),
            serde_json::Value::String(self.kind().to_string()),
        );
        map.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AnnotationAnchor {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let mut map = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let kind = map
            .remove("kind")
            .and_then(|v| v.as_str().map(ToString::to_string))
            .ok_or_else(|| serde::de::Error::missing_field("kind"))?;
        let rest = serde_json::Value::Object(map.clone());
        match kind.as_str() {
            "text" => {
                let p: TextAnchorPayload =
                    serde_json::from_value(rest).map_err(serde::de::Error::custom)?;
                Ok(Self::Text {
                    quote: p.quote,
                    prefix: p.prefix,
                    suffix: p.suffix,
                })
            }
            "region" => {
                let p: RegionAnchorPayload =
                    serde_json::from_value(rest).map_err(serde::de::Error::custom)?;
                Ok(Self::Region {
                    x: p.x,
                    y: p.y,
                    w: p.w,
                    h: p.h,
                })
            }
            "composition:frame" => {
                let p: CompositionFramePayload =
                    serde_json::from_value(rest).map_err(serde::de::Error::custom)?;
                Ok(Self::CompositionFrame {
                    composition_path: p.composition_path,
                    frame: p.frame,
                    time: p.time,
                    region: p.region,
                })
            }
            "composition:layer" => {
                let p: CompositionLayerPayload =
                    serde_json::from_value(rest).map_err(serde::de::Error::custom)?;
                Ok(Self::CompositionLayer {
                    composition_path: p.composition_path,
                    instance_path: p.instance_path,
                    layer_id: p.layer_id,
                    layer_name: p.layer_name,
                    frame: p.frame,
                    time: p.time,
                    region: p.region,
                    source_path: p.source_path,
                    doc_hash: p.doc_hash,
                    code_hash: p.code_hash,
                })
            }
            _ => Ok(Self::Custom { kind, data: map }),
        }
    }
}

impl AnnotationAnchor {
    pub fn kind(&self) -> &str {
        match self {
            Self::Text { .. } => "text",
            Self::Region { .. } => "region",
            Self::CompositionFrame { .. } => "composition:frame",
            Self::CompositionLayer { .. } => "composition:layer",
            Self::Custom { kind, .. } => kind.as_str(),
        }
    }
}

fn clamp01(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    ((v * 10000.0).round() / 10000.0).clamp(0.0, 1.0)
}

fn pct(v: f64) -> i64 {
    (v * 100.0).round() as i64
}

pub(super) fn clip(s: &str, max_chars: usize) -> String {
    let collapsed: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count > max_chars {
        let head: String = collapsed.chars().take(max_chars).collect();
        format!("{head}…")
    } else {
        collapsed
    }
}

fn is_valid_custom_kind(kind: &str) -> bool {
    let Some((prefix, suffix)) = kind.split_once(':') else {
        return false;
    };
    let valid_part = |part: &str, allow_digit_start: bool| -> bool {
        let bytes = part.as_bytes();
        !bytes.is_empty()
            && (bytes[0].is_ascii_lowercase() || (allow_digit_start && bytes[0].is_ascii_digit()))
            && bytes[1..]
                .iter()
                .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    valid_part(prefix, false) && valid_part(suffix, true)
}

/// Validates and normalizes an `AnnotationAnchor`.
pub fn clean_anchor(anchor: AnnotationAnchor) -> Result<AnnotationAnchor, AnnotationError> {
    let cleaned = match anchor {
        AnnotationAnchor::Text {
            quote,
            prefix,
            suffix,
        } => {
            let quote: String = quote.chars().take(1000).collect();
            if quote.trim().is_empty() {
                return Err(AnnotationError::InvalidAnchor(
                    "text 锚点要有 quote（被批注的原文）".to_string(),
                ));
            }
            let prefix = prefix.and_then(|p| {
                if p.is_empty() {
                    None
                } else {
                    let chars: Vec<char> = p.chars().collect();
                    let start = chars.len().saturating_sub(80);
                    Some(chars[start..].iter().collect())
                }
            });
            let suffix = suffix.and_then(|s| {
                if s.is_empty() {
                    None
                } else {
                    Some(s.chars().take(80).collect())
                }
            });
            AnnotationAnchor::Text {
                quote,
                prefix,
                suffix,
            }
        }
        AnnotationAnchor::Region { x, y, w, h } => {
            let nx = clamp01(x);
            let ny = clamp01(y);
            let nw = clamp01(w).min(1.0 - nx);
            let nh = clamp01(h).min(1.0 - ny);
            if nw <= 0.0 || nh <= 0.0 {
                return Err(AnnotationError::InvalidAnchor(
                    "region 锚点的 w / h 要大于 0（0–1 的比例）".to_string(),
                ));
            }
            AnnotationAnchor::Region {
                x: nx,
                y: ny,
                w: nw,
                h: nh,
            }
        }
        AnnotationAnchor::CompositionFrame {
            composition_path,
            frame,
            time,
            region,
        } => AnnotationAnchor::CompositionFrame {
            composition_path: composition_path.filter(|s| !s.is_empty()),
            frame: frame.filter(|v| v.is_finite()),
            time: time.filter(|v| v.is_finite()),
            region: region.and_then(|r| {
                let x = clamp01(r.x);
                let y = clamp01(r.y);
                let w = clamp01(r.w).min(1.0 - x);
                let h = clamp01(r.h).min(1.0 - y);
                if w > 0.0 && h > 0.0 {
                    Some(RegionBounds { x, y, w, h })
                } else {
                    None
                }
            }),
        },
        AnnotationAnchor::CompositionLayer {
            composition_path,
            instance_path,
            layer_id,
            layer_name,
            frame,
            time,
            region,
            source_path,
            doc_hash,
            code_hash,
        } => AnnotationAnchor::CompositionLayer {
            composition_path: composition_path.filter(|s| !s.is_empty()),
            instance_path,
            layer_id: layer_id.filter(|s| !s.is_empty()),
            layer_name: layer_name.filter(|s| !s.trim().is_empty()),
            frame: frame.filter(|v| v.is_finite()),
            time: time.filter(|v| v.is_finite()),
            region: region.and_then(|r| {
                let x = clamp01(r.x);
                let y = clamp01(r.y);
                let w = clamp01(r.w).min(1.0 - x);
                let h = clamp01(r.h).min(1.0 - y);
                if w > 0.0 && h > 0.0 {
                    Some(RegionBounds { x, y, w, h })
                } else {
                    None
                }
            }),
            source_path: source_path.filter(|s| !s.trim().is_empty()),
            doc_hash: doc_hash.filter(|s| !s.is_empty()),
            code_hash: code_hash.filter(|s| !s.is_empty()),
        },
        AnnotationAnchor::Custom { kind, data } => {
            if !is_valid_custom_kind(&kind) {
                return Err(AnnotationError::InvalidAnchor(format!(
                    "不认识的锚点类型：{kind}"
                )));
            }
            AnnotationAnchor::Custom { kind, data }
        }
    };

    let size = serde_json::to_string(&cleaned)
        .map(|s| s.len())
        .unwrap_or(usize::MAX);
    if size > ANCHOR_JSON_MAX {
        return Err(AnnotationError::InvalidAnchor("锚点太大".to_string()));
    }
    Ok(cleaned)
}

pub fn describe_anchor(anchor: &AnnotationAnchor) -> String {
    match anchor {
        AnnotationAnchor::Text { quote, .. } => format!("「{}」", clip(quote, 40)),
        AnnotationAnchor::Region { x, y, w, h } => format!(
            "区域（左 {}%、上 {}%，{}%×{}%）",
            pct(*x),
            pct(*y),
            pct(*w),
            pct(*h)
        ),
        other => format!("（{}）", other.kind()),
    }
}
