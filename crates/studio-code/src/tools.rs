//! Safe workspace file tools exposed through the `StudioPlugin` surface.
//!
//! Every path argument goes through [`crate::path_guard`] before any I/O happens, so
//! `..`, UNC paths, NUL bytes and symlink escapes are rejected at the boundary.

use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use os_studio_sdk::{StudioSessionCtx, ToolDef};
use serde_json::{Value, json};

use crate::diff::{DiffOptions, DiffScope};
use crate::error::{CodeError, CodeResult};
use crate::path_guard::{
    FileParent, assert_within_root, local_path, resolve_within_root, writable_path,
};
use crate::pty::{PtySpawnSpec, default_shell};
use crate::worktree::{ReleaseOutcome, WorktreeRecord};

/// Tool names in the order `list_tools` returns them.
pub const TOOL_NAMES: [&str; 7] = [
    "code_read",
    "code_edit",
    "code_write",
    "code_shell",
    "code_diff",
    "code_revert",
    "code_worktree",
];

/// Tools that mutate the workspace.
pub const WRITE_TOOLS: [&str; 5] = [
    "code_edit",
    "code_write",
    "code_shell",
    "code_revert",
    "code_worktree",
];

/// Default read cap (bytes).
pub const DEFAULT_MAX_READ_BYTES: usize = 512 * 1024;
/// Default shell timeout (seconds).
pub const DEFAULT_SHELL_TIMEOUT_SECS: u64 = 120;
/// Hard ceiling for a caller-supplied shell timeout (seconds).
pub const MAX_SHELL_TIMEOUT_SECS: u64 = 1_800;

/// The Code Studio tool definitions.
pub fn tool_defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "code_read".into(),
            description: "Read a UTF-8 text file from the assigned worktree (path guarded against traversal).".into(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative file path." },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 },
                    "max_bytes": { "type": "integer", "minimum": 1 }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            is_write: false,
            is_concurrency_safe: true,
        },
        ToolDef {
            name: "code_edit".into(),
            description: "Apply a single exact-match search/replace edit inside the assigned worktree.".into(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_string": { "type": "string", "description": "Exact text to replace (must occur exactly once unless replace_all)." },
                    "new_string": { "type": "string" },
                    "replace_all": { "type": "boolean", "default": false }
                },
                "required": ["path", "old_string", "new_string"],
                "additionalProperties": false
            }),
            is_write: true,
            is_concurrency_safe: false,
        },
        ToolDef {
            name: "code_write".into(),
            description: "Create or overwrite a file inside the assigned worktree (parent directories created on demand).".into(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" },
                    "create_parents": { "type": "boolean", "default": true }
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
            is_write: true,
            is_concurrency_safe: false,
        },
        ToolDef {
            name: "code_shell".into(),
            description: "Run one non-interactive shell command inside the assigned worktree with a hard timeout.".into(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 1800 },
                    "cwd": { "type": "string", "description": "Optional workspace-relative working directory." }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
            is_write: true,
            is_concurrency_safe: false,
        },
        ToolDef {
            name: "code_diff".into(),
            description: "Collect structured worktree diffs (numstat + unified hunks).".into(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "enum": ["all", "worktree", "branch"], "default": "all" },
                    "path": { "type": "string", "description": "Optional single-file filter." },

                    "max_files": { "type": "integer", "minimum": 0 },
                    "max_hunk_bytes": { "type": "integer", "minimum": 0 }
                },
                "additionalProperties": false
            }),
            is_write: false,
            is_concurrency_safe: true,
        },
        ToolDef {
            name: "code_revert".into(),
            description: "Restore one literal workspace file to HEAD, or remove it if untracked.".into(),
            parameters_schema: json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"],
                "additionalProperties": false
            }),
            is_write: true,
            is_concurrency_safe: false,
        },
        ToolDef {
            name: "code_worktree".into(),
            description: "Inspect, create, merge-probe or release the isolated Git worktree of this thread.".into(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["status", "prepare", "release", "merge_check", "list"],
                        "default": "status"
                    },
                    "target_branch": { "type": "string" }
                },
                "additionalProperties": false
            }),
            is_write: true,
            is_concurrency_safe: false,
        },
    ]
}

/// True when `name` is a known Code Studio tool.
pub fn is_known_tool(name: &str) -> bool {
    TOOL_NAMES.contains(&name)
}

/// True when `name` mutates the workspace.
pub fn is_write_tool(name: &str) -> bool {
    WRITE_TOOLS.contains(&name)
}

/// Reads a required string argument.
pub fn arg_str(args: &Value, key: &str) -> CodeResult<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            CodeError::InvalidArgument(format!("missing or non-string argument `{key}`"))
        })
}

/// Reads an optional string argument.
pub fn arg_str_opt(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

/// Reads an optional boolean argument.
pub fn arg_bool(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(default)
}

/// Reads an optional unsigned integer argument.
pub fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(Value::as_u64)
}

/// Lease keys for a tool call. File writes share a key across write, edit and revert.
///
/// Write tools that target a single file are serialized per relative path *inside*
/// the caller's isolated worktree, so two threads never collide on the same file.
pub fn lease_keys(tool: &str, args: &Value) -> Vec<String> {
    match tool {
        "code_edit" | "code_write" | "code_revert" => match arg_str_opt(args, "path") {
            Some(path) if !path.trim().is_empty() => {
                vec![format!("code:file:{}", normalize_rel(&path))]
            }
            _ => Vec::new(),
        },
        "code_shell" | "code_worktree" => vec!["code:worktree".into()],
        _ => Vec::new(),
    }
}

fn normalize_rel(raw: &str) -> String {
    let path = crate::path_guard::normalize_lexical(Path::new(&raw.replace('\\', "/")));
    let normalized = crate::path_guard::to_posix(&path);
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

/// Resolves the effective working directory for a session, honouring the worktree.
pub fn resolve_cwd<F>(ctx: &StudioSessionCtx, effective: F) -> PathBuf
where
    F: FnOnce(&str, &Path) -> PathBuf,
{
    let cwd = effective(&ctx.thread_id, &ctx.root_path);
    if cwd.is_dir() {
        cwd
    } else {
        ctx.root_path.clone()
    }
}

/// Resolves and validates a relative path inside `root`.
pub fn guarded_path(root: &Path, rel: &str) -> CodeResult<PathBuf> {
    assert_within_root(root, rel)
}

/// Result of `code_read`.
#[derive(Clone, Debug)]
pub struct ReadOutcome {
    /// Workspace-relative path (forward slashes).
    pub path: String,
    /// File contents (possibly sliced / truncated).
    pub content: String,
    /// Total line count of the file.
    pub total_lines: u32,
    /// First returned line (1-based).
    pub start_line: u32,
    /// Last returned line (1-based, inclusive).
    pub end_line: u32,
    /// True when `max_bytes` clipped the payload.
    pub truncated: bool,
}

impl ReadOutcome {
    /// Serializes for tool payloads.
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "content": self.content,
            "total_lines": self.total_lines,
            "start_line": self.start_line,
            "end_line": self.end_line,
            "truncated": self.truncated,
        })
    }
}

/// Reads a UTF-8 file (optionally sliced by line range and capped by bytes).
pub fn read_file(
    root: &Path,
    rel: &str,
    start: Option<u64>,
    end: Option<u64>,
    max_bytes: Option<u64>,
) -> CodeResult<ReadOutcome> {
    let (root, abs) = resolve_within_root(root, rel)?;
    let mut bytes = Vec::new();
    FileParent::new(&root, &abs, false)?
        .open(crate::path_guard::FileAccess::Read)?
        .read_to_end(&mut bytes)?;
    if bytes.contains(&0) {
        return Err(CodeError::InvalidArgument(format!(
            "refusing to read binary file as text: {rel}"
        )));
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let all: Vec<&str> = text.lines().collect();
    let total = all.len() as u32;

    let start_line = start.unwrap_or(1).max(1) as usize;
    let end_line = end.map(|e| e as usize).unwrap_or(all.len()).max(start_line);
    let start_idx = start_line.saturating_sub(1).min(all.len());
    let end_idx = end_line.min(all.len());
    let mut content = all[start_idx..end_idx].join("\n");

    let cap = max_bytes
        .map(|b| b as usize)
        .unwrap_or(DEFAULT_MAX_READ_BYTES);
    let mut truncated = false;
    if content.len() > cap {
        content = truncate_utf8(&content, cap);
        truncated = true;
    }

    Ok(ReadOutcome {
        path: rel_display(&root, &abs),
        content,
        total_lines: total,
        start_line: start_idx as u32 + 1,
        end_line: end_idx as u32,
        truncated,
    })
}

/// Result of `code_edit`.
#[derive(Clone, Debug)]
pub struct EditOutcome {
    /// Workspace-relative path.
    pub path: String,
    /// Number of replacements applied.
    pub replacements: usize,
    /// Bytes written.
    pub bytes: u64,
}

impl EditOutcome {
    /// Serializes for tool payloads.
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "replacements": self.replacements,
            "bytes": self.bytes,
        })
    }
}

/// Applies an exact-match search/replace edit.
///
/// `old_string` must occur exactly once unless `replace_all` is set; an empty
/// `old_string` is rejected so a caller can never accidentally rewrite the whole file.
pub fn edit_file(
    root: &Path,
    rel: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> CodeResult<EditOutcome> {
    if old.is_empty() {
        return Err(CodeError::InvalidArgument(
            "old_string must not be empty (use code_write for full rewrites)".into(),
        ));
    }
    let (root, abs) = writable_path(root, rel)?;
    let mut file =
        FileParent::new(&root, &abs, false)?.open(crate::path_guard::FileAccess::Edit)?;
    let mut current = String::new();
    file.read_to_string(&mut current)?;

    let occurrences = current.matches(old).count();
    if occurrences == 0 {
        return Err(CodeError::NotFound(format!(
            "old_string not found in {rel}"
        )));
    }
    if occurrences > 1 && !replace_all {
        return Err(CodeError::Conflict(format!(
            "old_string occurs {occurrences} times in {rel}; pass replace_all or add context"
        )));
    }

    let updated = if replace_all {
        current.replace(old, new)
    } else {
        current.replacen(old, new, 1)
    };
    file.rewind()?;
    file.set_len(0)?;
    file.write_all(updated.as_bytes())?;

    Ok(EditOutcome {
        path: rel_display(&root, &abs),
        replacements: if replace_all { occurrences } else { 1 },
        bytes: updated.len() as u64,
    })
}

/// Result of `code_write`.
#[derive(Clone, Debug)]
pub struct WriteOutcome {
    /// Workspace-relative path.
    pub path: String,
    /// Bytes written.
    pub bytes: u64,
    /// True when the file did not exist before.
    pub created: bool,
}

impl WriteOutcome {
    /// Serializes for tool payloads.
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "bytes": self.bytes,
            "created": self.created,
        })
    }
}

/// Creates or overwrites a file, optionally creating parent directories.
pub fn write_file(
    root: &Path,
    rel: &str,
    content: &str,
    create_parents: bool,
) -> CodeResult<WriteOutcome> {
    let (root, abs) = writable_path(root, rel)?;
    let parent = FileParent::new(&root, &abs, create_parents)?;
    let (mut file, created) = match parent.open(crate::path_guard::FileAccess::CreateNew) {
        Ok(file) => (file, true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (
            parent.open(crate::path_guard::FileAccess::WriteExisting)?,
            false,
        ),
        Err(e) => return Err(e.into()),
    };
    if !created {
        file.set_len(0)?;
    }
    file.write_all(content.as_bytes())?;
    Ok(WriteOutcome {
        path: rel_display(&root, &abs),
        bytes: content.len() as u64,
        created,
    })
}

/// Builds a shell spawn spec for `code_shell`.
pub fn shell_spec(
    cwd: &Path,
    command: &str,
    timeout_secs: Option<u64>,
) -> CodeResult<PtySpawnSpec> {
    if command.trim().is_empty() {
        return Err(CodeError::InvalidArgument(
            "command must not be empty".into(),
        ));
    }
    if command.contains('\0') {
        return Err(CodeError::InvalidArgument(
            "command contains a NUL byte".into(),
        ));
    }
    let secs = timeout_secs
        .unwrap_or(DEFAULT_SHELL_TIMEOUT_SECS)
        .clamp(1, MAX_SHELL_TIMEOUT_SECS);
    let (program, flags) = default_shell();
    let mut spec = PtySpawnSpec::new(program, local_path(cwd)?)
        .with_args(
            flags
                .into_iter()
                .chain(std::iter::once(command.to_string())),
        )
        .with_timeout(std::time::Duration::from_secs(secs));
    spec.env
        .push(("MERIDIAN_STUDIO".to_string(), "code".to_string()));
    Ok(spec)
}

/// Builds diff options from tool arguments.
pub fn diff_options(args: &Value) -> DiffOptions {
    let scope = DiffScope::parse(arg_str_opt(args, "scope").as_deref());
    let max_files = arg_u64(args, "max_files")
        .map(|v| v as usize)
        .unwrap_or(500);
    let max_hunk_bytes = arg_u64(args, "max_hunk_bytes")
        .map(|v| v as usize)
        .unwrap_or(200_000);
    DiffOptions {
        scope,
        max_hunk_bytes,
        max_files,
    }
}

/// Serializes a worktree record for `code_worktree` payloads.
pub fn worktree_json(record: &WorktreeRecord) -> Value {
    record.to_json()
}

/// Serializes a release outcome.
pub fn release_json(outcome: ReleaseOutcome) -> Value {
    json!({ "outcome": outcome.as_str() })
}

fn rel_display(root: &Path, abs: &Path) -> String {
    abs.strip_prefix(root)
        .map(crate::path_guard::to_posix)
        .unwrap_or_else(|_| crate::path_guard::to_posix(abs))
}

/// Truncates to at most `cap` bytes without splitting a UTF-8 code point.
fn truncate_utf8(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "meridian-tools-{tag}-{}-{}",
            std::process::id(),
            crate::worktree::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    #[test]
    fn tool_defs_match_classification() {
        let defs = tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, TOOL_NAMES.to_vec());
        for def in &defs {
            assert_eq!(def.parameters_schema["type"], "object");
            assert!(is_known_tool(&def.name));
            assert_eq!(def.is_write, is_write_tool(&def.name));
        }
        assert!(defs.iter().any(|d| d.is_write));
        assert!(defs.iter().any(|d| !d.is_write));
    }

    #[test]
    fn write_tool_classification() {
        assert!(is_write_tool("code_edit"));
        assert!(is_write_tool("code_write"));
        assert!(is_write_tool("code_worktree"));
        assert!(!is_write_tool("code_read"));
        assert!(!is_write_tool("code_diff"));
        assert!(!is_write_tool("nope"));
    }

    #[test]
    fn lease_keys_cover_per_file_writes_only() {
        let args = json!({ "path": "src\\a.rs" });
        assert_eq!(lease_keys("code_edit", &args), vec!["code:file:src/a.rs"]);
        assert_eq!(lease_keys("code_write", &args), vec!["code:file:src/a.rs"]);
        assert!(lease_keys("code_read", &args).is_empty());
        assert_eq!(
            lease_keys("code_shell", &json!({ "command": "ls" })),
            ["code:worktree"]
        );
        assert_eq!(
            lease_keys("code_revert", &args),
            lease_keys("code_write", &args)
        );
        assert!(lease_keys("code_edit", &json!({})).is_empty());
    }

    #[test]
    fn argument_helpers() {
        let args = json!({ "path": "a.rs", "flag": true, "n": 7 });
        assert_eq!(arg_str(&args, "path").unwrap(), "a.rs");
        assert!(arg_str(&args, "missing").is_err());
        assert_eq!(arg_str_opt(&args, "path").as_deref(), Some("a.rs"));
        assert!(arg_bool(&args, "flag", false));
        assert!(!arg_bool(&args, "absent", false));
        assert_eq!(arg_u64(&args, "n"), Some(7));
        assert_eq!(arg_u64(&args, "absent"), None);
    }

    #[test]
    fn read_write_edit_roundtrip() {
        let root = temp_root("roundtrip");
        let w = write_file(&root, "src/a.rs", "one\ntwo\nthree\n", true).unwrap();
        assert!(w.created);
        assert_eq!(w.path, "src/a.rs");

        let r = read_file(&root, "src/a.rs", None, None, None).unwrap();
        assert_eq!(r.total_lines, 3);
        assert_eq!(r.content, "one\ntwo\nthree");
        assert!(!r.truncated);

        let sliced = read_file(&root, "src/a.rs", Some(2), Some(3), None).unwrap();
        assert_eq!(sliced.content, "two\nthree");
        assert_eq!(sliced.start_line, 2);
        assert_eq!(sliced.end_line, 3);

        let e = edit_file(&root, "src/a.rs", "two", "TWO", false).unwrap();
        assert_eq!(e.replacements, 1);
        assert_eq!(
            read_file(&root, "src/a.rs", None, None, None)
                .unwrap()
                .content,
            "one\nTWO\nthree"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn edit_requires_unique_match_unless_replace_all() {
        let root = temp_root("unique");
        write_file(&root, "a.txt", "x\nx\n", true).unwrap();
        let err = edit_file(&root, "a.txt", "x", "y", false).unwrap_err();
        assert_eq!(err.kind(), "conflict");

        let ok = edit_file(&root, "a.txt", "x", "y", true).unwrap();
        assert_eq!(ok.replacements, 2);
        assert_eq!(
            read_file(&root, "a.txt", None, None, None).unwrap().content,
            "y\ny"
        );

        assert_eq!(
            edit_file(&root, "a.txt", "", "z", false)
                .unwrap_err()
                .kind(),
            "invalid_argument"
        );
        assert_eq!(
            edit_file(&root, "a.txt", "absent", "z", false)
                .unwrap_err()
                .kind(),
            "not_found"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn read_rejects_binary_and_missing_files() {
        let root = temp_root("binary");
        std::fs::write(root.join("bin.dat"), [0u8, 1, 2]).unwrap();
        assert_eq!(
            read_file(&root, "bin.dat", None, None, None)
                .unwrap_err()
                .kind(),
            "invalid_argument"
        );
        assert_eq!(
            read_file(&root, "nope.txt", None, None, None)
                .unwrap_err()
                .kind(),
            "not_found"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn write_can_refuse_missing_parents() {
        let root = temp_root("parents");
        assert_eq!(
            write_file(&root, "deep/a.txt", "x", false)
                .unwrap_err()
                .kind(),
            "not_found"
        );
        assert!(write_file(&root, "deep/a.txt", "x", true).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn all_tools_reject_path_escapes() {
        let root = temp_root("escape");
        for bad in [
            "../escape.txt",
            "a/../../escape.txt",
            "bad\0file",
            r"\\srv\share\x",
        ] {
            assert!(
                read_file(&root, bad, None, None, None).is_err(),
                "read {bad}"
            );
            assert!(write_file(&root, bad, "x", true).is_err(), "write {bad}");
            assert!(
                edit_file(&root, bad, "x", "y", false).is_err(),
                "edit {bad}"
            );
            assert!(guarded_path(&root, bad).is_err(), "guard {bad}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn read_truncates_at_max_bytes() {
        let root = temp_root("trunc");
        write_file(&root, "a.txt", "abcdefghij", true).unwrap();
        let out = read_file(&root, "a.txt", None, None, Some(3)).unwrap();
        assert_eq!(out.content, "abc");
        assert!(out.truncated);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shell_spec_validates_and_clamps() {
        let root = temp_root("shell");
        assert!(shell_spec(&root, "   ", None).is_err());
        assert!(shell_spec(&root, "ls\0", None).is_err());

        let spec = shell_spec(&root, "echo hi", Some(999_999)).unwrap();
        assert_eq!(spec.timeout.as_secs(), MAX_SHELL_TIMEOUT_SECS);
        assert!(spec.args.last().map(String::as_str) == Some("echo hi"));
        assert!(
            spec.env
                .iter()
                .any(|(k, v)| k == "MERIDIAN_STUDIO" && v == "code")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn diff_options_from_args() {
        let opts = diff_options(&json!({ "scope": "branch", "max_files": 3 }));
        assert_eq!(opts.scope, DiffScope::Branch);
        assert_eq!(opts.max_files, 3);
        let defaults = diff_options(&json!({}));
        assert_eq!(defaults.scope, DiffScope::All);
    }

    #[test]
    fn resolve_cwd_prefers_worktree_when_present() {
        let ctx = StudioSessionCtx {
            studio_id: "code".into(),
            workspace_id: "ws".into(),
            root_path: PathBuf::from("/repo"),
            thread_id: "t".into(),
            role_id: "r".into(),
            focus_json: None,
        };
        let real = temp_root("cwd");
        let picked = resolve_cwd(&ctx, |_, _| real.clone());
        assert_eq!(picked, real);
        let fallback = resolve_cwd(&ctx, |_, root| root.join("does-not-exist"));
        assert_eq!(fallback, ctx.root_path);
        let _ = std::fs::remove_dir_all(&real);
    }

    #[test]
    fn release_json_shape() {
        assert_eq!(release_json(ReleaseOutcome::Removed)["outcome"], "removed");
    }
}
