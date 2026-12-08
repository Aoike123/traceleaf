# frontend-bridge-v2-parity Specification

## Purpose

Maintains strict 69-command frontend-to-backend Tauri IPC parity (`IPC_CONTRACT.md`), dynamic organization and ComboHub contracts, and strict Tauri-kernel-only fail-closed bridging: outside the Tauri kernel (`!hasTauriKernel()`), `invokeKernel`-backed command wrappers throw `TauriRuntimeRequiredError`, `convertFileSrc` returns `null`, event subscriptions return a no-op unsubscribe function, and the shell renders a clean D65 disconnected prompt — no browser-preview fallbacks exist.

## Requirements

### Requirement: 69-Command Bridge Parity and Encapsulation
The frontend bridge SHALL expose typed wrappers for all 69 Tauri IPC commands (`#1–#69`) and `convertFileSrc` via `apps/web/src/lib/bridge/index.ts`, forward optional `unpinPool` on `switchTrack` and optional `combo_hub_id`/`usage_priority`/`usage_priority_explicit`/`pinned_pool_id` on `createThread`, and forbid `invokeKernel` or `window.__TAURI_INTERNALS__` outside `apps/web/src/lib/bridge/`.

#### Scenario: IPC command forwarding for #54-#69
- **WHEN** the frontend invokes `switchTrack`, `probePoolEndpoint`, `deletePoolEndpoint`, `listRecentMediaJobs`, `listDepartments`, `upsertDepartment`, `deleteDepartment`, `listEmployees`, `upsertEmployee`, `deleteEmployee`, `setEmployeeMethodHub`, `listComboHubs`, `upsertComboHub`, `deleteComboHub`, `linkMethodComboHub`, or `switchThreadComboHub` in Tauri mode
- **THEN** the bridge forwards the exact snake_case Tauri command name and camelCase argument envelope to `window.__TAURI_INTERNALS__.invoke`

#### Scenario: Bridge fails closed outside the Tauri kernel
- **WHEN** any bridge wrapper is invoked while `!hasTauriKernel()` (no Tauri WebView runtime)
- **THEN** it throws a typed `TauriRuntimeRequiredError` instead of falling back to in-memory preview stores, and the shell renders the D65 disconnected prompt

#### Scenario: Per-API disconnected behavior outside the Tauri kernel
- **WHEN** any of the 69 `invokeKernel`-backed command wrappers is invoked while `!hasTauriKernel()`
- **THEN** it synchronously throws `TauriRuntimeRequiredError` (name `'TauriRuntimeRequiredError'`, code `'TAURI_RUNTIME_REQUIRED'`, carrying the failed `command`), with no in-memory preview store or browser fallback path
- **WHEN** `convertFileSrc(filePath, protocol?)` is invoked while `typeof window === 'undefined'` or `window.__TAURI_INTERNALS__.convertFileSrc` is not a function
- **THEN** it returns `null` (it does not throw and does not return a placeholder URL); callers MUST branch explicitly on `null`
- **WHEN** `subscribeKernelEvent(event, handler)` is invoked while `window.__TAURI_INTERNALS__.invoke` or `.transformCallback` is not a function
- **THEN** it returns a no-op unsubscribe function (`() => {}`) without throwing and without registering any listener; with a kernel present it registers via `plugin:event|listen` and unsubscribes via `plugin:event|unlisten` plus callback unregistration

#### Scenario: Bridge forwards CreateThreadSpec overrides and switchTrack unpinPool
- **WHEN** `createThread` is invoked with `combo_hub_id`, `usage_priority`, `usage_priority_explicit`, and `pinned_pool_id` or `switchTrack` is invoked with `unpinPool = true`
- **THEN** the bridge preserves all optional fields cleanly in the IPC payload without stripping them

### Requirement: Dynamic Organization, ComboHub, and Endpoint Contracts
The contracts layer SHALL define `ExecutionTrack`, `MediaJobStatus` (`'queued' | 'running' | 'completed' | 'failed' | 'ambiguous' | 'resolved'`), `LlmProtocol`, `LlmProtocolDescriptor`, `CliProtocolDescriptor`, organization/ComboHub records, `StudioDescriptor`, `DriverDescriptor`, `BootstrapState` (including `llm_protocol_descriptors` and `cli_protocol_descriptors`), `EmployeeViewKind = StudioId`, `AttentionItem.thread_id`, nullable `McnAccount.calendar[].run`, and `ThreadSummary` override fields, support `StudioDescriptorRegistry`, and omit `'ceo'` roles. `apps/web/src/` MUST contain zero `preview-data`, `workspace-fixtures`, or `external-seeds` fake seed stores.

#### Scenario: No preview fallback files or symbols in the frontend
- **WHEN** static hygiene gates scan `apps/web/src/` for `preview-data`, `workspace-fixtures`, `external-seeds`, or any in-memory preview store imports
- **THEN** zero matches exist; all command behavior is served exclusively by the real Tauri kernel

#### Scenario: No hardcoded pool_api_sticky fallback strings in core bridge helpers
- **WHEN** `forkThread`, `sendTurn`, `listThreadNodes`, `switchBranch`, or `togglePoolEndpoint` execute against the real Tauri kernel
- **THEN** tracks and pool metadata are derived dynamically from live kernel pools/threads without hardcoded `'pool_api_sticky'` fallback strings in `core.ts`

#### Scenario: Unknown thread_id rejected at the kernel boundary
- **WHEN** `switchThreadComboHub` is invoked for a nonexistent `thread_id`
- **THEN** the kernel returns a `NotFound` error that the bridge propagates verbatim to the caller

#### Scenario: MediaJobTelemetry status accepts resolved alongside queued and running
- **WHEN** `MediaJobTelemetryView` JSON from the backend serializes `status: "resolved"`
- **THEN** the serialized payload conforms 1:1 with `MediaJobTelemetry` and `MediaJobStatus` in `apps/web/src/contracts/os.ts`
