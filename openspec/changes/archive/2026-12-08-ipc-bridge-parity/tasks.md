# Tasks

## 1. Bridge Contract & Encapsulation

- [x] 1.1 Update `apps/web/src/lib/bridge/types.ts` to add `secret?: string` on `UpsertPoolEndpointRequest` and `convertFileSrc` on `Window.__TAURI_INTERNALS__`, and verify `tsc --noEmit` passes.
- [x] 1.2 Update `apps/web/src/lib/bridge/core.ts` and `apps/web/src/lib/bridge/index.ts` to forward `secret` in `upsertPoolEndpoint`, expose typed `forkThread`, `studioCallTool`, and `convertFileSrc`, and remove `invokeKernel` from the public barrel export; verify `bridge-ipc.test.ts` covers `upsertPoolEndpoint` (`secret`), `forkThread`, `studioCallTool`, `convertFileSrc`, `listPoolStrategies`, `setPoolStrategy`, `browserCaptureToThread`, and all 53 command names + 4 `os://*` event names.

## 2. Port & Thread Action Migration

- [x] 2.1 Refactor `apps/web/src/lib/thread-actions.ts`, `apps/web/src/studios/video/ports/tauriVideoPort.ts`, `apps/web/src/studios/code/ports/codeStudioPort.ts`, and `apps/web/src/lib/bridge/video.ts` to use `forkThread`, `studioCallTool`, and `convertFileSrc` exclusively through `lib/bridge/` and verify all existing studio adapter tests pass.
- [x] 2.2 Update `apps/web/tests/workbench-structure.test.ts` to enforce zero `invokeKernel` and zero `__TAURI_INTERNALS__` references outside `apps/web/src/lib/bridge/`, and verify `ast-grep` reports 0 violations outside `lib/bridge/` and 0 `preview-data`/`workspace-fixtures` imports in `apps/web/src/{app,shell,stages,studios}`.

## 3. Final Verification & Whitelist Audit

- [x] 3.1 Run `openspec validate ipc-bridge-parity --strict`, `npm run verify:ts`, and `npm --workspace=apps/web run check:ui-feel`, and confirm `git diff --name-only` contains only whitelisted files with zero `.css` or layout/visual `.tsx` edits.
