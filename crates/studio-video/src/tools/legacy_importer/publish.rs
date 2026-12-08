//! Publish scrubbed imports under the target lock and verify payload hashes before commit.

use super::{
    LegacyDetails, LegacyItem, LegacyLibraryScan, bad, checked_source, clean_slug, copy_digest,
    scan_legacy_library, text_file,
};
use crate::tools::{
    Result, ToolError, VideoSessionCtx,
    node_io::{MAX_JSON_DOC_BYTES, read_bounded_bytes},
    opt_bool, opt_string,
    path_guard::{
        absolute, is_within_normalized, lstat, no_symlinks, open_regular, reject_hidden,
        resolve_canonical_path, same,
    },
    scanner::{extension, legacy_home},
    storage::{atomic_write, ensure_dir, millis, with_target_lock},
    string_arg,
};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    time::SystemTime,
};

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
        .map(|_| ())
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
    let mut result = json!({"imported":true,"skippedDuplicate":false,"sha256":item.sha256,"targetDir":guard.target,
        "manifestPath":manifest_path,"strippedMetadataKeys":item.stripped_metadata_keys,"item":item});
    let slug: String = clean_slug(&item.id).chars().take(64).collect();
    let name = format!(
        "{}-{}",
        if slug.is_empty() { "item" } else { &slug },
        &item.sha256[..12]
    );
    let (kind, dest, mut document, payload) = match item.details {
        LegacyDetails::Method { sop_method, .. } => (
            "method",
            guard.target.join("methods").join(format!("{name}.json")),
            sop_method,
            None,
        ),
        LegacyDetails::Asset { manifest_entry, .. } => {
            let dir = format!("assets/{name}");
            let dest = guard.target.join(&dir).join("manifest.json");
            let source = manifest_entry["payload_rel_path"]
                .as_str()
                .unwrap_or(&item.rel_path);
            let payload = (!text_file(source)).then(|| {
                let ext = extension(source);
                let rel = format!("{dir}/payload{}", if ext.is_empty() { ".bin" } else { ext });
                (source.to_owned(), rel)
            });
            ("asset", dest, manifest_entry, payload)
        }
    };

    if lstat(&guard.target)?.is_none() {
        // A first import must validate every destination before creating the target.
        guard.file(&manifest_path)?;
        guard.file(&dest)?;
        if let Some((source, rel)) = &payload {
            checked_source(&guard.legacy, source)?;
            guard.file(&guard.target.join(rel))?;
        }
    }
    // The manifest lock key depends on the physical identity of its parent.
    ensure_dir(&guard.target, &|p| guard.check(p))?;
    with_target_lock(&manifest_path, || {
        guard.file(&manifest_path)?;
        let mut manifest = match lstat(&manifest_path)? {
            None => json!({"version":1,"items":{}}),
            Some(_) => {
                let bytes =
                    read_bounded_bytes(&manifest_path, MAX_JSON_DOC_BYTES, "import-manifest")?;
                let v = serde_json::from_slice::<Value>(&bytes).ok();
                let records = v.and_then(|mut v| {
                    v.get_mut("items")
                        .filter(|i| i.is_object())
                        .map(Value::take)
                });
                json!({"version":1,"items":records.unwrap_or_else(|| json!({}))})
            }
        };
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
        if let Some((source, rel)) = payload {
            guard.file(&dest)?;
            let payload = guard.target.join(&rel);
            guard.publish(&payload, |out| {
                let path = checked_source(&guard.legacy, &source)?;
                let file = open_regular(&path)?;
                guard.file(&payload)?;
                let (sha, len) = copy_digest(file, out)?;
                if sha != item.sha256 || len != item.size_bytes {
                    return Err(ToolError::Conflict(
                        "legacy payload changed since scan".into(),
                    ));
                }
                Ok(())
            })?;
            document["payload_rel_path"] = json!(rel);
        }
        guard.write_json(&dest, &document)?;
        manifest["items"][&item.sha256] = json!({"sha256":item.sha256,"kind":kind,"id":item.id,"sourceRelPath":item.rel_path,
            "targetPath":dest,"importedAtMs":millis(SystemTime::now())});
        guard.write_json(&manifest_path, &manifest)?;
        result["targetPath"] = json!(dest);
        Ok(result)
    })
}
