# Design

## Context

See `proposal.md` for motivation and scope. Existing migrations `0001`–`0005` are immutable; all schema changes must land in `0006_extensible_studios_and_integrity.sql` with `PRAGMA foreign_keys = ON`. The 14-crate DAG (`crates/os-*` never depending on `os-app` or `studio-*`) and 69-command Tauri IPC count must remain invariant.

## Goals / Non-Goals

**Goals:**
- Make Rust `config_resolver` the single canonical authority for 5-layer config arbitration (`EFFORT_LADDER`, `Pinned` strictness, `workflows` binding lookup, `usage_priority_explicit` inheritance, read-only dominance) with a shared `golden_config_vectors.json` fixture.
- Guarantee per-hub isolation when multiple hubs share a primary pool in `QuotaGuardRegistry` and fail-closed `accounts.circuit_broken` checks at `ManagedPoolRouter` admission.
- Make `switch_thread_combo_hub` atomic (single per-thread lock + single SQLite `write_transaction` + `AgentRuntime::sync_cached_track`).
- Enable open 3rd+ studio registration and media driver extensibility across SQLite `0006`, `os-studio-sdk`, `studio-video-drivers`, `os-app`, and `BootstrapState` without adding a 70th IPC.
- Eliminate synthetic `'ceo'` inbox threads by making `attention_queue.thread_id` nullable and persisting deleted-hub notices in `config_notices`.

**Non-Goals:**
- Modifying `crates/studio-video/**` or `apps/web/**` in Wave A-1 (`apps/web/**` alignment and `openspec-sync-specs` / archive execute in Wave A-2; `studio-video/**` executes in parallel Wave B-1).
- Adding new Tauri IPC commands beyond the existing 69.

## Decisions

1. **Table Rebuilds in `0006` under `PRAGMA foreign_keys = ON`**:
   - Rebuild `employees` *before* adding `threads.employee_id` FK because no `0001`–`0005` table references `employees(id)`.
   - Rebuild `attention_queue` with nullable `thread_id`, migrating `'os-pool:media-inbox:%'` `'ceo'` alerts to `thread_id = NULL`, then delete synthetic `'ceo'` inbox threads, and recreate indexes + all 3 triggers *after* migration so bulk inserts do not flood `attention_outbox`.
2. **Additive `StudioPlugin::capabilities` Trait Method**:
   - Keep `StudioManifest` fields unchanged so all existing `StudioManifest` struct literals remain untouched; expose `StudioCapabilities` via a defaulted `StudioPlugin::capabilities(&self)` trait method and project `StudioDescriptor` onto `BootstrapState`.
3. **Pure Config Resolution Core + Golden Vectors**:
   - Extract pure `resolve_config_from_inputs` in `crates/os-app/src/config_resolver.rs` used by both runtime (`resolve_delegation_plan`, `resolve_thread_effective_track`) and `golden_config_vectors.json` tests so Rust and Web share deterministic behavior without divergence.
4. **Per-Primary `QuotaGuard` & In-Chain Reordering**:
   - `expand_pool_chain_at` strictly partitions/reorders members of the caller's `pool_chain` based on `guard.is_exhausted_at(now_ms)` and never injects `guard.fallback_pool_id()` from another hub.
5. **Nullable `AttentionItem.thread_id` + `config_notices`**:
   - Threadless media alerts insert `thread_id = NULL` directly in `os-pool/src/pool_db/ambiguities.rs`.
   - `delete_custom_combo_hub` records affected `threads` and `employees` in `config_notices` before `DELETE` so FK `ON DELETE SET NULL` never loses `missing_combo_hub` context.

## Risks / Trade-offs

- [Breaking struct change on `AttentionItem.thread_id`] -> All Rust crates (`os-db`, `os-governance`, `os-app`, `studio-code`, `apps/desktop`) are updated in Wave A-1; TypeScript contracts follow in Wave A-2.
- [Adding `studio-video-drivers` dependency to `os-app`] -> Preserves the unidirectional DAG (`os-app` already sits above `studio-video` and `studio-video-bridge`, and `os-*` sub-crates remain untouched).

## Migration Plan

Migration `0006_extensible_studios_and_integrity.sql` executes idempotently on open inside `OsDb::migrate_idempotent()` with `PRAGMA foreign_keys = ON`, cleanly upgrading `0005` databases and fresh in-memory databases alike.
