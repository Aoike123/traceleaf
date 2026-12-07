# Tasks

## 1. Migration `0006` and `os-db` Schema Contracts

- [x] 1.1 Create `crates/os-db/migrations/0006_extensible_studios_and_integrity.sql` and register version 6 in `crates/os-db/src/lib.rs` (rebuild `employees` relaxing `view_kind` `CHECK`, add `threads.employee_id` + `idx_threads_employee` + unique-match backfill + `threads.usage_priority_explicit`, rebuild `attention_queue` with nullable `thread_id` + purge `'os-pool:media-inbox:%'` `'ceo'` rows + recreate indexes/triggers after migration, create `config_notices`), and verify `cargo test -p os-db` passes including upgrade from `0005` and `PRAGMA foreign_key_check`.
- [x] 1.2 Update `os_db::Thread`, `os_db::AttentionItem`, `fork_thread`, `delete_custom_combo_hub`, and `delete_employee` in `crates/os-db/src/{records,threads,org}.rs` to persist `employee_id`, `usage_priority_explicit`, nullable `thread_id`, and `config_notices`, and verify `os-db` CRUD and notice persistence tests pass.

## 2. Nullable `AttentionItem.thread_id`, `ceo` Purge, and Pool Safety (`A-P0-02`, `A-P1-05`)

- [x] 2.1 Update `AttentionItem.thread_id` to `Option<String>` across `os-governance`, `studio-code`, `os-app`, and `apps/desktop/src-tauri`; replace `"ceo"` approval actor literals with `"human_reviewer"` and accept `{ verified, outcome }` and `{ approved, decision }` in `resolve_attention_and_apply`; verify `cargo test -p os-governance -p studio-code` passes.
- [x] 2.2 Update `crates/os-pool/src/pool_db/ambiguities.rs` to insert threadless `ambiguous_alert` rows with `thread_id = NULL` without synthesizing `'os-pool:media-inbox:%'` `'ceo'` threads, and verify `os-pool` ambiguity tests pass.
- [x] 2.3 Update `QuotaGuardRegistry` and `expand_pool_chain_at` in `crates/os-pool/src/{quota.rs,router/selection.rs}` so exhaustion is tracked per `primary_pool_id` and chain expansion reorders/filters strictly within `pool_chain`; enforce fail-closed `accounts.circuit_broken` checks in `acquire_inner` and `resolve_adaptive_candidate_at` (propagating DB errors); verify concurrent dual-hub isolation, reset recovery, and fixed-CLI `circuit_broken` / DB-error fail-closed tests pass.

## 3. Extensible Studios & Media Drivers (`A-P1-04`)

- [x] 3.1 Add `StudioCapabilities`, `StudioDescriptor`, defaulted `StudioPlugin::capabilities`, and `StudioRegistry::descriptors` in `crates/os-studio-sdk/src/lib.rs` (forwarding in `OrchestratedStudioPlugin`), and verify `cargo test -p os-studio-sdk` passes without breaking existing `StudioManifest` literals.
- [x] 3.2 Refactor `MediaDriverRegistry` in `crates/studio-video-drivers/src/drivers/mod.rs` to support `Vec<Arc<dyn MediaDriver>>` and dynamic `register`, and verify `cargo test -p studio-video-drivers` passes with a 9th custom driver registration test.
- [x] 3.3 Replace closed `EmployeeViewKind` enum with validated transparent studio ID string in `crates/os-app/src/{dto.rs,org_service.rs}` and expose `studio_descriptors`, `media_driver_descriptors`, and `cli_presets` on `BootstrapState`, verifying end-to-end 3rd studio (`id = "research"`) registration, employee persistence across DB reopen, method creation, and dispatch.

## 4. Canonical Config Resolution, `workflows`, Atomic Hub Switch & `employee_id` (`A-P0-01`, `A-P1-01`, `A-P1-02`, `A-P1-03`, `A-P1-05`)

- [x] 4.1 Remove `"ceo"` from `DelegationPolicy::default().enabled_roles` (`crates/os-runtime/src/delegation/mod.rs`), add `employee_id: Option<String>` to `CreateThreadSpec` / `DelegationResolveReq` / `DelegationTarget` and `AgentRuntime::sync_cached_track` (`crates/os-runtime/src/{lib.rs,runtime/mod.rs,runtime/persistence.rs,runtime/thread_cache.rs,delegation/dispatch.rs}`), and update `qa_gate.rs` labels; verify `cargo test -p os-runtime -p os-scheduler` passes.
- [x] 4.2 Fix `find_project_method_id` to query `workflows` with error propagation, implement `resolve_thread_effective_track` and `find_employee_for_request` (`employee_id` -> `(role_id, workspace_id)` -> global `workspace_id IS NULL`), enforce `Pinned(A)` strict pool locking and `config_notices` `missing_combo_hub` resolution in `crates/os-app/src/config_resolver.rs`, and export + validate `crates/os-app/tests/golden_config_vectors.json` (12+ cases).
- [x] 4.3 Make `switch_thread_combo_hub` atomic under a per-thread lock + single SQLite `write_transaction` + `sync_cached_track` (verifying employee ownership and clearing `config_notices`), enforce `employee_id` validation in `create_thread` and `ThreadSummary`, fix `docs/architecture.md` Mermaid DAG edges to match `Cargo.toml`, and verify Red->Green integration tests (`Pinned(A)` vs `hub.primary_track=B`, `workflows` method binding, `employee_id` isolation, `delete_combo_hub` notices on thread & threadless employee, and `thread_id = NULL` media alert).

## 5. Workspace Verification

- [x] 5.1 Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` and confirm zero failures across all 14 crates.

## Workflow follow-up

- [x] 5.2 Wave A-2: Align `apps/web` contracts, `trackResolution.ts` (against `golden_config_vectors.json`), `StudioDescriptorRegistry`, `methodComboBindings` propagation, preview `NotFound`/`AccountView.run` parity, and `openspec/specs/frontend-bridge-v2-parity/spec.md`.
- [x] 5.3 Wave A-2: Run `openspec sync-specs` / `openspec archive "r1-contracts-and-extensible-studios"` after full Wave A verification and commit.
