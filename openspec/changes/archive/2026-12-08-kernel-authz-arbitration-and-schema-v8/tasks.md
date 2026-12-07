# Tasks

- [x] Create and validate OpenSpec change proposal, delta specs, design, and task checklist
- [x] Add migration `0008_dispatch_lease_and_cleanup_jobs.sql`, register in `os-db`, add org/tx/read-only helpers, and update `os-db` migration tests
- [x] Move `UsagePriority` to `os-core` and add `LlmProtocol::Unknown(String)` preservation + explicit rejection in `os-pool`
- [x] Extend `CreateThreadSpec`, persist/reload new fields, enforce fail-closed `Turn::allowed` & `ScopedMcpGate`, handle `LlmProtocol::Unknown` in `os-runtime`, and add `crates/os-runtime/src/tests/authz_and_tracks.rs`
- [x] Split `crates/os-app/src/config_resolver.rs` into `< 500`-line submodules, preserve full `Adaptive` chains across `QuotaGuard`, enforce strict triplet + unique unowned auto-claim, wire read-only preflight, atomic `create_thread`/`switch_track`/`upsert_employee`/`delete_combo_hub`/`resolve_delegation_sync`/`studio_call_tool`, and add `crates/os-app/src/tests_config_arbitration.rs`
- [x] Update Tauri IPC commands (`switch_track`), Web contracts (`MediaJobStatus`), bridge forwarding, reducer/context triplet scoping, descriptor-driven UI, and IPC parity tests
- [x] Converge `.specify/memory/constitution.md`, `docs/`, `README.md`, sync specs into `openspec/specs/`, archive OpenSpec change, run full verification (`fmt`, `clippy`, Rust tests, `desktop-app`, `verify:ts`), and create incremental git commit
