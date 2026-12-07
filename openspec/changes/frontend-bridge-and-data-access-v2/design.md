# Design

## Context

See `proposal.md` for motivation and scope. Phase 2B modifies strictly the frontend contracts, Tauri/preview bridge, studio ports, and thread streaming/sync hooks (`apps/web/src/contracts/*`, `apps/web/src/lib/bridge/*`, `apps/web/src/lib/preview-data/*`, `apps/web/src/studios/*/ports/*`, `apps/web/src/app/hooks/*`, `apps/web/src/app/{useTauriKernelSync,kernelMessageMapper}.ts`, and `apps/web/tests/*`) while keeping `.css`, `.tsx` UI components, and Rust crates untouched.

## Goals / Non-Goals

**Goals:**
- Achieve 100% 3-way parity with `docs/specs/IPC_CONTRACT.md` (69 commands `#1–#69`, 4 events) while preserving `verify:ts` compatibility with existing Phase 3A-1 `.tsx` consumers.
- Eliminate hardcoded `'pool_api_sticky'`, `'native'`, and 5-model constraints from bridge/ports/hooks in favor of pure 5-layer `trackResolution.ts` derivation.
- Split `useThreadStreaming.ts` (`<= 450` lines) into `threadStreamingReducer.ts` + `trackResolution.ts` and extract pure mappers into `kernelMessageMapper.ts`.
- Enable `ttsSynthesis: true` (`vw_synthesize_voice`), `vw_generate_image`, `vw_generate_video`, and `listRecentMediaJobs` in `TauriVideoStudioAdapter`.

**Non-Goals:**
- Deleting `stages/ceo/*` or `@deprecated` `'ceo'` / `CeoViewData` types (deferred to Step 3A-1 so `.tsx` files compile cleanly during Phase 2B).
- Modifying `.css`, `.tsx` layout components, `scripts/check-ui-feel.mjs`, or Rust crates.

## Decisions

1. **Additive Backward-Compatible Contracts (`contracts/os.ts`, `lib/bridge/types.ts`)**:
   - New fields on `BootstrapState` (`departments?`, `employees?`, `combo_hubs?`, `method_combo_bindings?`) and `ThreadSummary` / `ThreadRecord` (`combo_hub_id?`, `usage_priority?`, `pinned_pool_id?`) are optional on the TypeScript interfaces while populated in `EMPTY_BOOTSTRAP_STATE` and preview fixtures. This matches Rust `#[serde(default)]` and prevents breaking existing test fixtures.
   - `ExecutionTrack` adds `'adaptive'` (`{ track: 'adaptive'; pool_chain: string[]; model: string | null; reasoning_effort: string | null; preferred_cli_backend?: CliBackend | null }`).
2. **Modular Bridge Organization (`lib/bridge/`)**:
   - Keep `lib/bridge/index.ts` as the single named barrel (never exporting `invokeKernel`).
   - Place `#54–#57` (`switchTrack`, `probePoolEndpoint`, `deletePoolEndpoint`, `listRecentMediaJobs`) and `#58–#69` (organization, ComboHub, and method-hub bindings) in `lib/bridge/core.ts` (or a sibling `lib/bridge/org.ts` re-exported via `index.ts`) backed by shared preview state in `lib/preview-data/` (`createOrgAndHubsPreview`). Placing `#54–#69` in `lib/bridge/org.ts` or `core.ts` ensures `bridge-ipc.test.ts` scans all `lib/bridge/*.ts` files cleanly.
3. **Pure 5-Layer `trackResolution.ts` + `threadStreamingReducer.ts` + `kernelMessageMapper.ts`**:
   - Keeping `resolveRoute`, `clampEffort`, `deriveAvailableModels`, `buildExecutionTrack`, and `resolveConfigCascade` pure allows direct Node unit testing without React DOM.
   - Re-exporting all existing symbols (`resolveCodeWorkspaceId`, `selectScopedThread` from `useThreadStreaming.ts`; `toThreadRecord`, `formatTrackLabel`, `reconcileTurnMessage`, `reconcileTurnAckMessages`, `mergeScopedTelemetryOverview` from `useTauriKernelSync.ts`) guarantees zero import breakage in `.tsx` files.
4. **Zero Extra IPC Calls in `TauriCodeStudioAdapter` / `TauriVideoStudioAdapter` Lazy Thread Hydration**:
   - Existing unit tests mock only `create_thread`, `studio_call_tool`, and `cancel_queued_render` when testing `TauriCodeStudioAdapter` and `TauriVideoStudioAdapter`. Therefore `ensureThreadCtx` / `ensureSessionCtx` derive default tracks synchronously from injected `options` (falling back to `{ track: 'adaptive', pool_chain: [], model: null, reasoning_effort: ... }`) rather than issuing unmocked `list_pool_endpoints` IPC calls.

## Risks / Trade-offs

- **Risk**: `apps/web/tests/workbench-structure.test.ts` currently asserts `ttsSynthesis: false` and `synth.supported === false` on `TauriVideoStudioAdapter`. → **Mitigation**: Update those assertions alongside `TauriVideoStudioAdapter` to verify `ttsSynthesis: true` and `vw_synthesize_voice` IPC forwarding.
- **Risk**: `apps/web/src/stages/*` `.tsx` files still import `MODEL_OPTIONS` from `studio-options.ts` until Step 3A-1. → **Mitigation**: Keep `studio-options.ts` untouched during Phase 2B (outside writable lock) and build dynamic model derivation cleanly in `trackResolution.ts` ready for Step 3A-1 wiring.
