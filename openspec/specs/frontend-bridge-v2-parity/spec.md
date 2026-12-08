# frontend-bridge-v2-parity Specification

## Purpose

Maintains strict 69-command frontend-to-backend Tauri IPC parity (`IPC_CONTRACT.md`), dynamic organization and ComboHub contracts, and realistic browser-preview fallbacks strictly encapsulated inside `apps/web/src/lib/bridge/`.

## Requirements

### Requirement: 69-Command Bridge Parity and Encapsulation
The frontend bridge SHALL expose typed wrappers for all 69 Tauri IPC commands (`#1–#69`) and `convertFileSrc` via `apps/web/src/lib/bridge/index.ts`, forward optional `unpinPool` on `switchTrack` and optional `combo_hub_id`/`usage_priority`/`usage_priority_explicit`/`pinned_pool_id` on `createThread`, and forbid `invokeKernel` or `window.__TAURI_INTERNALS__` outside `apps/web/src/lib/bridge/`.

#### Scenario: IPC command forwarding for #54-#69
- **WHEN** the frontend invokes `switchTrack`, `probePoolEndpoint`, `deletePoolEndpoint`, `listRecentMediaJobs`, `listDepartments`, `upsertDepartment`, `deleteDepartment`, `listEmployees`, `upsertEmployee`, `deleteEmployee`, `setEmployeeMethodHub`, `listComboHubs`, `upsertComboHub`, `deleteComboHub`, `linkMethodComboHub`, or `switchThreadComboHub` in Tauri mode
- **THEN** the bridge forwards the exact snake_case Tauri command name and camelCase argument envelope to `window.__TAURI_INTERNALS__.invoke`

#### Scenario: Built-in ComboHub deletion guard in preview fallback
- **WHEN** `deleteComboHub` is called in browser preview mode for a built-in ComboHub (`is_builtin === true`)
- **THEN** the preview fallback rejects the deletion with an error instead of removing the built-in hub

#### Scenario: Bridge forwards CreateThreadSpec overrides and switchTrack unpinPool
- **WHEN** `createThread` is invoked with `combo_hub_id`, `usage_priority`, `usage_priority_explicit`, and `pinned_pool_id` or `switchTrack` is invoked with `unpinPool = true`
- **THEN** the bridge preserves all optional fields cleanly in the IPC payload without stripping them

### Requirement: Dynamic Organization, ComboHub, and Endpoint Contracts
The contracts layer SHALL define `ExecutionTrack`, `MediaJobStatus` (`'queued' | 'running' | 'completed' | 'failed' | 'ambiguous' | 'resolved'`), `LlmProtocol`, `LlmProtocolDescriptor`, `CliProtocolDescriptor`, organization/ComboHub records, `StudioDescriptor`, `DriverDescriptor`, `BootstrapState` (including `llm_protocol_descriptors` and `cli_protocol_descriptors`), `EmployeeViewKind = StudioId`, `AttentionItem.thread_id`, nullable `McnAccount.calendar[].run`, and `ThreadSummary` override fields, enforce `NotFound` parity in preview, support `StudioDescriptorRegistry`, and omit `'ceo'` roles.

#### Scenario: No hardcoded pool_api_sticky fallback strings in core bridge helpers
- **WHEN** `forkThread`, `sendTurn`, `listThreadNodes`, `switchBranch`, or `togglePoolEndpoint` execute in browser preview mode
- **THEN** fallback tracks and pool metadata are derived dynamically from preview pools/threads without hardcoded `'pool_api_sticky'` fallback strings in `core.ts`

#### Scenario: Preview switchThreadComboHub rejects unknown thread_id
- **WHEN** `switchThreadComboHub` is invoked in preview mode for a nonexistent `thread_id`
- **THEN** it throws a `NotFound` error matching backend `org_service` behavior

#### Scenario: MediaJobTelemetry status accepts resolved alongside queued and running
- **WHEN** `MediaJobTelemetryView` JSON from the backend serializes `status: "resolved"`
- **THEN** the serialized payload conforms 1:1 with `MediaJobTelemetry` and `MediaJobStatus` in `apps/web/src/contracts/os.ts`
