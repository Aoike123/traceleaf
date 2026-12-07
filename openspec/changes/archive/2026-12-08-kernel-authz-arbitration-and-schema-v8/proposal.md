# Proposal

## Why

Meridian requires strict kernel-side authorization binding between persisted employees, role allowlists, and runtime tool execution; single-source config arbitration so `Pinned` pool overrides, `QuotaGuard` fallback/recovery chains (`S -> B -> S`), initial thread creation overrides, and `ComboHub` deletion invalidations behave deterministically across SQLite, runtime cache, and IPC; schema support (`0008`) for dispatch leases and cleanup job queues; read-only workspace overlap preflight before database mutation; explicit preservation of unknown LLM protocol identifiers; and unified architecture/contract documentation across 8 migrations, 8 built-in media drivers, 69 IPC commands, 4 events, and 14 workspace crates.

## What Changes

- **Schema Migration `0008`**: Add `0008_dispatch_lease_and_cleanup_jobs.sql` extending `job_dispatch_ledger` (`owner_lease_id`, `lease_expires_at_ms`, `ambiguous_ever`, `request_fingerprint`, `upstream_unbilled_proof`, `resolution_proof_json`), backfilling `ambiguous_ever`, recreating `os_pool_resolve_dispatch_ambiguity`, and creating the `cleanup_jobs` table.
- **Employee Identity & Fail-Closed Tool Authorization**: Derive and verify `threads.role_id` from the persisted `employees` row during `create_thread` and `resolve_delegation_sync`; eliminate allow-all fallbacks across `Turn::allowed`, `ScopedMcpGate`, and `MeridianApp::studio_call_tool` (never trusting plugin `list_tools()` metadata when a `(studio_id, role_id)` allowlist entry is absent); enforce employee role-change propagation (`Conflict` when running/blocked, atomic `threads.role_id` + `track_json` + cache sync when idle).
- **Strict `(studio_id, workspace_id, employee_id)` Thread Scoping**: Scope backend config resolution and frontend thread selection strictly by `(studio_id, workspace_id, employee_id)`, restricting legacy unowned (`employee_id IS NULL`) auto-claim/fallback strictly to unique `(studio_id, workspace_id, role_id)` matches (`COUNT(*) == 1`).
- **Kernel Single Arbitration & Concurrency**:
  - Move `UsagePriority` into `os-core` and re-export from `os-runtime` and `os-app::dto`.
  - Extend `CreateThreadSpec` with optional `combo_hub_id`, `usage_priority`, `usage_priority_explicit`, and `pinned_pool_id` forwarded end-to-end from Web -> Tauri -> `os-app` -> `os-runtime` and persisted atomically.
  - **BREAKING (optional trailing parameter)**: Extend `switch_track` with trailing `unpin_pool: Option<bool>` (`unpinPool?: boolean` on TS bridge), rejecting `Pinned` pool conflicts with `Conflict` unless `unpin_pool == Some(true)` atomically clears the pin and updates `track_json`.
  - Keep full authorized `[S, B, ...]` pool chains persisted in `threads.track_json` and `ExecutionTrack::Adaptive`, deferring `QuotaGuard` cooldown filtering exclusively to per-turn dispatch time for automatic `S -> B -> S` restoration.
  - Preserve existing `threads.track_json` when 3-arg `switch_thread_combo_hub` selects a hub with `primary_track: None`.
  - Return affected `thread_id`s from `delete_custom_combo_hub` and invalidate runtime cached config for degraded threads; synchronize `send_turn` admission and config mutations under shared per-thread locks; unify `upsert_employee` + `clear_config_notice` + readback in one SQLite write transaction.
- **Read-Only Workspace Overlap Preflight**: Validate `data_dir`/`worktree_root` and inspect existing SQLite databases with read-only flags (`SQLITE_OPEN_READ_ONLY`) before `OsDb::open` creates directories, opens WAL, or runs migrations.
- **Protocol & Media Job Status Convergence**: Add `MediaJobStatus` with `'resolved'` in Web contracts (`apps/web/src/contracts/os.ts`); introduce `LlmProtocol::Unknown(String)` in `os-pool` / `os-app` / `os-runtime` so unknown protocols are preserved in storage and explicitly rejected at probe/dispatch time; converge `registerBuiltinStudios.tsx`, `AddServiceDrawer.tsx`, and `endpoints/parse.rs` onto host descriptors.
- **Module Split & Documentation Convergence**: Split `crates/os-app/src/config_resolver.rs` into `< 500`-line submodules under `crates/os-app/src/config_resolver/{mod,cascade,effort,routes,tests}.rs` and synchronize constitution, architecture, README, and IPC docs.

## Capabilities

### New Capabilities
- `runtime-dispatch-and-authz`: Fail-closed role tool authorization, atomic employee-role binding and role-change propagation, read-only database overlap preflight, dispatch lease & cleanup job schema (`0008`), and strict unknown protocol preservation with explicit dispatch/probe rejection.

### Modified Capabilities
- `adaptive-track-resolution`: Persist full authorized adaptive pool chains while filtering cooled-down pools at per-turn dispatch (`S -> B -> S`), enforce `Pinned` conflict handling with optional `unpin_pool` on `switch_track`, preserve existing track on `primary_track: None` hub switches, synchronize per-thread locks across `send_turn` and config mutations, and invalidate runtime cache on `ComboHub` deletion.
- `thread-employee-scoping-and-notices`: Require strict `(studio_id, workspace_id, employee_id)` triplet scoping across backend and frontend, restricting legacy unowned auto-claim/fallback to unique (`COUNT(*) == 1`) `(studio_id, workspace_id, role_id)` matches, and validating active thread shortcuts against workspace/employee/worktree scope.
- `frontend-bridge-v2-parity`: Forward `CreateThreadSpec` override fields (`combo_hub_id`, `usage_priority`, `usage_priority_explicit`, `pinned_pool_id`), extend `switchTrack` with optional `unpinPool`, add `'resolved'` to `MediaJobStatus`, and preserve unknown `LlmProtocol` string values cleanly.
- `extensible-studio-registry`: Drive studio registration UI metadata and endpoint parser/drawer metadata from host-provided descriptors without closed capability or driver lists.

## Impact

- Affected crates: `os-core`, `os-db`, `os-pool`, `os-runtime`, `os-app`, `apps/desktop/src-tauri`.
- Affected frontend & docs: `apps/web/src/{contracts,lib/bridge,lib,app,shell,stages}`, `.specify/memory/constitution.md`, `README.md`, `docs/{README,architecture,design/architecture-overview,specs/CONSTITUTION,specs/IPC_CONTRACT}.md`.
