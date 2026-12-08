use os_studio_sdk::ToolDef;
use serde_json::json;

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
