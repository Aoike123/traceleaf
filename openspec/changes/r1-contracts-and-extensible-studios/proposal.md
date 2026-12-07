# Proposal

## Why

Meridian's Round 1 contract and extensibility remediation resolves execution-truth divergences across Rust and TypeScript (`Pinned` vs `Adaptive` routing, `QuotaGuard` cross-hub isolation, fail-closed account circuit breaking, `workflows` method binding lookup, and 5-layer effort/priority arbitration), eliminates synthetic `'ceo'` thread creation and closed two-studio constraints, and establishes stable SQLite `0006` and trait contracts before parallel crate hardening.

## What Changes

- **Database Migration `0006_extensible_studios_and_integrity.sql`**:
  - Rebuild `employees` relaxing `view_kind` `CHECK` from `('code', 'video')` to `length(trim(view_kind)) > 0`.
  - Add `threads.employee_id` (`REFERENCES employees(id) ON DELETE SET NULL`) with `idx_threads_employee` and unambiguous unique-match backfill, plus `threads.usage_priority_explicit` (`0 | 1`).
  - Rebuild `attention_queue` with nullable `thread_id` (`REFERENCES threads(id) ON DELETE CASCADE`), migrating synthetic `'os-pool:media-inbox:%'` `'ceo'` alerts to `thread_id = NULL`, deleting synthetic `'ceo'` inbox threads, and recreating indexes/triggers after migration.
  - Add `config_notices(scope_kind, scope_id, missing_combo_hub_id, updated_at_ms)` to persist `missing_combo_hub` degradation notices across `delete_combo_hub` FK `SET NULL` cascades for both threads and threadless employees.
- **Execution Truth & Pool Safety (`A-P0-01`, `A-P0-02`)**:
  - Add canonical `config_resolver::resolve_thread_effective_track` and enforce strict `UsagePriority::Pinned { pool_id }` isolation so `hub.primary_track` never overwrites a pinned pool.
  - Scope `QuotaGuard` exhaustion state per `primary_pool_id` and constrain `expand_pool_chain_at` strictly to members of `pool_chain` without cross-hub pool injection.
  - Enforce fail-closed `accounts.circuit_broken` checks in `ManagedPoolRouter::acquire_inner` and `resolve_adaptive_candidate_at`, propagating SQLite errors instead of failing open.
- **5-Layer Arbitration, Workflows & Employee Scoping (`A-P1-01`, `A-P1-02`, `A-P1-03`)**:
  - Fix `config_resolver::find_project_method_id` to query `workflows` with `.optional()` and error propagation.
  - Unify 5-layer arbitration, `EFFORT_LADDER` (`["none","minimal","low","medium","high","xhigh"]`), `usage_priority_explicit` inheritance, read-only/`lock_model` dominance, and export `golden_config_vectors.json`.
  - Add `AgentRuntime::sync_cached_track` and make `switch_thread_combo_hub` atomic under a per-thread lock and single SQLite write transaction.
  - Propagate `employee_id: Option<String>` end-to-end across `os_db::Thread`, `CreateThreadSpec`, `ThreadSummary`, `DelegationResolveReq`, and `find_employee_for_request` (no cross-workspace borrowing).
- **Extensible 3rd+ Studios & `ceo` Purge (`A-P1-04`, `A-P1-05`)**:
  - **BREAKING**: Change `AttentionItem.thread_id` (`os_db`, `os-governance`, `os-app`, `studio-code`, TS contracts) to `Option<String>` / `string | null`.
  - Replace closed `EmployeeViewKind` enum (`Code | Video`) with validated studio ID string (`EmployeeViewKind(String)`), add defaulted `StudioPlugin::capabilities` + `StudioDescriptor`, make `MediaDriverRegistry` extensible via `register`, and expose `studio_descriptors`, `media_driver_descriptors`, and `cli_presets` on `BootstrapState` while preserving 69-IPC parity.
  - Remove `'ceo'` defaults from `DelegationPolicy::default()`, `os-pool` media ambiguity synthesis, `os-governance` approval actors (`"human_reviewer"`), and `qa_gate` labels; accept `{ verified, outcome }` and `{ approved, decision }` in `resolve_attention_and_apply`; align `docs/architecture.md` Mermaid edges with `Cargo.toml`.

## Capabilities

### New Capabilities

- `extensible-studio-registry`: Open studio plugin capabilities (`StudioPlugin::capabilities`, `StudioDescriptor`), validated dynamic `EmployeeViewKind`, extensible `MediaDriverRegistry`, relaxed `employees.view_kind` schema, and `BootstrapState` descriptor/preset delivery.
- `thread-employee-scoping-and-notices`: End-to-end `employee_id` persistence and scoping, nullable `attention_queue.thread_id` workspace alerts without synthetic `'ceo'` threads, `config_notices` missing-hub persistence, `QuotaGuard` per-chain filtering, and fail-closed `accounts.circuit_broken` lease admission.

### Modified Capabilities

- `adaptive-track-resolution`: Canonical Rust 5-layer arbitration, `EFFORT_LADDER`, `Pinned` strictness, `workflows` method lookup, `usage_priority_explicit` inheritance, atomic `switch_thread_combo_hub` + `sync_cached_track`, and golden config vector parity.
- `frontend-bridge-v2-parity`: Nullable `AttentionItem.thread_id`, open `EmployeeViewKind`, `ThreadSummary.{employee_id,usage_priority_explicit}`, `AccountView` calendar run nullability, `switchThreadComboHub` `NotFound` parity, `StudioDescriptorRegistry` consumption of `BootstrapState`, and `'ceo'` contract removal while preserving 69-IPC parity.

## Impact

- **Rust Crates**: `os-db`, `os-governance`, `os-pool`, `os-studio-sdk`, `os-runtime`, `os-scheduler`, `os-app`, `studio-code`, `studio-video-drivers`, `apps/desktop/src-tauri`.
- **Frontend & Docs**: `apps/web/src/{contracts,lib/bridge,app,shell,stages}` (deferred to Wave A-2), `docs/architecture.md`.
- **Database**: Additive migration `0006_extensible_studios_and_integrity.sql` (version 6); migrations `0001`–`0005` remain unmodified.
