# Proposal

## Why

The frontend data-access layer (`contracts/`, `lib/bridge/`, `studios/*/ports/`, `app/hooks/useThreadStreaming.ts`, and `app/useTauriKernelSync.ts`) currently only covers 53 IPC commands, hardcodes `'native'` / `'pool_api_sticky'` / 5 static model assumptions, disables `ttsSynthesis` in `TauriVideoStudioAdapter`, and keeps oversized orchestration hooks (`useThreadStreaming.ts` at 967 lines). Migrating the frontend bridge and data-access layer to full 69-command parity, dynamic 5-layer adaptive track resolution, real media/TTS tool ports, and modular reducer/mapper extractions unlocks Phase 3 UI work without breaking `verify:ts`.

## What Changes

- Extend `apps/web/src/contracts/os.ts` and `apps/web/src/contracts/video-studio.ts` with `ExecutionTrack` `'adaptive'` variant, `DepartmentRecord`, `EmployeeRecord`, `ComboHubRecord`, `MethodComboBinding`, `RoleCombinationSlot`, `UsagePriority`, `ParamPriority`, `ExecutionBaseline`, `ProbeEndpointResult`, `PoolEndpoint.credential_bound?`, `BootstrapState` / `ThreadSummary` extensions, and `MediaJobTelemetry` / media generation port types. Keep legacy `'ceo'` / `CeoViewData` members marked `@deprecated` until Step 3A-1 deletes `stages/ceo/*`.
- Expand `apps/web/src/lib/bridge/{types,core,preview-data,index}.ts` to expose typed wrappers and realistic preview fallbacks for all 69 IPC commands (adding `#54–#69`: `switchTrack`, `probePoolEndpoint`, `deletePoolEndpoint`, `listRecentMediaJobs`, `listDepartments`, `upsertDepartment`, `deleteDepartment`, `listEmployees`, `upsertEmployee`, `deleteEmployee`, `setEmployeeMethodHub`, `listComboHubs`, `upsertComboHub`, `deleteComboHub`, `linkMethodComboHub`, `switchThreadComboHub`), removing hardcoded `'pool_api_sticky'` fallbacks from `core.ts`.
- Update `apps/web/src/studios/code/ports/codeStudioPort.ts` (`getDefaultTrack`) to derive dynamically from live endpoints/routes (`ExecutionTrack` `'adaptive'` / compatible track) without hardcoded `'native'`/`'pool_api_sticky'`/`'gpt-5.4'`.
- Update `apps/web/src/studios/video/ports/tauriVideoPort.ts` to enable `capabilities.ttsSynthesis = true`, implement `synthesizeVoice` (`vw_synthesize_voice`), `generateImage` (`vw_generate_image`), `generateVideo` (`vw_generate_video`), and `listRecentMediaJobs`, and remove hardcoded `'pool_api_sticky'`.
- Split `apps/web/src/app/hooks/useThreadStreaming.ts` (`<= 450` lines) into `threadStreamingReducer.ts` (pure message/thread/ack state transitions) and `trackResolution.ts` (5-layer dynamic model/pool/hub derivation, `clampEffort` / `EFFORT_LADDER`, `resolveRoute`, `ExecutionTrack` `'adaptive'` builder) while re-exporting all existing public symbols.
- Extract pure mappers from `apps/web/src/app/useTauriKernelSync.ts` into `apps/web/src/app/kernelMessageMapper.ts` (including `'adaptive'` support in `formatTrackLabel`) and re-export them for caller compatibility.
- Update `apps/web/tests/bridge-ipc.test.ts`, `apps/web/tests/workbench-structure.test.ts`, and add unit tests for `trackResolution.ts` and `threadStreamingReducer.ts`.

## Capabilities

### New Capabilities
- `frontend-bridge-v2-parity`: Full 69-command Tauri IPC bridge parity (`#54–#69`), dynamic organization/ComboHub contracts, and realistic browser-preview fallbacks.
- `adaptive-track-resolution`: Pure 5-layer orthogonal track, model, effort-clamping (`EFFORT_LADDER`), and protocol-compatible route resolution plus pure thread streaming state reducers and kernel message mappers.
- `video-media-driver-port`: Tauri Video Studio port support for `ttsSynthesis: true` (`vw_synthesize_voice`), `vw_generate_image`, `vw_generate_video`, and `listRecentMediaJobs`.

### Modified Capabilities

## Impact

- **Contracts & Bridge**: `apps/web/src/contracts/*`, `apps/web/src/lib/bridge/*`, `apps/web/src/lib/preview-data/*`, `apps/web/src/lib/thread-actions.ts`
- **Studio Ports**: `apps/web/src/studios/code/ports/codeStudioPort.ts`, `apps/web/src/studios/video/ports/tauriVideoPort.ts`
- **App Hooks & Mappers**: `apps/web/src/app/hooks/{useThreadStreaming,threadStreamingReducer,trackResolution}.ts`, `apps/web/src/app/{useTauriKernelSync,kernelMessageMapper}.ts`
- **Tests**: `apps/web/tests/bridge-ipc.test.ts`, `apps/web/tests/workbench-structure.test.ts`, plus unit tests for `trackResolution.ts` and `threadStreamingReducer.ts`
- **Out of Scope**: Zero `.css` edits, zero `.tsx` UI/layout edits, zero Rust crate edits.
