# Spec Delta

## Purpose

Enforce strict frontend IPC bridge encapsulation and 3-way contract parity across all 53 Tauri commands, 4 `os://*` event channels, asset URL conversion, and credential secret forwarding.

## ADDED Requirements

### Requirement: Bridge Layer Exclusively Owns Tauri Internals and Raw Invoke
The frontend bridge module (`apps/web/src/lib/bridge/`) SHALL be the only module in `apps/web/src/` that references `window.__TAURI_INTERNALS__` or `invokeKernel`, and the public bridge barrel SHALL NOT export `invokeKernel`.

#### Scenario: Raw invoke and Tauri internals absent outside bridge
- **WHEN** structural static analysis scans `apps/web/src/` outside `apps/web/src/lib/bridge/`
- **THEN** zero references to `invokeKernel` and zero references to `__TAURI_INTERNALS__` are found

#### Scenario: Public bridge barrel hides raw invokeKernel
- **WHEN** a consumer imports symbols from `apps/web/src/lib/bridge.ts` or `apps/web/src/lib/bridge/index.ts`
- **THEN** `invokeKernel` is not exported from the barrel module

### Requirement: Typed Bridge Wrappers Cover All 53 Commands and Asset Path Conversion
The bridge layer SHALL expose named, type-safe wrappers for all 53 registered Tauri commands (including `forkThread`, `studioCallTool`, `listPoolStrategies`, `setPoolStrategy`, and `browserCaptureToThread`) as well as `convertFileSrc`, and subscribe to all 4 `os://*` runtime event channels.

#### Scenario: Thread fork and studio tool calls route through typed bridge wrappers
- **WHEN** `forkThread`, `TauriVideoStudioAdapter`, or `TauriCodeStudioAdapter` invokes kernel operations in Tauri mode
- **THEN** `forkThread` invokes `fork_thread` and studio ports invoke `studio_call_tool` exclusively via the bridge wrappers `forkThread` and `studioCallTool`

#### Scenario: Local media URL conversion routes through bridge convertFileSrc
- **WHEN** `TauriVideoStudioAdapter.resolveMediaUrl` resolves a valid workspace media path in Tauri mode
- **THEN** it obtains the converted URL via the bridge `convertFileSrc` wrapper without accessing `window.__TAURI_INTERNALS__` directly

### Requirement: Pool Endpoint Secret Forwarding Matches Backend DTO Contract
`UpsertPoolEndpointRequest` SHALL accept an optional `secret?: string` field and `upsertPoolEndpoint` SHALL forward it to the `upsert_pool_endpoint` IPC command while never returning `secret` in `PoolEndpointView`.

#### Scenario: Upsert pool endpoint forwards secret when provided
- **WHEN** a caller passes `secret` inside `UpsertPoolEndpointRequest` to `upsertPoolEndpoint`
- **THEN** the `upsert_pool_endpoint` IPC payload includes `request.secret` and the preview fallback omits `secret` from the returned `PoolEndpointView`
