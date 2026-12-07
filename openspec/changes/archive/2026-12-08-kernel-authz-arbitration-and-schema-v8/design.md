# Design

## Overview

This design establishes kernel-side single-source-of-truth arbitration across identity authorization, config cascade resolution, runtime execution gating, schema migration `0008`, read-only preflight checks, unknown protocol handling, and modular code organization.

## Architecture Decisions

1. **Identity & Fail-Closed Authorization**:
   - `create_thread` checks persisted `employees` inside an atomic DB transaction when `employee_id` is supplied, validates studio and workspace binding, rejects mismatched non-empty `spec.role_id`, and derives `spec.role_id` from `employees.role_id`.
   - `Turn::allowed`, `ScopedMcpGate`, and `MeridianApp::studio_call_tool` fail closed whenever `(studio_id, role_id)` is missing from `role_tools` or a tool name is absent from that set, never falling back to plugin `studio.list_tools()` metadata.
   - `upsert_employee` rejects `role_id` mutations with `AppError::Conflict` if any non-archived thread for the employee is `running` or `blocked`, and otherwise atomically updates `threads.role_id`, `track_json`, and runtime cached thread state in SQLite + `AgentRuntime`.
   - `AppDelegationResolver::resolve_delegation_sync` validates `(studio_id, workspace_id, employee_id, role_id)` consistently against persisted workspace and employee state.

2. **Single-Source Track & Quota Arbitration**:
   - `UsagePriority` moves to `crates/os-core/src/lib.rs` (re-exported by `os-runtime` and `os-app::dto`) so `CreateThreadSpec` carries optional `combo_hub_id`, `usage_priority`, `usage_priority_explicit`, and `pinned_pool_id` without violating crate DAG layering.
   - `config_resolver` splits cleanly into `mod.rs`, `effort.rs`, `routes.rs`, `cascade.rs`, and `tests.rs` (each under 500 lines) with a single deduplicated `resolve_route_core` engine.
   - `config_resolver` persists the full `[S, B, ...]` authorized fallback chain in `ExecutionTrack::Adaptive`, leaving `QuotaGuard` cooldown filtering exclusively to per-turn dispatch (`os-pool` / `os-runtime`) so `S -> B -> S` auto-restores cleanly once cooldown expires.
   - `switch_track` adds `unpin_pool: Option<bool>` (`Conflict` when pinned pool conflicts unless `unpin_pool == Some(true)`), `switch_thread_combo_hub` preserves existing `track_json` when `primary_track: None` without explicit priority/pin override, `delete_combo_hub` invalidates affected runtime thread caches, and `send_turn` shares `thread_config_locks` with config mutations.

3. **Schema `0008` & Read-Only Preflight**:
   - `0008_dispatch_lease_and_cleanup_jobs.sql` adds dispatch lease and proof columns to `job_dispatch_ledger`, recreates `os_pool_resolve_dispatch_ambiguity`, and adds `cleanup_jobs`.
   - `MeridianApp::open_at` validates `data_dir`/`worktree_root` and runs read-only overlap inspection on preexisting SQLite files (`SQLITE_OPEN_READ_ONLY`) prior to `OsDb::open`.

4. **Protocol Preservation & Descriptor Metadata**:
   - `LlmProtocol::Unknown(String)` preserves unknown stored protocol strings across `os-pool` codecs and `endpoints/parse.rs` and rejects explicitly at probe and dispatch time.
   - `MediaJobStatus` adds `'resolved'` in `apps/web/src/contracts/os.ts` and `registerBuiltinStudios.tsx` / `AddServiceDrawer.tsx` consume host-supplied descriptor metadata.
