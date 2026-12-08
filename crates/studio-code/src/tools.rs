//! Safe workspace file tools exposed through the `StudioPlugin` surface.
//!
//! Every path argument goes through [`crate::path_guard`] before any I/O happens, so
//! `..`, UNC paths, NUL bytes and symlink escapes are rejected at the boundary.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use os_studio_sdk::{StudioSessionCtx, ToolDef};
use serde_json::{Value, json};

use crate::diff::{DiffOptions, DiffScope};
use crate::error::{CodeError, CodeResult};
use crate::path_guard::{
    FileParent, ReplaceTarget, acquire_target_file_lock, assert_within_root, local_path,
    resolve_within_root, writable_path,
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
/// Hard ceiling for `code_read` `max_bytes` (bytes).
pub const HARD_MAX_READ_BYTES: usize = 2 * 1024 * 1024;
/// Hard ceiling on total bytes scanned during line-range `code_read` calls.
pub const MAX_READ_SCAN_BYTES: usize = 4 * 1024 * 1024;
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
            description: "Restore one literal workspace file to its base revision (or optional base_ref), or remove it if untracked.".into(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "base_ref": {"type": "string", "description": "Optional Git ref to revert against (defaults to worktree base revision)."}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            is_write: true,
            is_concurrency_safe: false,
        },
        ToolDef {
            name: "code_worktree".into(),
            description: "Inspect, create, merge-probe, merge or release the isolated Git worktree of this thread.".into(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["status", "prepare", "release", "merge_check", "merge", "list"],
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
    pub(crate) path: String,
    /// File contents (possibly sliced / truncated).
    pub(crate) content: String,
    /// Total line count of the file.
    pub(crate) total_lines: u32,
    /// First returned line (1-based).
    pub(crate) start_line: u32,
    /// Last returned line (1-based, inclusive).
    pub(crate) end_line: u32,
    /// True when `max_bytes` clipped the payload.
    pub(crate) truncated: bool,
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
///
/// Enforces `max_bytes` (clamped at [`HARD_MAX_READ_BYTES`]) and a bounded scan budget
/// ([`MAX_READ_SCAN_BYTES`]) during streaming reads before allocating full-file buffers.
pub fn read_file(
    root: &Path,
    rel: &str,
    start: Option<u64>,
    end: Option<u64>,
    max_bytes: Option<u64>,
) -> CodeResult<ReadOutcome> {
    let cap = match max_bytes {
        Some(0) => {
            return Err(CodeError::InvalidArgument(
                "max_bytes must be at least 1".into(),
            ));
        }
        Some(b) => usize::try_from(b)
            .unwrap_or(usize::MAX)
            .min(HARD_MAX_READ_BYTES),
        None => DEFAULT_MAX_READ_BYTES,
    };

    let (root, abs) = resolve_within_root(root, rel)?;
    let file = FileParent::new(&root, &abs, false)?.open(crate::path_guard::FileAccess::Read)?;

    let start_line = match start {
        Some(0) | None => 1usize,
        Some(s) => usize::try_from(s).unwrap_or(usize::MAX),
    };
    let end_line_opt = end.map(|e| usize::try_from(e).unwrap_or(usize::MAX).max(start_line));

    if start_line == 1 && end_line_opt.is_none() {
        let take_limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
        let mut reader = BufReader::new(file).take(take_limit);
        let mut bytes = Vec::with_capacity(cap.min(64 * 1024));
        reader.read_to_end(&mut bytes)?;
        if bytes.contains(&0) {
            return Err(CodeError::InvalidArgument(format!(
                "refusing to read binary file as text: {rel}"
            )));
        }
        let truncated = bytes.len() > cap;
        if truncated {
            bytes.truncate(cap);
        }
        let text = decode_utf8_bounded(&bytes, truncated);
        let all: Vec<&str> = text.lines().collect();
        let total = u32::try_from(all.len()).unwrap_or(u32::MAX);
        let mut content = all.join("\n");
        if content.len() > cap {
            content = truncate_utf8(&content, cap);
        }
        return Ok(ReadOutcome {
            path: rel_display(&root, &abs),
            content,
            total_lines: total,
            start_line: 1,
            end_line: total,
            truncated,
        });
    }

    let mut reader = BufReader::new(file);
    let mut selected = Vec::with_capacity(cap.min(64 * 1024));
    let mut truncated = false;
    let mut total_lines = 0usize;
    let mut current_line = 0usize;
    let mut line_has_bytes = false;
    let mut first_selected = true;
    let mut last_selected_line = 0usize;
    let mut total_scanned = 0usize;
    let scan_budget = MAX_READ_SCAN_BYTES;

    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            if line_has_bytes {
                total_lines = total_lines.saturating_add(1);
            }
            break;
        }
        if buf.contains(&0) {
            return Err(CodeError::InvalidArgument(format!(
                "refusing to read binary file as text: {rel}"
            )));
        }

        let newline_pos = buf.iter().position(|&b| b == b'\n');
        let consume_len = newline_pos.map_or(buf.len(), |idx| idx + 1);
        total_scanned = total_scanned.saturating_add(consume_len);

        let chunk = &buf[..consume_len];
        let ended_line = newline_pos.is_some();
        let content_chunk = if ended_line {
            let trimmed = chunk.strip_suffix(b"\n").unwrap_or(chunk);
            trimmed.strip_suffix(b"\r").unwrap_or(trimmed)
        } else {
            chunk
        };

        if !line_has_bytes {
            current_line = current_line.saturating_add(1);
        }

        let in_range =
            current_line >= start_line && end_line_opt.is_none_or(|end| current_line <= end);
        if in_range && !truncated {
            if !line_has_bytes {
                if !first_selected {
                    if selected.len() < cap {
                        selected.push(b'\n');
                    } else {
                        truncated = true;
                    }
                }
                first_selected = false;
                last_selected_line = current_line;
            }
            if !truncated && !content_chunk.is_empty() {
                let remaining = cap.saturating_sub(selected.len());
                if content_chunk.len() > remaining {
                    selected.extend_from_slice(&content_chunk[..remaining]);
                    truncated = true;
                } else {
                    selected.extend_from_slice(content_chunk);
                }
            }
        }

        line_has_bytes = !ended_line;
        if ended_line {
            total_lines = total_lines.saturating_add(1);
        }
        reader.consume(consume_len);

        if total_scanned >= scan_budget {
            if current_line < start_line {
                return Err(CodeError::InvalidArgument(format!(
                    "code_read scan budget ({scan_budget} bytes) exceeded before reaching start_line {start_line} in {rel}"
                )));
            }
            if end_line_opt.is_none_or(|end| current_line < end) {
                truncated = true;
            }
            break;
        }
        if (truncated || end_line_opt.is_some_and(|end| current_line >= end && ended_line))
            && total_scanned >= DEFAULT_MAX_READ_BYTES
        {
            break;
        }
    }

    let content = decode_utf8_bounded(&selected, truncated);
    let total_u32 = u32::try_from(total_lines).unwrap_or(u32::MAX);
    let start_idx = start_line.saturating_sub(1).min(total_lines);
    let end_idx = if last_selected_line > 0 {
        last_selected_line.min(total_lines)
    } else {
        end_line_opt.unwrap_or(total_lines).min(total_lines)
    };

    Ok(ReadOutcome {
        path: rel_display(&root, &abs),
        content,
        total_lines: total_u32,
        start_line: u32::try_from(start_idx.saturating_add(1)).unwrap_or(u32::MAX),
        end_line: u32::try_from(end_idx).unwrap_or(u32::MAX),
        truncated,
    })
}

fn decode_utf8_bounded(bytes: &[u8], truncated: bool) -> String {
    if !truncated {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut end = bytes.len();
    // Avoid emitting U+FFFD if `cap` split a trailing multi-byte UTF-8 sequence.
    let min_start = end.saturating_sub(3);
    while end > min_start {
        if std::str::from_utf8(&bytes[min_start..end]).is_ok() {
            break;
        }
        end -= 1;
    }
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Result of `code_edit`.
#[derive(Clone, Debug)]
pub struct EditOutcome {
    /// Workspace-relative path.
    pub(crate) path: String,
    /// Number of replacements applied.
    pub(crate) replacements: usize,
    /// Bytes written.
    pub(crate) bytes: u64,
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
    edit_file_in_locks_dir(
        &os_core::locks::default_locks_dir(),
        root,
        rel,
        old,
        new,
        replace_all,
    )
}

/// Applies an exact-match search/replace edit guarded by a cross-process
/// [`os_core::locks::HostFileLock`] inside `locks_dir`.
pub fn edit_file_in_locks_dir(
    locks_dir: &Path,
    root: &Path,
    rel: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> CodeResult<EditOutcome> {
    edit_file_with_hooks_in(
        locks_dir,
        root,
        rel,
        old,
        new,
        replace_all,
        |file, bytes| file.write_all(bytes),
        || {},
    )
}

#[cfg(test)]
pub(crate) fn edit_file_with_hooks<W, H>(
    root: &Path,
    rel: &str,
    old: &str,
    new: &str,
    replace_all: bool,
    write_fn: W,
    pre_commit_hook: H,
) -> CodeResult<EditOutcome>
where
    W: FnOnce(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
    H: FnOnce(),
{
    edit_file_with_hooks_in(
        &os_core::locks::default_locks_dir(),
        root,
        rel,
        old,
        new,
        replace_all,
        write_fn,
        pre_commit_hook,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal test hook wrapper adding explicit locks_dir"
)]
pub(crate) fn edit_file_with_hooks_in<W, H>(
    locks_dir: &Path,
    root: &Path,
    rel: &str,
    old: &str,
    new: &str,
    replace_all: bool,
    write_fn: W,
    pre_commit_hook: H,
) -> CodeResult<EditOutcome>
where
    W: FnOnce(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
    H: FnOnce(),
{
    if old.is_empty() {
        return Err(CodeError::InvalidArgument(
            "old_string must not be empty (use code_write for full rewrites)".into(),
        ));
    }
    let (root, abs) = writable_path(root, rel)?;
    let _file_lock = acquire_target_file_lock(locks_dir, &abs)?;
    let parent = FileParent::new(&root, &abs, false)?;
    let (mut file, expected_rev) =
        parent.open_with_revision(crate::path_guard::FileAccess::Edit)?;
    let mut current = String::new();
    file.read_to_string(&mut current)?;
    // Close the target handle before staging/renaming so Windows never blocks replacement.
    drop(file);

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
    parent.atomic_write_with(
        ReplaceTarget::Existing {
            revision: expected_rev,
            expected_bytes: Some(current.as_bytes()),
        },
        |tmp| write_fn(tmp, updated.as_bytes()),
        pre_commit_hook,
    )?;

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
    pub(crate) path: String,
    /// Bytes written.
    pub(crate) bytes: u64,
    /// True when the file did not exist before.
    pub(crate) created: bool,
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
    write_file_in_locks_dir(
        &os_core::locks::default_locks_dir(),
        root,
        rel,
        content,
        create_parents,
    )
}

/// Creates or overwrites a file guarded by a cross-process
/// [`os_core::locks::HostFileLock`] inside `locks_dir`.
pub fn write_file_in_locks_dir(
    locks_dir: &Path,
    root: &Path,
    rel: &str,
    content: &str,
    create_parents: bool,
) -> CodeResult<WriteOutcome> {
    write_file_with_hooks_in(
        locks_dir,
        root,
        rel,
        content,
        create_parents,
        |file, bytes| file.write_all(bytes),
        || {},
    )
}

#[cfg(test)]
pub(crate) fn write_file_with_hooks<W, H>(
    root: &Path,
    rel: &str,
    content: &str,
    create_parents: bool,
    write_fn: W,
    pre_commit_hook: H,
) -> CodeResult<WriteOutcome>
where
    W: FnOnce(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
    H: FnOnce(),
{
    write_file_with_hooks_in(
        &os_core::locks::default_locks_dir(),
        root,
        rel,
        content,
        create_parents,
        write_fn,
        pre_commit_hook,
    )
}

pub(crate) fn write_file_with_hooks_in<W, H>(
    locks_dir: &Path,
    root: &Path,
    rel: &str,
    content: &str,
    create_parents: bool,
    write_fn: W,
    pre_commit_hook: H,
) -> CodeResult<WriteOutcome>
where
    W: FnOnce(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
    H: FnOnce(),
{
    let (root, abs) = writable_path(root, rel)?;
    let initial_lock = acquire_target_file_lock(locks_dir, &abs)?;
    let parent = FileParent::new(&root, &abs, create_parents)?;
    let post_parent_lock = {
        let leaf_lock_path = os_core::locks::lock_path_for_target(locks_dir, &abs)
            .map_err(|e| CodeError::PathViolation(e.to_string()))?;
        if leaf_lock_path != initial_lock.lock_path() {
            Some(acquire_target_file_lock(locks_dir, &abs)?)
        } else {
            None
        }
    };
    let _locks = (initial_lock, post_parent_lock);
    let (target, created) = match parent.inspect_existing() {
        Ok((file, revision)) => {
            drop(file);
            (
                ReplaceTarget::Existing {
                    revision,
                    expected_bytes: None,
                },
                false,
            )
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (ReplaceTarget::CreateNew, true),
        Err(e) => return Err(e.into()),
    };
    parent.atomic_write_with(
        target,
        |tmp| write_fn(tmp, content.as_bytes()),
        pre_commit_hook,
    )?;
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
        .map(|v| usize::try_from(v).unwrap_or(usize::MAX))
        .unwrap_or(500);
    let max_hunk_bytes = arg_u64(args, "max_hunk_bytes")
        .map(|v| usize::try_from(v).unwrap_or(usize::MAX))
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
mod tests;
