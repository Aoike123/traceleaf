# frontend-bridge-v2-parity Specification

## Purpose

Maintains strict 69-command frontend-to-backend Tauri IPC parity (`IPC_CONTRACT.md`), dynamic organization and ComboHub contracts, and realistic browser-preview fallbacks strictly encapsulated inside `apps/web/src/lib/bridge/`.

## Requirements

### Requirement: 69-Command Bridge Parity and Encapsulation
The frontend bridge SHALL expose typed named wrappers for all 69 Tauri IPC commands (`#1–#69`) and `convertFileSrc` via `apps/web/src/lib/bridge/index.ts`, while ensuring zero `invokeKernel` or `window.__TAURI_INTERNALS__` references exist outside `apps/web/src/lib/bridge/`.

#### Scenario: IPC command forwarding for #54-#69
- **WHEN** the frontend invokes `switchTrack`, `probePoolEndpoint`, `deletePoolEndpoint`, `listRecentMediaJobs`, `listDepartments`, `upsertDepartment`, `deleteDepartment`, `listEmployees`, `upsertEmployee`, `deleteEmployee`, `setEmployeeMethodHub`, `listComboHubs`, `upsertComboHub`, `deleteComboHub`, `linkMethodComboHub`, or `switchThreadComboHub` in Tauri mode
- **THEN** the bridge forwards the exact snake_case Tauri command name and camelCase argument envelope to `window.__TAURI_INTERNALS__.invoke`

#### Scenario: Built-in ComboHub deletion guard in preview fallback
- **WHEN** `deleteComboHub` is called in browser preview mode for a built-in ComboHub (`is_builtin === true`)
- **THEN** the preview fallback rejects the deletion with an error instead of removing the built-in hub

### Requirement: Dynamic Organization, ComboHub, and Endpoint Contracts
The contracts layer SHALL define `ExecutionTrack` (`'native' | 'external_cli' | 'adaptive'`), `DepartmentRecord`, `EmployeeRecord`, `ComboHubRecord`, `MethodComboBinding`, `RoleCombinationSlot`, `UsagePriority`, `ParamPriority`, `ExecutionBaseline`, `ProbeEndpointResult`, `PoolEndpoint.credential_bound?`, `StudioDescriptor`, `DriverDescriptor`, `BootstrapState.{departments,employees,combo_hubs,method_combo_bindings,studio_descriptors,media_driver_descriptors,cli_presets}`, `EmployeeViewKind = StudioId`, `AttentionItem.thread_id: string | null`, `McnAccount.calendar[].run?: PlaybookRun | null`, and `ThreadSummary.{employee_id,combo_hub_id,usage_priority,usage_priority_explicit,pinned_pool_id}`, enforce `NotFound` error parity in `switchThreadComboHub` preview fallback, support dynamic `StudioDescriptorRegistry` stage/form/provider rendering without hardcoded `'code' | 'video'` or closed driver/CLI arrays, and omit `'ceo'` role requirements from production contracts.

#### Scenario: No hardcoded pool_api_sticky fallback strings in core bridge helpers
- **WHEN** `forkThread`, `sendTurn`, `listThreadNodes`, `switchBranch`, or `togglePoolEndpoint` execute in browser preview mode
- **THEN** fallback tracks and pool metadata are derived dynamically from preview pools/threads without hardcoded `'pool_api_sticky'` fallback strings in `core.ts`

#### Scenario: Preview switchThreadComboHub rejects unknown thread_id
- **WHEN** `switchThreadComboHub` is invoked in preview mode for a nonexistent `thread_id`
- **THEN** it throws a `NotFound` error matching backend `org_service` behavior
