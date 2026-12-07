# Proposal

## Why

Meridian's frontend Tauri bridge (`apps/web/src/lib/bridge/`) currently leaks raw `invokeKernel` outside the bridge layer, omits `UpsertPoolEndpointRequest.secret` required for credential vault persistence, and lacks typed bridge wrappers for `fork_thread`, `studio_call_tool`, and `convertFileSrc` (which currently access `invokeKernel` or `window.__TAURI_INTERNALS__` directly in `thread-actions.ts`, `tauriVideoPort.ts`, and `codeStudioPort.ts`). Locking the frontend data-layer boundary now establishes 100% 3-way parity with `docs/specs/IPC_CONTRACT.md` and `crates/os-app/src/dto.rs` ahead of Phase 3 frontend UI work.

## What Changes

- **BREAKING (Internal Module Boundary)**: Stop re-exporting raw `invokeKernel` from `apps/web/src/lib/bridge/index.ts` (and `apps/web/src/lib/bridge.ts`), keeping `invokeKernel` strictly internal to `apps/web/src/lib/bridge/`.
- Add `secret?: string` to `UpsertPoolEndpointRequest` in `apps/web/src/lib/bridge/types.ts` and forward it cleanly in `upsertPoolEndpoint` (`apps/web/src/lib/bridge/core.ts`).
- Add typed wrappers `forkThread`, `studioCallTool`, and `convertFileSrc` in `apps/web/src/lib/bridge/core.ts` and export them via `apps/web/src/lib/bridge/index.ts`.
- Refactor `apps/web/src/lib/thread-actions.ts`, `apps/web/src/studios/video/ports/tauriVideoPort.ts`, and `apps/web/src/studios/code/ports/codeStudioPort.ts` to route exclusively through `lib/bridge/` wrappers without touching `invokeKernel` or `window.__TAURI_INTERNALS__`.
- Lock the strict data-layer file whitelist (zero `.css` edits, zero layout/visual `.tsx` edits) and verify 53/53 IPC commands, 4 `os://*` events, and AST structural invariants via `apps/web/tests/bridge-ipc.test.ts` and `apps/web/tests/workbench-structure.test.ts`.

## Capabilities

### New Capabilities
- `ipc-bridge-encapsulation`: Typed frontend bridge encapsulation for all 53 Tauri IPC commands, 4 `os://*` event channels, `convertFileSrc`, and `UpsertPoolEndpointRequest.secret` forwarding with zero raw `invokeKernel` or `window.__TAURI_INTERNALS__` access outside `apps/web/src/lib/bridge/`.

### Modified Capabilities
<!-- None (first OpenSpec capability in this repository) -->

## Impact

- Affected files (strict whitelist): `openspec/**`, `apps/web/src/contracts/*`, `apps/web/src/lib/bridge/*`, `apps/web/src/lib/thread-actions.ts`, `apps/web/src/studios/*/ports/*`, `apps/web/src/app/useTauriKernelSync.ts`, `apps/web/tests/bridge-ipc.test.ts`, `apps/web/tests/workbench-structure.test.ts`.
- Strictly zero `.css` edits, zero layout/visual `.tsx` edits, and zero Rust (`crates/`, `apps/desktop/`) or `docs/` edits.
