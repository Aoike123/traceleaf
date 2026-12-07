//! Disk nodepack loader (`nodes/*/pack.json` and `*.json` node definitions).

use crate::project::nodetypes::{NodeTypeDef, NodeTypeOrigin, builtin_node_types, normalize_type};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const PACK_API_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackRiskTier {
    Core,
    Elevated,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodePack {
    pub name: String,
    pub origin: String,
    pub dir: PathBuf,
    pub label: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub risk_tier: PackRiskTier,
    pub api_version: Option<u32>,
    pub compatible: bool,
    pub types: Vec<NodeTypeDef>,
    pub errors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_source: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct LoadedNodePacks {
    pub types: BTreeMap<String, NodeTypeDef>,
    pub packs: Vec<NodePack>,
}

fn is_valid_pack_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 40 {
        return false;
    }
    (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_valid_semver(version: &str) -> bool {
    let (core, pre) = match version.split_once('-') {
        Some((c, p)) => {
            if p.is_empty()
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            {
                return false;
            }
            (c, true)
        }
        None => (version, false),
    };
    let _ = pre;
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_valid_summary(summary: &str) -> bool {
    let trimmed = summary.trim();
    if trimmed.is_empty() || summary.chars().count() > 40 {
        return false;
    }
    if summary
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
    {
        return false;
    }
    let lower = summary.to_ascii_lowercase();
    if lower.contains("<!--") {
        return false;
    }
    // Reject simple HTML-like tags `<tag...>`.
    let bytes = summary.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'<' {
            let rest = &bytes[idx + 1..];
            let first = if rest.first() == Some(&b'/') {
                rest.get(1)
            } else {
                rest.first()
            };
            if first.is_some_and(|c| c.is_ascii_alphabetic()) && rest.contains(&b'>') {
                return false;
            }
        }
    }
    true
}

fn resolve_inside(dir: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains('\0') {
        return None;
    }
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return None;
    }
    let mut resolved = dir.to_path_buf();
    let mut pushed = false;
    for comp in rel_path.components() {
        match comp {
            Component::CurDir => continue,
            Component::Normal(seg) => {
                resolved.push(seg);
                pushed = true;
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if !pushed {
        return None;
    }
    Some(resolved)
}

fn read_json_no_bom(path: &Path) -> Result<serde_json::Value, String> {
    let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    serde_json::from_str(stripped).map_err(|e| e.to_string())
}

fn should_skip_entry(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules"
}

fn packs_in_root(root: &Path, origin: &str) -> Vec<NodePack> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut subdirs: Vec<(String, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if !ft.is_dir() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if should_skip_entry(&name) {
                return None;
            }
            Some((name, e.path()))
        })
        .collect();
    subdirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::with_capacity(subdirs.len());
    for (pack_name, dir) in subdirs {
        let mut pack = NodePack {
            name: pack_name.clone(),
            origin: origin.to_string(),
            dir: dir.clone(),
            label: pack_name.clone(),
            description: String::new(),
            summary: None,
            risk_tier: PackRiskTier::Elevated,
            api_version: Some(PACK_API_VERSION),
            compatible: true,
            types: Vec::new(),
            errors: Vec::new(),
            version: None,
            lifecycle: None,
            host: None,
            client: None,
            client_source: None,
        };

        let pack_json = dir.join("pack.json");
        if pack_json.exists() {
            match parse_pack_manifest(&pack_json, &dir, &pack_name, &mut pack) {
                Ok(true) => {}
                Ok(false) => {
                    out.push(pack);
                    continue;
                }
                Err(msg) => {
                    pack.compatible = false;
                    pack.errors.push(format!("pack.json：{msg}"));
                    out.push(pack);
                    continue;
                }
            }
        }

        let mut json_files: Vec<(String, PathBuf)> = fs::read_dir(&dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.ends_with(".json") && name != "pack.json" && !should_skip_entry(&name) {
                    Some((name, e.path()))
                } else {
                    None
                }
            })
            .collect();
        json_files.sort_by(|a, b| a.0.cmp(&b.0));

        for (file_name, file_path) in json_files {
            match read_json_no_bom(&file_path) {
                Ok(val) => {
                    let origin_info = NodeTypeOrigin {
                        pack: Some(pack_name.clone()),
                        origin: origin.to_string(),
                        file: Some(file_name.clone()),
                    };
                    match normalize_type(&val, &origin_info) {
                        Ok(def) => {
                            if let Some(ref script) = def.script
                                && resolve_inside(&dir, script).is_none()
                            {
                                pack.errors.push(format!(
                                    "{file_name}：{}：script 必须在包文件夹里",
                                    def.id
                                ));
                                continue;
                            }
                            if let Some(ref style) = def.style
                                && resolve_inside(&dir, style).is_none()
                            {
                                pack.errors.push(format!(
                                    "{file_name}：{}：style 必须在包文件夹里",
                                    def.id
                                ));
                                continue;
                            }
                            pack.types.push(def);
                        }
                        Err(e) => pack.errors.push(format!("{file_name}：{e}")),
                    }
                }
                Err(e) => pack.errors.push(format!("{file_name}：{e}")),
            }
        }

        if !pack.errors.is_empty() {
            invalidate_pack(&mut pack);
        }
        out.push(pack);
    }
    out
}

fn parse_pack_manifest(
    pack_json: &Path,
    dir: &Path,
    pack_name: &str,
    pack: &mut NodePack,
) -> Result<bool, String> {
    let val = read_json_no_bom(pack_json)?;
    let obj = val
        .as_object()
        .ok_or_else(|| "需要包声明对象".to_string())?;

    let api_ver = match obj.get("apiVersion") {
        None => Some(PACK_API_VERSION),
        Some(v) => v.as_u64().and_then(|n| u32::try_from(n).ok()),
    };
    pack.api_version = api_ver;
    if api_ver != Some(PACK_API_VERSION) || obj.contains_key("resources") {
        pack.compatible = false;
        pack.errors.push(
            "UNSUPPORTED_CONTRACT：当前仅支持 apiVersion: 1，资源 SDK v2 尚未启用".to_string(),
        );
        return Ok(false);
    }

    if let Some(label) = obj
        .get("label")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        pack.label = label.to_string();
    }
    if let Some(ver_val) = obj.get("version") {
        let ver = ver_val
            .as_str()
            .filter(|s| is_valid_semver(s))
            .ok_or_else(|| "version 必须是三段版本号".to_string())?;
        pack.version = Some(ver.to_string());
    } else {
        pack.version = Some("0.0.0".to_string());
    }

    let lifecycle = match obj.get("lifecycle") {
        None => "drain",
        Some(v) => v
            .as_str()
            .ok_or_else(|| "lifecycle 必须是字符串".to_string())?,
    };
    if lifecycle != "drain" {
        return Err("当前仅支持 drain：停用后拒绝新调用，既有调用受控收尾".to_string());
    }
    pack.lifecycle = Some(lifecycle.to_string());

    if let Some(desc) = obj
        .get("description")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        pack.description = desc.to_string();
    }

    if let Some(tier_val) = obj.get("riskTier") {
        pack.risk_tier = match tier_val.as_str() {
            Some("core") => PackRiskTier::Core,
            Some("elevated") => PackRiskTier::Elevated,
            _ => return Err("riskTier 必须是 core 或 elevated".to_string()),
        };
    }

    if let Some(summary_val) = obj
        .get("vw")
        .and_then(|v| v.as_object())
        .and_then(|vw| vw.get("summary"))
    {
        let summary = summary_val
            .as_str()
            .filter(|s| is_valid_summary(s))
            .ok_or_else(|| "vw.summary 必须是 1–40 个字符的单行纯文本".to_string())?;
        pack.summary = Some(summary.to_string());
    }

    for key in ["host", "client", "clientSource"] {
        let Some(val) = obj.get(key) else {
            continue;
        };
        let rel = val.as_str().unwrap_or("");
        let Some(resolved) = resolve_inside(dir, rel) else {
            pack.errors
                .push(format!("pack.json：{key} 必须是包文件夹里的相对路径"));
            continue;
        };
        if !is_valid_pack_name(pack_name) {
            pack.errors.push(format!(
                "包名「{pack_name}」只能是小写字母 / 数字 / -，带模块的包不启动"
            ));
            continue;
        }
        match key {
            "host" => pack.host = Some(resolved),
            "client" => pack.client = Some(resolved),
            "clientSource" => pack.client_source = Some(resolved),
            _ => {}
        }
    }

    Ok(true)
}

fn invalidate_pack(pack: &mut NodePack) {
    pack.compatible = false;
    pack.types.clear();
    pack.host = None;
    pack.client = None;
    pack.client_source = None;
}

/// Loads nodepacks from `nodes_dir` and optional `extra_roots`, validating
/// manifest contracts, duplicate pack names, and node type ID conflicts.
pub fn load_node_packs(nodes_dir: &Path, extra_roots: &[&Path]) -> LoadedNodePacks {
    let mut seen_roots = HashSet::new();
    let mut roots = Vec::new();
    for root in std::iter::once(nodes_dir).chain(extra_roots.iter().copied()) {
        let resolved = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
        if seen_roots.insert(resolved.clone()) {
            roots.push(resolved);
        }
    }

    let mut packs: Vec<NodePack> = roots
        .iter()
        .flat_map(|r| packs_in_root(r, "package"))
        .collect();

    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for p in &packs {
        *name_counts.entry(p.name.clone()).or_insert(0) += 1;
    }
    for p in &mut packs {
        if name_counts.get(&p.name).copied().unwrap_or(0) > 1 {
            p.errors.push("包名重复，拒绝加载".to_string());
            invalidate_pack(p);
        }
    }

    let mut claimed = HashSet::new();
    let mut conflicts = HashSet::new();
    for p in packs.iter().filter(|p| p.compatible) {
        for t in &p.types {
            if !claimed.insert(t.id.clone()) {
                conflicts.insert(t.id.clone());
            }
        }
    }

    let mut types = BTreeMap::new();
    for p in &mut packs {
        let collisions: Vec<String> = p
            .types
            .iter()
            .filter(|t| conflicts.contains(&t.id))
            .map(|t| t.id.clone())
            .collect();
        if !collisions.is_empty() {
            p.errors
                .push(format!("节点类型 ID 冲突：{}", collisions.join("、")));
            invalidate_pack(p);
        }
        if p.compatible {
            for t in &p.types {
                types.insert(t.id.clone(), t.clone());
            }
        }
    }

    LoadedNodePacks { types, packs }
}

/// Loads nodepacks from disk if `nodes_dir` is provided and exists, merging any
/// missing built-in default node types (`md`, `text`, `voice`, `composition`, ...).
pub fn load_node_packs_with_builtins(
    nodes_dir: Option<&Path>,
    extra_roots: &[&Path],
) -> LoadedNodePacks {
    let mut loaded = match nodes_dir {
        Some(dir) if dir.is_dir() => load_node_packs(dir, extra_roots),
        _ => LoadedNodePacks::default(),
    };
    for builtin in builtin_node_types() {
        loaded.types.entry(builtin.id.clone()).or_insert(builtin);
    }
    loaded
}

/// Filters out node types belonging to disabled pack names.
pub fn filter_types(
    types: &BTreeMap<String, NodeTypeDef>,
    disabled_packs: &HashSet<String>,
) -> BTreeMap<String, NodeTypeDef> {
    if disabled_packs.is_empty() {
        return types.clone();
    }
    types
        .iter()
        .filter(|(_, t)| {
            t.pack
                .as_ref()
                .is_none_or(|pack_name| !disabled_packs.contains(pack_name))
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Resolves a package-internal relative file (such as `script` or `style`).
pub fn node_type_file(
    packs: &[NodePack],
    pack_name: Option<&str>,
    origin: &str,
    rel: Option<&str>,
) -> Option<PathBuf> {
    let pack_name = pack_name?;
    let rel = rel?;
    let pack = packs
        .iter()
        .find(|p| p.name == pack_name && p.origin == origin)?;
    resolve_inside(&pack.dir, rel)
}
