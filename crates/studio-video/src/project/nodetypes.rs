//! Node type definitions, glob matching, built-in registry, and asset type resolution.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

pub const TRACE_MAX_DEPTH: u8 = 5;

#[derive(Debug, Error)]
pub enum NodeTypeError {
    #[error("node type definition must be a JSON object")]
    NotAnObject,
    #[error("invalid node type id `{0}`")]
    InvalidId(String),
    #[error("invalid view `{0}`")]
    InvalidView(String),
    #[error("invalid media `{0}`")]
    InvalidMedia(String),
    #[error("node type `{0}` with view=script requires a non-empty `script` field")]
    MissingScript(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TraceKind {
    Derive,
    Reference,
    Depend,
}

pub const TRACE_KINDS: [TraceKind; 3] = [
    TraceKind::Derive,
    TraceKind::Reference,
    TraceKind::Depend,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceSettings {
    pub derive: u8,
    pub reference: u8,
    pub depend: u8,
    pub stop: bool,
}

impl Default for TraceSettings {
    fn default() -> Self {
        Self {
            derive: 0,
            reference: 0,
            depend: 0,
            stop: true,
        }
    }
}

impl TraceSettings {
    pub fn depth_for(&self, kind: TraceKind) -> u8 {
        match kind {
            TraceKind::Derive => self.derive,
            TraceKind::Reference => self.reference,
            TraceKind::Depend => self.depend,
        }
    }
}

/// Trace rule used for product-role nodes: direct upstream derive + confirmed references.
pub const PRODUCT_TRACE: TraceSettings = TraceSettings {
    derive: 1,
    reference: 0,
    depend: 0,
    stop: false,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum NodeOwner {
    Unclaimed,
    Package { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeTypeOrigin {
    pub pack: Option<String>,
    pub origin: String,
    pub file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeTypeDef {
    pub id: String,
    pub label: String,
    pub category: String,
    pub icon: String,
    pub description: String,
    #[serde(rename = "match")]
    pub match_globs: Vec<String>,
    pub priority: i32,
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
    pub editor: String,
    pub size: [u32; 2],
    pub editable: bool,
    pub interactive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_document: Option<serde_json::Value>,
    pub options: serde_json::Map<String, serde_json::Value>,
    pub trace: TraceSettings,
    pub owner: NodeOwner,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    pub origin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkerStatus {
    Idle,
    Running,
    Paused,
    Done,
    Error,
    Escalated,
}

fn is_valid_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn is_valid_editor_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Validates and normalizes `trace` settings, clamping depths to `0..=5`.
pub fn normalize_trace(raw: Option<&serde_json::Value>) -> TraceSettings {
    let Some(obj) = raw.and_then(|v| v.as_object()) else {
        return TraceSettings::default();
    };
    let clamp_depth = |key: &str| -> u8 {
        let num = obj
            .get(key)
            .and_then(|v| v.as_f64())
            .filter(|n| n.is_finite())
            .unwrap_or(0.0);
        num.floor().clamp(0.0, TRACE_MAX_DEPTH as f64) as u8
    };
    let stop = obj
        .get("stop")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    TraceSettings {
        derive: clamp_depth("derive"),
        reference: clamp_depth("reference"),
        depend: clamp_depth("depend"),
        stop,
    }
}

/// Validates and normalizes a raw JSON node type definition.
pub fn normalize_type(
    raw: &serde_json::Value,
    from: &NodeTypeOrigin,
) -> Result<NodeTypeDef, NodeTypeError> {
    let obj = raw.as_object().ok_or(NodeTypeError::NotAnObject)?;
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !is_valid_id(&id) {
        return Err(NodeTypeError::InvalidId(id));
    }

    let view = obj
        .get("view")
        .and_then(|v| v.as_str())
        .unwrap_or("file")
        .to_string();
    if !is_valid_id(&view) {
        return Err(NodeTypeError::InvalidView(view));
    }

    let media = match obj.get("media") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => {
            let s = value_to_string(v);
            if !is_valid_id(&s) {
                return Err(NodeTypeError::InvalidMedia(s));
            }
            Some(s)
        }
    };

    let match_globs = match obj.get("match") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .map(value_to_string)
            .filter(|s| !s.is_empty())
            .collect(),
        Some(other) => {
            let s = value_to_string(other);
            if s.is_empty() {
                Vec::new()
            } else {
                vec![s]
            }
        }
    };

    let script = obj
        .get("script")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty());
    if view == "script" && script.is_none() {
        return Err(NodeTypeError::MissingScript(id));
    }

    let label = obj
        .get("label")
        .map(value_to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| id.clone());

    let category_raw = obj
        .get("category")
        .map(value_to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "其他".to_string());
    let category_parts: Vec<&str> = category_raw
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let category = if category_parts.is_empty() {
        "其他".to_string()
    } else {
        category_parts.join("/")
    };

    let icon_raw = obj
        .get("icon")
        .map(value_to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| view.clone());
    let icon: String = icon_raw.chars().take(16).collect();

    let description = obj
        .get("description")
        .map(value_to_string)
        .unwrap_or_default();

    let priority = obj
        .get("priority")
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite())
        .map(|n| n.trunc() as i32)
        .unwrap_or(0);

    let editor = obj
        .get("editor")
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_editor_id(s))
        .unwrap_or("unclaimed")
        .to_string();

    let size = parse_size(obj.get("size")).unwrap_or([240, 64]);
    let editable = obj.get("editable").and_then(|v| v.as_bool()) == Some(true);
    let interactive = obj.get("interactive").and_then(|v| v.as_bool()) == Some(true);

    let (script_out, style_out, input_out) = if view == "script" {
        let style = obj
            .get("style")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let raw_input = obj.get("input").and_then(|v| v.as_str()).unwrap_or("");
        let input = match raw_input {
            "text" | "dataUrl" | "none" => raw_input.to_string(),
            _ => "text".to_string(),
        };
        (script, style, Some(input))
    } else {
        (None, None, None)
    };

    let initial_document = obj
        .get("initialDocument")
        .filter(|v| v.is_object())
        .cloned();

    let options = obj
        .get("options")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    let trace = normalize_trace(obj.get("trace"));
    let owner = match &from.pack {
        Some(pack) if !pack.is_empty() => NodeOwner::Package { name: pack.clone() },
        _ => NodeOwner::Unclaimed,
    };

    Ok(NodeTypeDef {
        id,
        label,
        category,
        icon,
        description,
        match_globs,
        priority,
        view,
        media,
        editor,
        size,
        editable,
        interactive,
        script: script_out,
        style: style_out,
        input: input_out,
        initial_document,
        options,
        trace,
        owner,
        pack: from.pack.clone().filter(|p| !p.is_empty()),
        origin: from.origin.clone(),
        file: from.file.clone(),
    })
}

fn value_to_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn parse_size(raw: Option<&serde_json::Value>) -> Option<[u32; 2]> {
    let arr = raw?.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    let w = arr[0].as_f64()?;
    let h = arr[1].as_f64()?;
    if !w.is_finite() || !h.is_finite() || !(40.0..=4000.0).contains(&w) || !(40.0..=4000.0).contains(&h) {
        return None;
    }
    Some([w.round() as u32, h.round() as u32])
}

/// Fallback unclaimed node type when no registered type matches an asset.
pub fn fallback_node_type() -> NodeTypeDef {
    NodeTypeDef {
        id: "unclaimed".to_string(),
        label: "文件".to_string(),
        category: "其他".to_string(),
        icon: "file".to_string(),
        description: String::new(),
        match_globs: Vec::new(),
        priority: -1000,
        view: "file".to_string(),
        media: None,
        editor: "unclaimed".to_string(),
        size: [240, 64],
        editable: false,
        interactive: false,
        script: None,
        style: None,
        input: None,
        initial_document: None,
        options: serde_json::Map::new(),
        trace: TraceSettings::default(),
        owner: NodeOwner::Unclaimed,
        pack: None,
        origin: "unclaimed".to_string(),
        file: None,
    }
}

/// Returns the 11 built-in Video Studio node types (`md`, `text`, `voice`,
/// `composition`, `image`, `video`, `audio`, `subtitle`, `csv`, `html`, `file`).
pub fn builtin_node_types() -> Vec<NodeTypeDef> {
    let make = |pack: &str,
                id: &str,
                label: &str,
                category: &str,
                icon: &str,
                view: &str,
                media: Option<&str>,
                editor: &str,
                size: [u32; 2],
                priority: i32,
                editable: bool,
                interactive: bool,
                globs: &[&str],
                trace: TraceSettings| NodeTypeDef {
        id: id.to_string(),
        label: label.to_string(),
        category: category.to_string(),
        icon: icon.to_string(),
        description: String::new(),
        match_globs: globs.iter().map(|s| (*s).to_string()).collect(),
        priority,
        view: view.to_string(),
        media: media.map(ToString::to_string),
        editor: editor.to_string(),
        size,
        editable,
        interactive,
        script: if view == "script" {
            Some("table.js".to_string())
        } else {
            None
        },
        style: if view == "script" {
            Some("table.css".to_string())
        } else {
            None
        },
        input: if view == "script" {
            Some("text".to_string())
        } else {
            None
        },
        initial_document: None,
        options: serde_json::Map::new(),
        trace,
        owner: NodeOwner::Package {
            name: pack.to_string(),
        },
        pack: Some(pack.to_string()),
        origin: "builtin".to_string(),
        file: Some(format!("{id}.json")),
    };

    vec![
        make(
            "composition",
            "composition",
            "合成",
            "创作",
            "video",
            "file",
            Some("none"),
            "composition",
            [280, 184],
            100,
            false,
            false,
            &["*.composition.json", "*.comp.json"],
            TraceSettings::default(),
        ),
        make(
            "voice",
            "voice",
            "声音",
            "声音",
            "audio",
            "text",
            Some("audio"),
            "voice",
            [280, 212],
            10,
            true,
            false,
            &["*.voice.json"],
            TraceSettings {
                derive: 1,
                reference: 1,
                depend: 1,
                stop: false,
            },
        ),
        make(
            "media",
            "md",
            "脚本文稿",
            "文档",
            "md",
            "markdown",
            Some("text"),
            "markdown",
            [320, 240],
            0,
            true,
            false,
            &["*.{md,markdown}"],
            TraceSettings {
                derive: 0,
                reference: 2,
                depend: 1,
                stop: false,
            },
        ),
        make(
            "media",
            "text",
            "纯文本 / 代码",
            "文档",
            "text",
            "text",
            Some("text"),
            "code",
            [260, 140],
            0,
            true,
            false,
            &["*.{txt,json,yaml,yml,ts,tsx,js,jsx,mjs,py,css,sh,toml,ini,log}"],
            TraceSettings {
                derive: 0,
                reference: 1,
                depend: 1,
                stop: false,
            },
        ),
        make(
            "media",
            "image",
            "图片",
            "媒体",
            "image",
            "image",
            Some("image"),
            "image",
            [256, 144],
            0,
            false,
            false,
            &["*.{png,jpg,jpeg,webp,gif,svg,avif}"],
            TraceSettings {
                derive: 1,
                reference: 1,
                depend: 0,
                stop: false,
            },
        ),
        make(
            "media",
            "video",
            "视频",
            "媒体",
            "video",
            "video",
            Some("video"),
            "video",
            [256, 144],
            0,
            false,
            false,
            &["*.{mp4,webm,mov,mkv}"],
            TraceSettings {
                derive: 1,
                reference: 1,
                depend: 0,
                stop: false,
            },
        ),
        make(
            "media",
            "audio",
            "音频",
            "媒体",
            "audio",
            "audio",
            Some("audio"),
            "audio",
            [240, 64],
            0,
            false,
            false,
            &["*.{wav,mp3,flac,m4a,ogg,aac}"],
            TraceSettings {
                derive: 1,
                reference: 1,
                depend: 0,
                stop: false,
            },
        ),
        make(
            "media",
            "subtitle",
            "字幕",
            "文档",
            "text",
            "text",
            Some("subtitle"),
            "code",
            [260, 140],
            0,
            true,
            false,
            &["*.{srt,vtt,ass,ssa}"],
            TraceSettings {
                derive: 0,
                reference: 1,
                depend: 1,
                stop: false,
            },
        ),
        make(
            "media",
            "csv",
            "表格（CSV / TSV）",
            "数据",
            "table",
            "script",
            Some("none"),
            "code",
            [420, 260],
            0,
            true,
            true,
            &["*.{csv,tsv}"],
            TraceSettings {
                derive: 0,
                reference: 1,
                depend: 1,
                stop: false,
            },
        ),
        make(
            "media",
            "html",
            "HTML 页面",
            "文档",
            "html",
            "html",
            Some("none"),
            "code",
            [480, 320],
            0,
            true,
            true,
            &["*.{html,htm,xhtml}"],
            TraceSettings {
                derive: 1,
                reference: 1,
                depend: 1,
                stop: false,
            },
        ),
        make(
            "media",
            "file",
            "文件",
            "其他",
            "file",
            "file",
            Some("none"),
            "file",
            [240, 64],
            -100,
            false,
            false,
            &["*"],
            TraceSettings::default(),
        ),
    ]
}

/// Built-in node type registry keyed by type ID.
pub fn builtin_registry() -> BTreeMap<String, NodeTypeDef> {
    builtin_node_types()
        .into_iter()
        .map(|t| (t.id.clone(), t))
        .collect()
}

pub fn media_of(type_def: Option<&NodeTypeDef>) -> &str {
    type_def
        .and_then(|t| t.media.as_deref())
        .filter(|m| !m.is_empty())
        .unwrap_or("none")
}

/// Case-insensitive glob matching supporting `*`, `?`, `**`, `**/`, and `{a,b}` groups.
pub fn glob_matches(glob: &str, text: &str) -> bool {
    let variants = expand_braces(glob);
    let text_chars: Vec<char> = text.chars().map(|c| c.to_ascii_lowercase()).collect();
    variants.into_iter().any(|pattern| {
        let pat_chars: Vec<char> = pattern.chars().map(|c| c.to_ascii_lowercase()).collect();
        match_chars(&pat_chars, &text_chars)
    })
}

fn expand_braces(glob: &str) -> Vec<String> {
    let chars: Vec<char> = glob.chars().collect();
    let mut out = vec![String::new()];
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '}') {
                let end = i + 1 + rel_end;
                let inner: String = chars[i + 1..end].iter().collect();
                let alts: Vec<&str> = inner.split(',').collect();
                let mut next = Vec::with_capacity(out.len() * alts.len());
                for prefix in &out {
                    for alt in &alts {
                        next.push(format!("{prefix}{alt}"));
                    }
                }
                out = next;
                i = end + 1;
                continue;
            }
        }
        for s in &mut out {
            s.push(chars[i]);
        }
        i += 1;
    }
    out
}

fn match_chars(pat: &[char], text: &[char]) -> bool {
    // Iterative glob matching with backtracking for `*` and `**`.
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<(usize, usize, bool)> = None;

    while ti < text.len() {
        if pi + 1 < pat.len() && pat[pi] == '*' && pat[pi + 1] == '*' {
            // `**/` matches zero or more path segments; `**` matches across `/`.
            let mut next_pi = pi + 2;
            if next_pi < pat.len() && pat[next_pi] == '/' {
                next_pi += 1;
            }
            star = Some((next_pi, ti, true));
            pi = next_pi;
            continue;
        }
        if pi < pat.len() && pat[pi] == '*' {
            star = Some((pi + 1, ti, false));
            pi += 1;
            continue;
        }
        if pi < pat.len() && ((pat[pi] == '?' && text[ti] != '/') || pat[pi] == text[ti]) {
            pi += 1;
            ti += 1;
            continue;
        }
        if let Some((star_pi, star_ti, cross_slash)) = star {
            if cross_slash || text[star_ti] != '/' {
                let next_ti = star_ti + 1;
                star = Some((star_pi, next_ti, cross_slash));
                pi = star_pi;
                ti = next_ti;
                continue;
            }
        }
        return false;
    }

    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
        if pi < pat.len() && pat[pi] == '/' && pi >= 2 && pat[pi - 2] == '*' {
            pi += 1;
        }
    }
    pi == pat.len()
}

fn base_name(asset: &str) -> &str {
    asset.rsplit('/').next().unwrap_or(asset)
}

/// Returns specificity score (`>= 0`) if the node type claims `asset`, or `None`.
pub fn match_score(type_def: &NodeTypeDef, asset: &str) -> Option<i32> {
    if asset.is_empty() {
        return None;
    }
    let normalized = asset.replace('\\', "/");
    let mut best: Option<i32> = None;
    for glob in &type_def.match_globs {
        let target = if glob.contains('/') {
            normalized.as_str()
        } else {
            base_name(&normalized)
        };
        if glob_matches(glob, target) {
            let score = glob.chars().filter(|&c| c != '*').count() as i32;
            best = Some(best.map_or(score, |prev| prev.max(score)));
        }
    }
    best
}

/// Resolves the winning `NodeTypeDef` for `asset` (honoring optional `pinned` ID).
pub fn resolve_type(types: &[NodeTypeDef], asset: &str, pinned: Option<&str>) -> NodeTypeDef {
    if let Some(pin) = pinned.filter(|s| !s.is_empty()) {
        if let Some(found) = types.iter().find(|t| t.id == pin) {
            return found.clone();
        }
    }
    let mut best: Option<(&NodeTypeDef, i32)> = None;
    for t in types {
        let Some(score) = match_score(t, asset) else {
            continue;
        };
        let replace = match best {
            None => true,
            Some((prev, prev_score)) => {
                t.priority > prev.priority
                    || (t.priority == prev.priority
                        && (score > prev_score || (score == prev_score && t.id < prev.id)))
            }
        };
        if replace {
            best = Some((t, score));
        }
    }
    best.map(|(t, _)| t.clone())
        .unwrap_or_else(fallback_node_type)
}

/// Convenience resolver against a `BTreeMap<String, NodeTypeDef>` registry.
pub fn resolve_type_in_map(
    types: &BTreeMap<String, NodeTypeDef>,
    asset: &str,
    pinned: Option<&str>,
) -> NodeTypeDef {
    if let Some(pin) = pinned.filter(|s| !s.is_empty()) {
        if let Some(found) = types.get(pin) {
            return found.clone();
        }
    }
    let list: Vec<NodeTypeDef> = types.values().cloned().collect();
    resolve_type(&list, asset, None)
}

/// Resolves using the built-in default registry (`md`, `text`, `voice`, `composition`, ...).
pub fn resolve_builtin_type(asset: &str, pinned: Option<&str>) -> NodeTypeDef {
    let list = builtin_node_types();
    resolve_type(&list, asset, pinned)
}

/// Returns all node types claiming `asset`, sorted from highest priority/specificity to lowest.
pub fn types_for(types: &[NodeTypeDef], asset: &str) -> Vec<NodeTypeDef> {
    let mut matches: Vec<(NodeTypeDef, i32)> = types
        .iter()
        .filter_map(|t| match_score(t, asset).map(|s| (t.clone(), s)))
        .collect();
    matches.sort_by(|(a, sa), (b, sb)| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| sb.cmp(sa))
            .then_with(|| a.id.cmp(&b.id))
    });
    matches.into_iter().map(|(t, _)| t).collect()
}
