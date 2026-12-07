# Design

## Context

See `proposal.md` for motivation. Currently, `apps/web/src/lib/bridge/index.ts` re-exports `invokeKernel`, allowing `apps/web/src/lib/thread-actions.ts`, `apps/web/src/studios/video/ports/tauriVideoPort.ts`, and `apps/web/src/studios/code/ports/codeStudioPort.ts` to invoke raw IPC strings or touch `window.__TAURI_INTERNALS__` directly. Meanwhile, `UpsertPoolEndpointRequest` in `apps/web/src/lib/bridge/types.ts` lacks `secret?: string` defined in `crates/os-app/src/dto.rs:94-95`.

## Goals / Non-Goals

**Goals:**
- Keep `invokeKernel` and `window.__TAURI_INTERNALS__` completely encapsulated inside `apps/web/src/lib/bridge/`.
- Expose typed `forkThread`, `studioCallTool`, and `convertFileSrc` wrappers from `apps/web/src/lib/bridge/`.
- Forward `UpsertPoolEndpointRequest.secret` cleanly in `upsertPoolEndpoint`.
- Lock strict data-layer file ownership: zero `.css` edits and zero layout/visual `.tsx` edits.

**Non-Goals:**
- Modifying any `.css` stylesheets, React `.tsx` components (`EnginesStage.tsx` `~/.meridian/homes/...` cleanup belongs to Phase 3A-FE), Rust crates, or `docs/`.
- Removing `createPlaybookPreview` / `external-seeds` usage inside `apps/web/src/lib/bridge/` itself (offline preview fallback lives in `lib/bridge/`).

## Decisions

1. **Internalize `invokeKernel` inside `lib/bridge/`**:
   - Keep `invokeKernel` exported from `apps/web/src/lib/bridge/core.ts` solely for sibling bridge submodules (`playbooks.ts`, `platform.ts`, `video.ts`) and remove `invokeKernel` from `apps/web/src/lib/bridge/index.ts`.
   - Alternative: merge all bridge files into one file. Rejected because modular split (`core.ts`, `playbooks.ts`, `platform.ts`, `video.ts`) keeps concerns clean while barrel omission + `workbench-structure.test.ts` + `ast-grep` enforce the boundary.
2. **`convertFileSrc` return signature**:
   - Export `convertFileSrc(filePath: string, protocol?: string): string | null` from `core.ts` / `index.ts`. Returns converted URL string when `window.__TAURI_INTERNALS__?.convertFileSrc` is a function, or `null` otherwise so `tauriVideoPort.ts` can cleanly return `protocol_unavailable`.
3. **`studioCallTool` signature**:
   - Export `studioCallTool<T = unknown>(studioId: StudioId, ctx: StudioSessionCtx, call: { call_id?: string; name: string; arguments: Record<string, unknown> }, previewFallback?: () => StudioToolCallResult<T> | Promise<StudioToolCallResult<T>>): Promise<StudioToolCallResult<T>>`. Generates `call_id` if omitted, defaults preview fallback to throwing a kernel-disconnected error, and forwards `{ studioId, ctx, call }` to `studio_call_tool`.

## Risks / Trade-offs

- [External callers importing `invokeKernel` from `lib/bridge.ts`] → `ast-grep` scan identified only 3 files (`thread-actions.ts`, `tauriVideoPort.ts`, `codeStudioPort.ts`) plus tests, all within our whitelist; TypeScript `tsc --noEmit` verifies zero remaining callers.
- [Test mocks for `window.__TAURI_INTERNALS__`] → Existing `withMockTauriInternals` helpers in `bridge-ipc.test.ts` and `workbench-structure.test.ts` remain compatible because `core.ts` reads `window.__TAURI_INTERNALS__`.
