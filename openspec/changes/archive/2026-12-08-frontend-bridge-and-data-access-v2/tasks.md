# Tasks

## 1. Contracts & Bridge 69-Command Parity

- [x] 1.1 Extend `apps/web/src/contracts/os.ts` and `apps/web/src/contracts/video-studio.ts` with `ExecutionTrack` `'adaptive'`, organization/ComboHub/priority/probe types, `PoolEndpoint.credential_bound?`, `MediaJobTelemetry` / media generation port signatures, and `@deprecated` annotations on `'ceo'` / `CeoViewData`; verify `npm run typecheck:web` passes.
- [x] 1.2 Extend `apps/web/src/lib/bridge/{types,core,telemetry,index}.ts` and `apps/web/src/lib/preview-data/*` with IPC wrappers `#54–#69`, realistic preview state/fallbacks (removing hardcoded `'pool_api_sticky'` fallback strings from `core.ts`), and `BootstrapState`/`ThreadSummary` extensions; verify 69-command parity in `apps/web/tests/bridge-ipc.test.ts`.

## 2. Studio Ports Migration

- [x] 2.1 Update `apps/web/src/studios/code/ports/codeStudioPort.ts` (`getDefaultTrack`) to derive default `ExecutionTrack` dynamically from endpoints/routes (`'adaptive'` / compatible track without hardcoded `'native'`/`'pool_api_sticky'`/`'gpt-5.4'`) and verify `workbench-structure.test.ts`.
- [x] 2.2 Update `apps/web/src/studios/video/ports/tauriVideoPort.ts` to set `capabilities.ttsSynthesis = true`, implement `synthesizeVoice` (`vw_synthesize_voice`), `generateImage` (`vw_generate_image`), `generateVideo` (`vw_generate_video`), and `listRecentMediaJobs`, and remove hardcoded `'pool_api_sticky'`; verify `workbench-structure.test.ts` assertions for `ttsSynthesis: true` and `vw_synthesize_voice`.

## 3. R4 Hook & Mapper Extraction

- [x] 3.1 Extract `apps/web/src/app/kernelMessageMapper.ts` (including `'adaptive'` support in `formatTrackLabel`) and re-export all pure mappers from `apps/web/src/app/useTauriKernelSync.ts`; verify existing `workbench-structure.test.ts` mapper tests pass.
- [x] 3.2 Extract `apps/web/src/app/hooks/trackResolution.ts` (5-layer model/route/cascade resolution, `EFFORT_LADDER`/`clampEffort`, `ExecutionTrack::Adaptive` builder) and `apps/web/src/app/hooks/threadStreamingReducer.ts`, keeping `apps/web/src/app/hooks/useThreadStreaming.ts` `<= 450` lines with all public symbols re-exported; add dedicated unit tests in `apps/web/tests/track-resolution-and-reducer.test.ts` and verify `node --test`.

## 4. Integration & Guardrail Verification

- [x] 4.1 Run `npm run verify:ts` and `npm --workspace=apps/web run check:ui-feel` in `d:\Code\Agent\Meridian`, and confirm `git diff --name-only` contains zero `.css` or `.tsx` layout edits.
