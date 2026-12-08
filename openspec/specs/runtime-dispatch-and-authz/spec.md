# runtime-dispatch-and-authz Specification

## Purpose

Enforces atomic employee identity validation, fail-closed role tool authorization, read-only workspace overlap preflight before database mutation, migration `0008` dispatch leases and cleanup ledger, and explicit unknown protocol handling.

## Requirements

### Requirement: Atomic Employee Identity and Fail-Closed Role Tool Authorization
`create_thread` and `resolve_delegation_sync` SHALL derive and validate `(studio_id, workspace_id, employee_id, role_id)` against persisted `employees` rows. `Turn::allowed`, `ScopedMcpGate`, and `MeridianApp::studio_call_tool` SHALL fail closed whenever `(studio_id, role_id)` is missing from host `role_tools` without consulting `studio.list_tools()`. `upsert_employee` role changes SHALL return `Conflict` on active threads or atomically update idle threads and runtime cache.

#### Scenario: Missing role allowlist fails closed regardless of plugin metadata
- **WHEN** a tool call is attempted under a `(studio_id, role_id)` pair missing from the host `role_tools` registry
- **THEN** `Turn::allowed`, `ScopedMcpGate`, and `MeridianApp::studio_call_tool` reject the call before invoking the plugin even if `studio.list_tools()` marks the tool read-only or advertises custom tools

#### Scenario: Employee role change rejects active turns and updates idle threads
- **WHEN** `upsert_employee` changes `role_id` while the employee has a `running` or `blocked` non-archived thread
- **THEN** the kernel returns `Conflict`, whereas if all non-archived threads for that employee are `idle`, it updates `threads.role_id`, `threads.track_json`, and cached runtime state atomically

### Requirement: Read-Only Workspace Overlap Preflight
Before `OsDb::open` creates directories, opens WAL journals, or executes migrations, `MeridianApp::open_at` SHALL validate `data_dir` and `worktree_root` containment rules and inspect any preexisting SQLite database using read-only flags (`SQLITE_OPEN_READ_ONLY`) to reject overlapping `workspaces` or endpoints before mutating disk state.

#### Scenario: Overlapping workspace detected without creating WAL or running migrations
- **WHEN** `MeridianApp::open_at` opens an existing SQLite database whose persisted `workspaces` conflict with `data_dir` or `worktree_root`
- **THEN** preflight fails with a conflict or invalid-argument error before creating new directories, WAL files, or applying pending migrations

### Requirement: Dispatch Lease and Cleanup Queue Schema Migration 0008
Migration `0008_dispatch_lease_and_cleanup_jobs.sql` SHALL extend `job_dispatch_ledger` with dispatch lease, ambiguity history, fingerprint, and resolution proof columns, backfill `ambiguous_ever = 1` for `'ambiguous'` and `'resolved'` rows, recreate `os_pool_resolve_dispatch_ambiguity`, and create the `cleanup_jobs` table.

#### Scenario: Upgrading from 0007 applies 0008 idempotently
- **WHEN** a database at migration `0007` with preexisting `'ambiguous'` ledger rows is opened
- **THEN** migration `0008` runs cleanly, sets `ambiguous_ever = 1` on preexisting `'ambiguous'` and `'resolved'` rows, and creates `cleanup_jobs`

### Requirement: Unknown Protocol Preservation and Explicit Rejection
`LlmProtocol` SHALL represent unknown persisted protocol strings via `LlmProtocol::Unknown(String)` during codec and endpoint parsing without silently coercing them to `openai_completions`, and SHALL fail explicitly at probe or dispatch time.

#### Scenario: Persisted unknown protocol round-trips and fails cleanly at dispatch
- **WHEN** a `pool_endpoints` row stores `"custom_wire_v2"`
- **THEN** storage codec and config loading preserve `LlmProtocol::Unknown("custom_wire_v2")` while probing or runtime dispatch rejects it with an explicit unsupported-protocol error

### Requirement: Scoped MCP In-Flight Idempotency, Fenced Leases, Compiled Validation, and Bounded Shutdown
`ScopedMcpGate` and `mcp_http` SHALL coalesce concurrent `(session, call_id, param_digest)` calls under the admission lock, serialize overlapping normalized write resources within the same session, and release the gate mutex around `verify_edits` with generation verification on commit. Active write leases (`native_loop`, `scoped_mcp`, `os-app/leases`) SHALL propagate lease-loss cancellation into the running writer task, fence stale commits via monotonic `lease_generation` (migration `0012`), await active writer exit before lease takeover, roll back cancelled oneshot handoffs via RAII guards, and queue failed release deletions for generational retry cleanup. `"agy"` drivers SHALL reject `HostAuth` and enforce `IsolatedHome`. All tool execution entrypoints (Native READ/WRITE, Scoped MCP, and IPC `studio_call_tool`) SHALL enforce the same `CompiledToolSchema` validator rejecting unsupported regex escapes, and shutdown (`desktop`, `os-app`, `os-runtime`, `os-studio-sdk`, `os-core/process`) SHALL enforce a single bounded remaining deadline while preserving structured `ErrorCategory` and `#[source]` across `os-runtime` -> `os-app`.

#### Scenario: Dual-connection identical call_id coalesces to one studio entry
- **WHEN** two concurrent MCP HTTP connections submit `tools/call` with the same `session`, `call_id`, and canonicalized arguments while the first call is paused inside `studio.call_tool`
- **THEN** the second connection waits for the in-flight outcome without re-entering `studio.call_tool`, whereas a mismatched argument payload for the same `call_id` is rejected immediately

#### Scenario: Lease loss fences writer and delays takeover until writer exit
- **WHEN** a write tool loses its heartbeat or lease ownership in SQLite while executing
- **THEN** the supervisor cancels the active writer, rejects stale `lease_generation` commits, and blocks concurrent lease takeover until the exiting writer finishes
