# thread-employee-scoping-and-notices Specification

## Purpose

Ensures per-employee thread isolation, threadless workspace system alerts without synthetic `'ceo'` threads, persistent `ComboHub` deletion notices, per-chain `QuotaGuard` filtering, and fail-closed account circuit breakers.

## Requirements

### Requirement: End-to-End Employee Scoping on Threads and Delegation
`Thread`, `CreateThreadSpec`, `ThreadSummary`, and `DelegationResolveReq` SHALL carry optional `employee_id`, persist it in SQLite (`threads.employee_id`) with an index and unambiguous legacy backfill, resolve employee configuration by exact `employee_id` before `(role_id, workspace_id)` and global (`workspace_id IS NULL`) fallback without cross-workspace borrowing, and verify employee ownership on `switch_thread_combo_hub`.

#### Scenario: Two employees sharing a workspace and studio stay isolated
- **WHEN** two employees with the same `role_id`, `studio_id`, and `workspace_id` have distinct `employee_id` values and separate threads
- **THEN** each thread resolves its own employee's `method_id`, `combo_hub_id`, and `model_hub` without cross-contamination, and `find_employee_for_request` never borrows an employee bound to another workspace

### Requirement: Threadless System Alerts and `'ceo'` Role Purge
`attention_queue.thread_id` and `AttentionItem.thread_id` SHALL be nullable (`Option<String>` / `string | null`); workspace-level `ambiguous_alert` items SHALL be inserted with `thread_id = NULL` without synthesizing `'ceo'` inbox threads; `"ceo"` SHALL be removed from default delegation roles and approval actor literals (replaced by `"human_reviewer"`); and ambiguity resolution SHALL accept both `{ verified, outcome }` and `{ approved, decision }` payloads.

#### Scenario: Untracked media ambiguity alert uses NULL thread_id
- **WHEN** an untracked media job reports `EndpointOutcome::Ambiguous`
- **THEN** `attention_queue` stores a pending `ambiguous_alert` row with `thread_id = NULL`, zero `'os-pool:media-inbox:%'` or `'ceo'` threads are created, and resolving with `{ verified: true, outcome: "not_billed" }` clears the ambiguity breaker

### Requirement: Persistent Missing ComboHub Degradation Notices
When `delete_combo_hub` deletes a custom `ComboHub`, the transaction SHALL persist `missing_combo_hub_id` in `config_notices` for both affected `threads` and affected `employees` (including threadless employees) prior to deletion, and clear notices when a valid hub is subsequently assigned.

#### Scenario: Deleted ComboHub notice survives FK SET NULL for threadless employee
- **WHEN** a custom `ComboHub` referenced by a thread and a threadless employee is deleted
- **THEN** `threads.combo_hub_id` and `employees.combo_hub_id` become `NULL` while `ResolvedConfigContext.missing_combo_hub` reports the deleted hub ID for both scopes until cleared by reassignment

### Requirement: QuotaGuard Per-Chain Filtering and Fail-Closed Circuit Breakers
`QuotaGuard` exhaustion state SHALL be tracked per `primary_pool_id`; adaptive pool-chain expansion SHALL reorder or skip exhausted pools strictly within the caller's `pool_chain` without injecting out-of-chain fallback pools from other hubs; and `ManagedPoolRouter` SHALL enforce `accounts.circuit_broken = 1` fail-closed at both adaptive selection and final `acquire_inner` lease admission, propagating storage errors.

#### Scenario: Shared primary exhaustion isolates dual hubs and circuit-broken CLI admission fails closed
- **WHEN** Hub 1 (`[S, A]`) and Hub 2 (`[S, B]`) share primary pool `S` and `S` is exhausted
- **THEN** Hub 2 routes to `B` and never to `A`, recovers to `S` once `resets_at_ms` elapses, and any `acquire` against a pool whose `CliOAuth`/`CliDriver` account has `circuit_broken = 1` (or whose `accounts` query errors) fails closed
