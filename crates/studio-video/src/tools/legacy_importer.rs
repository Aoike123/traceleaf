use super::hash::{Sha256, sha256_hex};
use super::json_order::{Order, stringify};
use super::legacy_text::{sanitize, strip};
use super::path_guard::{
    absolute, is_link, is_within_normalized, lstat, no_symlinks, reject_hidden,
    resolve_canonical_path, same,
};
use super::scanner::{extension, legacy_home, plain_dir, walk_files};
use super::storage::{atomic_write, millis, with_target_lock};
use super::{Result, ToolError, VideoSessionCtx, opt_bool, opt_string, string_arg};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const TEXT_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Debug, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum LegacyDetails {
    Asset {
        label: String,
        category: String,
        manifest_entry: Value,
    },
    Method {
        title: String,
        sop_method: Value,
    },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyItem {
    pub id: String,
    pub rel_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub stripped_metadata_keys: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<String>,
    #[serde(flatten)]
    pub details: LegacyDetails,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyLibraryScan {
    pub legacy_root_dir: PathBuf,
    pub exists: bool,
    pub assets_dir_exists: bool,
    pub methods_dir_exists: bool,
    pub dedupe_by_hash: bool,
    pub total_scanned: usize,
    pub unique_count: usize,
    pub duplicates_skipped: usize,
    pub duplicate_hashes: Vec<String>,
    pub assets: Vec<LegacyItem>,
    pub methods: Vec<LegacyItem>,
}

fn bad(message: impl Into<String>) -> ToolError {
    ToolError::Invalid(message.into())
}

fn checked_source(root: &Path, rel: &str) -> Result<PathBuf> {
    let path = absolute(&root.join(rel))?;
    no_symlinks(&path)?;
    let real = resolve_canonical_path(&path)?;
    if !is_within_normalized(root, &real)
        || !same(&path, &real)
        || !lstat(&path)?.is_some_and(|s| s.is_file() && !is_link(&s))
    {
        return Err(bad(format!("unsafe legacy source: {rel}")));
    }
    Ok(path)
}

fn copy_digest(mut source: File, mut output: impl Write) -> Result<(String, u64)> {
    let mut hash = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    let mut total = 0;
    loop {
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        output.write_all(&buf[..n])?;
        total += n as u64;
    }
    Ok((hash.finish(), total))
}

struct Source {
    sha: String,
    len: u64,
    bytes: Vec<u8>,
}
impl Source {
    fn open(root: &Path, rel: &str, capture_limit: u64) -> Result<Self> {
        let path = checked_source(root, rel)?;
        let file = File::open(&path)?;
        let len = file.metadata()?.len();
        checked_source(root, rel)?;
        let mut bytes = Vec::new();
        let (sha, len) = if len <= capture_limit {
            copy_digest(file, &mut bytes)?
        } else {
            copy_digest(file, std::io::sink())?
        };
        Ok(Self { sha, len, bytes })
    }
    fn json(&self) -> Option<(Value, Order)> {
        if self.len > TEXT_LIMIT {
            return None;
        }
        let bytes = self
            .bytes
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(&self.bytes);
        Some((
            serde_json::from_slice(bytes).ok()?,
            serde_json::from_slice(bytes).ok()?,
        ))
    }
}

fn suffix(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rfind('.').map(|i| &name[i..]).unwrap_or("")
}

fn text_file(path: &str) -> bool {
    matches!(
        suffix(path).to_ascii_lowercase().as_str(),
        ".json"
            | ".md"
            | ".txt"
            | ".yaml"
            | ".yml"
            | ".srt"
            | ".vtt"
            | ".css"
            | ".ts"
            | ".tsx"
            | ".js"
            | ".svg"
            | ".cube"
    )
}
fn clean_slug(raw: &str) -> String {
    let mut slug = String::new();
    let mut invalid_run = false;
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            slug.push(c);
            invalid_run = false;
        } else if !invalid_run {
            slug.push('-');
            invalid_run = true;
        }
    }
    slug.trim_matches('-').into()
}
fn item_id(kind: &str, rel: &str, raw: &Value) -> String {
    if let Some(id) = raw.as_str().map(str::trim)
        && (2..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return id.into();
    }
    let body = rel.split_once('/').map_or(rel, |(_, s)| s);
    let tail = suffix(body);
    let stem = if tail.len() > 1 {
        &body[..body.len() - tail.len()]
    } else {
        body
    };
    let stem = clean_slug(stem).to_ascii_lowercase();
    let hash = sha256_hex(format!("{kind}:{rel}"));
    format!(
        "{}-{}",
        if stem.is_empty() { kind } else { &stem },
        &hash[..8]
    )
}

fn title<'a>(meta: &'a Value, fields: &[&str], fallback: &'a str) -> String {
    fields
        .iter()
        .find_map(|k| meta[*k].as_str().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(fallback)
        .into()
}
fn basename(rel: &str) -> &str {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name.strip_suffix(extension(name)).unwrap_or(name)
}
fn clean_string(s: &str, field: &str, stripped: &mut Vec<String>) -> String {
    let (text, changed) = sanitize(s);
    if changed {
        stripped.push(field.into());
    }
    text
}

fn asset(root: &Path, rel: String, record: bool) -> Result<LegacyItem> {
    let mut stripped = Vec::new();
    let mut src = Source::open(root, &rel, if text_file(&rel) { TEXT_LIMIT } else { 0 })?;
    let json = suffix(&rel).eq_ignore_ascii_case(".json");
    let clean = if json {
        src.json().map(|(v, mut order)| {
            let field = if record && v.is_object() {
                "record"
            } else {
                "asset"
            };
            strip(v, &mut order, field, &mut stripped)
        })
    } else if text_file(&rel) && src.len <= TEXT_LIMIT {
        Some(Value::String(clean_string(
            &String::from_utf8_lossy(&src.bytes),
            "text",
            &mut stripped,
        )))
    } else {
        None
    };
    let meta = clean
        .as_ref()
        .filter(|v| v.is_object())
        .unwrap_or(&Value::Null);
    let record = record && meta.is_object();
    let rel_base = rel.strip_prefix("assets/").unwrap();
    let dir = rel.rsplit_once('/').unwrap().0;
    let default_category = if let Some((dir, _)) = rel_base.split_once('/') {
        dir.to_owned()
    } else if record {
        rel_base.into()
    } else {
        extension(&rel).trim_start_matches('.').to_ascii_lowercase()
    };
    let category = if record {
        meta["type"].as_str().unwrap_or(&default_category).into()
    } else if default_category.is_empty() {
        "file".into()
    } else {
        default_category
    };
    let id = item_id("asset", &rel, &meta["id"]);
    let label = if record {
        title(
            meta,
            &["label", "title"],
            dir.rsplit('/').next().unwrap_or(dir),
        )
    } else {
        title(meta, &["label", "title", "name"], basename(&rel))
    };
    let mut manifest =
        json!({"id":id,"kind":"asset","label":label,"category":category,"rel_path":rel});
    if meta.is_object() {
        manifest["metadata"] = meta.clone();
    }
    if meta["description"]
        .as_str()
        .is_some_and(|s| record || !s.is_empty())
    {
        manifest["description"] = meta["description"].clone();
    }
    if let Some(tags) = meta["tags"].as_array() {
        manifest["tags"] = json!(tags.iter().filter_map(Value::as_str).collect::<Vec<_>>());
    }
    if record {
        for k in ["pack", "type"] {
            if meta[k].is_string() {
                manifest[k] = meta[k].clone();
            }
        }
        for filename in ["content.json", "content.bin"] {
            let payload = format!("{dir}/{filename}");
            if !lstat(&root.join(&payload))?.is_some_and(|s| s.is_file() && !is_link(&s)) {
                continue;
            }
            src = Source::open(
                root,
                &payload,
                if filename == "content.json" {
                    TEXT_LIMIT
                } else {
                    0
                },
            )?;
            manifest["payload_rel_path"] = json!(payload);
            if filename == "content.json"
                && let Some((v, mut order)) = src.json()
            {
                manifest["content"] = strip(v, &mut order, "content", &mut stripped);
            }
            break;
        }
    } else if let Some(content) = clean {
        manifest["content"] = content;
    }
    manifest["sha256"] = json!(src.sha);
    manifest["size_bytes"] = json!(src.len);
    Ok(LegacyItem {
        id,
        rel_path: rel,
        sha256: src.sha,
        size_bytes: src.len,
        stripped_metadata_keys: stripped,
        duplicate_of: None,
        details: LegacyDetails::Asset {
            label,
            category,
            manifest_entry: manifest,
        },
    })
}

fn method(root: &Path, rel: String) -> Result<LegacyItem> {
    let src = Source::open(root, &rel, u64::MAX)?;
    let mut stripped = Vec::new();
    let parsed = suffix(&rel)
        .eq_ignore_ascii_case(".json")
        .then(|| src.json())
        .flatten();
    let (mut body, mut order, title, gates, version) = if let Some((v, mut order)) = parsed {
        let mut body = strip(v, &mut order, "method", &mut stripped);
        if !body.is_object() {
            body = json!({"value":body});
            let mut wrapper = Order::fields(&[]);
            wrapper.set("value", order);
            order = wrapper;
        }
        let title = title(&body, &["title", "name", "label"], basename(&rel));
        let version = body["version"].as_f64().unwrap_or(1.0).trunc().max(1.0);
        let version = if version < i64::MAX as f64 {
            json!(version as i64)
        } else {
            json!(version)
        };
        let gates = body
            .as_object_mut()
            .unwrap()
            .remove("gates")
            .filter(|v| !v.is_null())
            .unwrap_or_else(|| json!([]));
        (body, order, title, gates, version)
    } else {
        let clean = clean_string(
            &String::from_utf8_lossy(&src.bytes),
            "method.body",
            &mut stripped,
        );
        let title = clean
            .lines()
            .find_map(|l| {
                l.trim_start()
                    .strip_prefix('#')?
                    .strip_prefix(char::is_whitespace)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| basename(&rel))
            .to_owned();
        let format = extension(&rel).trim_start_matches('.').to_ascii_lowercase();
        (
            json!({"format":if format.is_empty() {"text"} else {&format},"body":clean}),
            Order::fields(&["id", "studio_id", "title", "version", "format", "body"]),
            title,
            json!([]),
            json!(1),
        )
    };
    let id = item_id("method", &rel, &body["id"]);
    let gates_json = stringify(&gates, order.field("gates"), false);
    for (k, v) in [
        ("id", json!(id)),
        ("studio_id", json!("video")),
        ("title", json!(title)),
        ("version", version.clone()),
    ] {
        body[k] = v;
        order.set(k, Order::Scalar);
    }
    let sop_method = json!({"id":id,"studio_id":"video","title":title,"version":version,"method":body,"gates":gates,
        "method_json":stringify(&body,&order,false),"gates_json":gates_json,"source_rel_path":rel,"sha256":src.sha});
    Ok(LegacyItem {
        id,
        rel_path: rel,
        sha256: src.sha,
        size_bytes: src.len,
        stripped_metadata_keys: stripped,
        duplicate_of: None,
        details: LegacyDetails::Method { title, sop_method },
    })
}

fn skip(name: &str, dir: bool) -> bool {
    name == ".lock"
        || name.ends_with(".tmp")
        || dir
            && (matches!(
                name,
                "trash" | "versions" | "identities" | ".git" | "node_modules"
            ) || name
                .to_ascii_lowercase()
                .rsplit_once(".bak-")
                .is_some_and(|(_, tail)| {
                    !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())
                }))
}

pub fn scan_legacy_library(
    legacy_root_dir: Option<&Path>,
    dedupe_by_hash: bool,
) -> Result<LegacyLibraryScan> {
    let home = legacy_home(legacy_root_dir)?;
    let exists = plain_dir(&home);
    let root = if exists {
        resolve_canonical_path(home)?
    } else {
        home
    };
    let assets = root.join("assets");
    let methods = root.join("methods");
    let mut scan = LegacyLibraryScan {
        exists,
        legacy_root_dir: root.clone(),
        assets_dir_exists: exists && plain_dir(&assets),
        methods_dir_exists: exists && plain_dir(&methods),
        dedupe_by_hash,
        total_scanned: 0,
        unique_count: 0,
        duplicates_skipped: 0,
        duplicate_hashes: Vec::new(),
        assets: Vec::new(),
        methods: Vec::new(),
    };
    let mut seen = HashMap::new();
    let mut duplicates = HashSet::new();
    let mut add = |mut item: LegacyItem| {
        scan.total_scanned += 1;
        if let Some(first) = seen.get(&item.sha256) {
            scan.duplicates_skipped += 1;
            if duplicates.insert(item.sha256.clone()) {
                scan.duplicate_hashes.push(item.sha256.clone());
            }
            if dedupe_by_hash {
                return;
            }
            item.duplicate_of = Some(String::clone(first));
        } else {
            seen.insert(item.sha256.clone(), item.id.clone());
        }
        match item.details {
            LegacyDetails::Asset { .. } => scan.assets.push(item),
            LegacyDetails::Method { .. } => scan.methods.push(item),
        }
    };
    if scan.assets_dir_exists {
        let mut handled = HashSet::new();
        for rel in walk_files(&assets, 12, 2000, skip).0 {
            let full = format!("assets/{rel}");
            let (parent, name) = full.rsplit_once('/').unwrap();
            if handled.contains(parent) {
                continue;
            }
            if matches!(name, "content.json" | "content.bin")
                && lstat(&root.join(parent).join("record.json"))?
                    .is_some_and(|s| !is_link(&s) && s.is_file())
            {
                continue;
            }
            let item = asset(&root, full.clone(), name == "record.json")?;
            if name == "record.json"
                && matches!(&item.details, LegacyDetails::Asset { manifest_entry,.. } if manifest_entry["metadata"].is_object())
            {
                handled.insert(parent.to_owned());
            }
            add(item);
        }
    }
    if scan.methods_dir_exists {
        for rel in walk_files(&methods, 12, 2000, skip).0 {
            add(method(&root, format!("methods/{rel}"))?);
        }
    }
    scan.unique_count = seen.len();
    Ok(scan)
}

struct ImportGuard {
    data: PathBuf,
    target: PathBuf,
    legacy: PathBuf,
    projects: Vec<PathBuf>,
}

impl ImportGuard {
    fn new(
        data: &Path,
        registered: &[PathBuf],
        ctx: &VideoSessionCtx,
        legacy: &Path,
        args: &Value,
    ) -> Result<Self> {
        let bound = resolve_canonical_path(&ctx.root_path)?;
        for key in [
            "project_root_dir",
            "projectRootDir",
            "root_path",
            "rootPath",
        ] {
            if args.get(key).is_some()
                && !same(&resolve_canonical_path(string_arg(args, key)?)?, &bound)
            {
                return Err(bad(format!(
                    "caller {key} conflicts with registered session ctx.root_path"
                )));
            }
        }
        let mut projects = registered
            .iter()
            .map(resolve_canonical_path)
            .collect::<Result<Vec<_>>>()?;
        projects.push(bound);
        if !data.is_absolute() {
            return Err(bad(
                "legacy imports require an absolute external data directory",
            ));
        }
        let data = absolute(data)?;
        no_symlinks(&data)?;
        let data = resolve_canonical_path(data)?;
        let mut caller_target: Option<PathBuf> = None;
        for key in ["target_dir", "targetDir"] {
            if args.get(key).is_none() {
                continue;
            }
            let candidate = absolute(Path::new(string_arg(args, key)?))?;
            no_symlinks(&candidate)?;
            let candidate = resolve_canonical_path(candidate)?;
            if caller_target
                .as_ref()
                .is_some_and(|prev| !same(prev, &candidate))
            {
                return Err(bad("conflicting target_dir and targetDir"));
            }
            caller_target = Some(candidate);
        }
        let target = caller_target.unwrap_or_else(|| data.join("imports"));
        let guard = Self {
            data,
            target,
            legacy: resolve_canonical_path(legacy)?,
            projects,
        };
        guard.check(&guard.target)?;
        Ok(guard)
    }

    // Directory creation may need an ancestor of target, but every mutation must be
    // in data, and both the raw spelling and canonical existing ancestor are checked.
    fn check(&self, path: &Path) -> Result<()> {
        let path = absolute(path)?;
        no_symlinks(&path)?;
        let real = resolve_canonical_path(&path)?;
        if !same(&real, &path)
            || !real.starts_with(&self.data)
            || !(real.starts_with(&self.target) || self.target.starts_with(&real))
            || is_within_normalized(&self.legacy, &real)
            || self.projects.iter().any(|p| is_within_normalized(p, &real))
        {
            return Err(bad(format!(
                "unsafe legacy import destination: {}",
                path.display()
            )));
        }
        // The host can keep its data in ~/.meridian. Only the host selects that
        // base; tool arguments cannot introduce a hidden metadata directory below it.
        reject_hidden(
            real.strip_prefix(&self.data)
                .map_err(|_| bad("import outside data directory"))?,
        )?;
        Ok(())
    }

    fn file(&self, path: &Path) -> Result<()> {
        if !is_within_normalized(&self.target, path) || same(&self.target, path) {
            return Err(bad("import file outside target directory"));
        }
        self.check(path)?;
        if lstat(path)?.is_some_and(|s| !s.is_file()) {
            return Err(bad("invalid import file target"));
        }
        Ok(())
    }

    fn publish(&self, dest: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
        self.file(dest)?;
        atomic_write(
            dest,
            |p| self.check(p),
            |f| {
                self.file(dest)?;
                write(f)
            },
            || self.file(dest),
        )
    }
    fn write_json(&self, dest: &Path, value: &Value) -> Result<()> {
        self.publish(dest, |f| {
            serde_json::to_writer_pretty(&mut *f, value)?;
            f.write_all(b"\n")?;
            Ok(())
        })
    }
}

fn select(scan: LegacyLibraryScan, args: &Value) -> Result<LegacyItem> {
    if !scan.exists {
        return Err(bad("legacy directory does not exist"));
    }
    let rel = opt_string(args, &["rel_path", "relPath"])?;
    let id = opt_string(args, &["item_id", "itemId"])?;
    let sha = opt_string(args, &["sha256"])?;
    if rel.is_none() && id.is_none() && sha.is_none() {
        return Err(bad("expected item_id, rel_path or sha256"));
    }
    let rel = rel
        .map(|s| -> Result<String> {
            let path = checked_source(&scan.legacy_root_dir, s.trim())?;
            Ok(path
                .components()
                .skip(scan.legacy_root_dir.components().count())
                .collect::<PathBuf>()
                .to_string_lossy()
                .replace('\\', "/"))
        })
        .transpose()?;
    scan.assets
        .into_iter()
        .chain(scan.methods)
        .find(|item| {
            if let Some(rel) = &rel {
                &item.rel_path == rel
            } else if let Some(id) = id {
                item.id == id.trim()
            } else {
                sha.is_some_and(|s| s.trim().eq_ignore_ascii_case(&item.sha256))
            }
        })
        .ok_or_else(|| bad("legacy item not found"))
}

pub fn import_legacy_item(
    data_dir: &Path,
    registered_project_roots: &[PathBuf],
    ctx: &VideoSessionCtx,
    args: &Value,
) -> Result<Value> {
    let home = legacy_home(
        opt_string(args, &["legacy_root_dir", "legacyRootDir", "home_dir"])?.map(Path::new),
    )?;
    let guard = ImportGuard::new(data_dir, registered_project_roots, ctx, &home, args)?;
    let dedupe = opt_bool(args, &["dedupe_by_hash", "dedupeByHash"])?.unwrap_or(true);
    let item = select(scan_legacy_library(Some(&home), false)?, args)?;
    let manifest_path = guard.target.join("import-manifest.json");
    with_target_lock(&manifest_path, || {
        guard.file(&manifest_path)?;
        let mut manifest = match lstat(&manifest_path)? {
            None => json!({"version":1,"items":{}}),
            Some(_) => {
                let v = serde_json::from_slice::<Value>(&fs::read(&manifest_path)?).ok();
                let records = v.and_then(|mut v| {
                    v.get_mut("items")
                        .filter(|i| i.is_object())
                        .map(Value::take)
                });
                json!({"version":1,"items":records.unwrap_or_else(|| json!({}))})
            }
        };
        let mut result = json!({"imported":true,"skippedDuplicate":false,"sha256":item.sha256,"targetDir":guard.target,
            "manifestPath":manifest_path,"strippedMetadataKeys":item.stripped_metadata_keys,"item":item});
        if dedupe && let Some(existing) = manifest["items"].get(&item.sha256) {
            let path = Path::new(string_arg(existing, "targetPath")?);
            guard.file(path)?;
            if lstat(path)?.is_some() {
                result["imported"] = json!(false);
                result["skippedDuplicate"] = json!(true);
                result["reason"] = json!("duplicate_sha256");
                result["targetPath"] = json!(path);
                return Ok(result);
            }
        }
        let slug = clean_slug(&item.id);
        let slug: String = slug.chars().take(64).collect();
        let name = format!(
            "{}-{}",
            if slug.is_empty() { "item" } else { &slug },
            &item.sha256[..12]
        );
        let (kind, dest) = match &item.details {
            LegacyDetails::Method { sop_method, .. } => {
                let dest = guard.target.join("methods").join(format!("{name}.json"));
                guard.write_json(&dest, sop_method)?;
                ("method", dest)
            }
            LegacyDetails::Asset { manifest_entry, .. } => {
                let dir = format!("assets/{name}");
                let dest = guard.target.join(&dir).join("manifest.json");
                guard.file(&dest)?;
                let mut entry = manifest_entry.clone();
                let source = entry["payload_rel_path"].as_str().unwrap_or(&item.rel_path);
                if !text_file(source) {
                    let ext = extension(source);
                    let rel = format!("{dir}/payload{}", if ext.is_empty() { ".bin" } else { ext });
                    let payload = guard.target.join(&rel);
                    guard.publish(&payload, |out| {
                        let path = checked_source(&guard.legacy, source)?;
                        let file = File::open(path)?;
                        checked_source(&guard.legacy, source)?;
                        guard.file(&payload)?;
                        let (sha, len) = copy_digest(file, out)?;
                        if sha != item.sha256 || len != item.size_bytes {
                            return Err(ToolError::Conflict(
                                "legacy payload changed since scan".into(),
                            ));
                        }
                        Ok(())
                    })?;
                    entry["payload_rel_path"] = json!(rel);
                }
                guard.write_json(&dest, &entry)?;
                ("asset", dest)
            }
        };
        manifest["items"][&item.sha256] = json!({"sha256":item.sha256,"kind":kind,"id":item.id,"sourceRelPath":item.rel_path,
            "targetPath":dest,"importedAtMs":millis(SystemTime::now())});
        guard.write_json(&manifest_path, &manifest)?;
        result["targetPath"] = json!(dest);
        Ok(result)
    })
}
