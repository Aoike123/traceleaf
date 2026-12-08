use super::hash::{sha1_hex, sha256_hex};
use super::path_guard::{
    WorkspacePath, open_regular, resolve_safe_workspace_path, same, workspace_root,
};
use super::storage::{atomic_write, millis, with_target_lock};
use super::{Result, ToolError, string_arg};
use serde_json::{Value, json};
use std::io::{BufReader, ErrorKind, Read, Write};
use std::path::Path;

/// Maximum byte size accepted for workspace JSON and text node documents (4 MiB).
pub const MAX_JSON_DOC_BYTES: u64 = 4 * 1024 * 1024;

const STREAM_CHUNK_BYTES: usize = 64 * 1024;

// Built-in node packs, in descending match priority. The file pack claims "*".
pub(super) fn node_type(path: &str) -> (&'static str, bool) {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if name.ends_with(".composition.json") {
        return ("composition", false);
    }
    if name.ends_with(".voice.json") {
        return ("voice", true);
    }
    match name.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("") {
        "wav" | "mp3" | "flac" | "m4a" | "ogg" | "aac" => ("audio", false),
        "csv" | "tsv" => ("csv", true),
        "html" | "htm" | "xhtml" => ("html", true),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "avif" => ("image", false),
        "md" | "markdown" => ("md", true),
        "srt" | "vtt" | "ass" | "ssa" => ("subtitle", true),
        "txt" | "json" | "yaml" | "yml" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "py" | "css"
        | "sh" | "toml" | "ini" | "log" => ("text", true),
        "mp4" | "webm" | "mov" | "mkv" => ("video", false),
        _ => ("file", false),
    }
}

struct Snapshot {
    bytes: Vec<u8>,
    mtime: i64,
}

pub(super) fn read_bounded_bytes(path: &Path, max_bytes: u64, label: &str) -> Result<Vec<u8>> {
    let file = open_regular(path)?;
    read_bounded_from_file(file, path, max_bytes, label)
}

fn read_bounded_from_file(
    file: std::fs::File,
    path: &Path,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>> {
    let meta = file.metadata()?;
    let too_large = || {
        ToolError::Invalid(format!(
            "{label} exceeds {max_bytes} byte limit: {}",
            path.display()
        ))
    };
    if meta.len() > max_bytes {
        return Err(too_large());
    }
    let cap = usize::try_from(meta.len()).unwrap_or(STREAM_CHUNK_BYTES);
    let mut bytes = Vec::with_capacity(cap.min(max_bytes as usize));
    let mut reader = BufReader::with_capacity(STREAM_CHUNK_BYTES, file);
    let mut chunk = [0u8; STREAM_CHUNK_BYTES];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        if (bytes.len() as u64).saturating_add(n as u64) > max_bytes {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    Ok(bytes)
}

fn snapshot(path: &Path, limit: u64) -> Result<Option<Snapshot>> {
    let file = match open_regular(path) {
        Ok(file) => file,
        Err(ToolError::Io(error)) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mtime = millis(file.metadata()?.modified()?);
    let bytes = read_bounded_from_file(file, path, limit, "file")?;
    Ok(Some(Snapshot { bytes, mtime }))
}

pub fn node_read(root: &Path, args: &Value) -> Result<Value> {
    let raw = string_arg(args, "path")?;
    let path = resolve_safe_workspace_path(root, raw)?;
    let data = snapshot(&path.abs_path, MAX_JSON_DOC_BYTES)?
        .ok_or_else(|| ToolError::Invalid(format!("file not found: {}", path.rel_path)))?;
    if !same(
        &resolve_safe_workspace_path(root, raw)?.abs_path,
        &path.abs_path,
    ) {
        return Err(ToolError::Conflict(
            "target path changed during read".into(),
        ));
    }
    let text = String::from_utf8_lossy(&data.bytes);
    let total = text.bytes().filter(|&b| b == b'\n').count() + 1;
    let line = |key: &str, default: usize| -> Result<usize> {
        match args.get(key) {
            None => Ok(default),
            Some(n) => n
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .or_else(|| {
                    n.as_f64()
                        .filter(|f| f.is_finite() && *f >= 1.0 && *f <= (u32::MAX as f64))
                        .and_then(|f| usize::try_from(f.trunc() as u64).ok())
                })
                .filter(|&n| n > 0)
                .ok_or_else(|| {
                    ToolError::Invalid(format!("expected positive line number for {key}"))
                }),
        }
    };
    let start = line("start", 1)?;
    let end = line("end", total)?;
    if end < start {
        return Err(ToolError::Invalid(format!(
            "invalid line range: {start}..{end}"
        )));
    }
    let end = end.min(total);
    let text = if args.get("start").is_some() || args.get("end").is_some() {
        text.replace("\r\n", "\n")
            .split('\n')
            .skip(start - 1)
            .take(end.saturating_sub(start - 1))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        text.into_owned()
    };
    let (kind, editable) = node_type(&path.rel_path);
    Ok(
        json!({"path":path.rel_path,"text":text,"total_lines":total,"start":start,"end":end,
        "hash":sha1_hex(&data.bytes),"mtime":data.mtime,"node_type":kind,"editable":editable}),
    )
}

pub(super) fn apply_patches(text: &str, patch: &Value) -> Result<String> {
    let patches = patch
        .as_array()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ToolError::Invalid("expected non-empty text patch array".into()))?;
    let mut text = text.replace("\r\n", "\n");
    for item in patches {
        let old = string_arg(item, "oldText")?.replace("\r\n", "\n");
        let new = item["newText"]
            .as_str()
            .ok_or_else(|| ToolError::Invalid("expected string for newText".into()))?;
        let at = text
            .find(&old)
            .ok_or_else(|| ToolError::Invalid("patch oldText not found".into()))?;
        text.replace_range(at..at + old.len(), &new.replace("\r\n", "\n"));
    }
    Ok(text)
}

struct Guards<'a> {
    hash: Option<&'a str>,
    revision: Option<&'a str>,
    mtime: Option<f64>,
}

impl<'a> Guards<'a> {
    fn parse(args: &'a Value) -> Result<Self> {
        let token = |k| {
            args.get(k)
                .map(|_| string_arg(args, k).map(str::trim))
                .transpose()
        };
        let mtime = args
            .get("base_mtime")
            .map(|v| {
                v.as_f64().map(|n| (n + 0.5).floor()).ok_or_else(|| {
                    ToolError::Invalid("expected finite number for base_mtime".into())
                })
            })
            .transpose()?;
        Ok(Self {
            hash: token("expected_hash")?,
            revision: token("revision")?,
            mtime,
        })
    }

    fn present(&self) -> bool {
        self.hash.is_some() || self.revision.is_some() || self.mtime.is_some()
    }

    fn check(&self, snap: Option<&Snapshot>, voice: bool, path: &str) -> Result<()> {
        if !self.present() {
            return Ok(());
        }
        if self.hash == Some("missing") && self.revision.is_none() && self.mtime.is_none() {
            return if snap.is_none() {
                Ok(())
            } else {
                Err(ToolError::Conflict(format!(
                    "target already exists: {path}"
                )))
            };
        }
        let snap =
            snap.ok_or_else(|| ToolError::Conflict(format!("target no longer exists: {path}")))?;
        if self.mtime.is_some_and(|m| m != snap.mtime as f64) {
            return Err(ToolError::Conflict(format!("mtime conflict for {path}")));
        }
        let hash = sha1_hex(&snap.bytes);
        if self.hash.is_some_and(|h| !h.eq_ignore_ascii_case(&hash)) {
            return Err(ToolError::Conflict(format!("hash conflict for {path}")));
        }
        if let Some(revision) = self.revision {
            // Clients can still hold a SHA-1 voice revision issued by the TS worker.
            // New voice revisions are the SHA-256 of the serialized document.
            let actual = if voice && revision.len() != 40 {
                sha256_hex(String::from_utf8_lossy(&snap.bytes).as_bytes())
            } else {
                hash
            };
            if !revision.eq_ignore_ascii_case(&actual) {
                return Err(ToolError::Conflict(format!("revision conflict for {path}")));
            }
        }
        Ok(())
    }
}

pub(super) fn edit_file(
    root: &Path,
    args: &Value,
    voice: bool,
    edit: impl FnOnce(&WorkspacePath, Option<&str>) -> Result<(String, Value)>,
) -> Result<Value> {
    let raw = string_arg(args, "path")?;
    let initial = resolve_safe_workspace_path(root, raw)?;
    let (kind, editable) = node_type(&initial.rel_path);
    if voice && kind != "voice" {
        return Err(ToolError::Invalid(
            "voice script path must end with .voice.json".into(),
        ));
    }
    if !editable {
        return Err(ToolError::Invalid(format!(
            "node type {kind} is not editable"
        )));
    }
    if args.get("text").is_some() == args.get("patch").is_some() {
        return Err(ToolError::Invalid(
            "provide exactly one of text and patch".into(),
        ));
    }
    if args.get("text").is_some_and(|v| !v.is_string()) {
        return Err(ToolError::Invalid("expected string for text".into()));
    }
    publish_guarded_file(root, args, voice, edit)
}

pub(super) fn publish_guarded_file(
    root: &Path,
    args: &Value,
    allow_sha256_revision: bool,
    edit: impl FnOnce(&WorkspacePath, Option<&str>) -> Result<(String, Value)>,
) -> Result<Value> {
    let _workspace = crate::project::workspace_write_lock(root)?;
    let raw = string_arg(args, "path")?;
    let initial = resolve_safe_workspace_path(root, raw)?;
    let guards = Guards::parse(args)?;
    let check = |candidate: &Path| {
        let now = resolve_safe_workspace_path(root, raw)?;
        if !same(&now.abs_path, &initial.abs_path) {
            return Err(ToolError::Conflict("target path changed".into()));
        }
        let verified = if same(candidate, &initial.real_root) {
            workspace_root(root)?
        } else {
            resolve_safe_workspace_path(&initial.real_root, candidate)?.abs_path
        };
        if !same(&verified, candidate) {
            return Err(ToolError::Conflict("publication path changed".into()));
        }
        Ok(())
    };
    with_target_lock(&initial.abs_path, || {
        check(&initial.abs_path)?;
        let current = snapshot(&initial.abs_path, MAX_JSON_DOC_BYTES)?;
        guards.check(current.as_ref(), allow_sha256_revision, &initial.rel_path)?;
        if current.is_none() && args["create_if_missing"] == false {
            return Err(ToolError::Invalid(format!(
                "file not found: {}",
                initial.rel_path
            )));
        }
        let text = current.as_ref().map(|s| String::from_utf8_lossy(&s.bytes));
        let (next, mut payload) = edit(&initial, text.as_deref())?;
        if (next.len() as u64) > MAX_JSON_DOC_BYTES {
            return Err(ToolError::Invalid(format!(
                "document exceeds {MAX_JSON_DOC_BYTES} byte limit: {}",
                initial.rel_path
            )));
        }
        let published = atomic_write(
            &initial.abs_path,
            check,
            |f| Ok(f.write_all(next.as_bytes())?),
            || {
                if guards.present() {
                    guards.check(
                        snapshot(&initial.abs_path, MAX_JSON_DOC_BYTES)?.as_ref(),
                        allow_sha256_revision,
                        &initial.rel_path,
                    )?;
                }
                Ok(())
            },
        )?;
        payload["path"] = json!(initial.rel_path);
        payload["hash"] = json!(sha1_hex(&next));
        payload["mtime"] = json!(millis(published.modified()?));
        if current.is_none() {
            payload["created"] = json!(true);
        }
        Ok(payload)
    })
}

pub fn node_write(root: &Path, args: &Value) -> Result<Value> {
    edit_file(root, args, false, |target, current| {
        let raw = match args["text"].as_str() {
            Some(text) => text.to_owned(),
            None => apply_patches(
                current.ok_or_else(|| ToolError::Invalid("cannot patch missing file".into()))?,
                &args["patch"],
            )?,
        };
        let text = match current {
            Some(previous) if previous.contains("\r\n") => {
                raw.replace("\r\n", "\n").replace('\n', "\r\n")
            }
            Some(_) => raw.replace("\r\n", "\n"),
            None => raw,
        };
        let payload = json!({"bytes":text.len(), "node_type":node_type(&target.rel_path).0});
        Ok((text, payload))
    })
}
