# adaptive-track-resolution Specification

## Purpose

Provides pure, deterministic 5-layer track/model/route/effort resolution, thread streaming state transitions, and kernel message mapping decoupled from React UI components.

## Requirements

### Requirement: Dynamic 5-Layer Track, Model, and Route Resolution
The track resolution module SHALL align 1:1 with Rust `config_resolver` as canonical authority: derive available models from live `pool_endpoints` and `combo_hubs` (never hardcoded static model lists), resolve protocol-compatible pools via `resolveRoute` (checking `desiredModel` compatibility before falling back unless `Pinned`), clamp reasoning effort onto canonical `EFFORT_LADDER` (`["none", "minimal", "low", "medium", "high", "xhigh"]`) via `clampEffort`, resolve `Thread > Employee > Method > Global` scope cascades (querying `workflows` for project method bindings and passing `methodComboBindings` on initial turns) with `usage_priority_explicit` inheritance, strict `UsagePriority::Pinned` pool locking (`Pinned(A)` never overwritten by `ComboHub.primary_track = B`), `read_only`/`lock_model` effort & model dominance, `missing_combo_hub` fallback via `config_notices`, and `auto_substitute` (`↪ 替补`) metadata, verified against shared golden config vectors.

#### Scenario: Effort clamping across track switches
- **WHEN** `clampEffort` receives `'Max'` or `'xhigh'` for a `gpt-5.4-mini` model capped at `'medium'` or a `gpt-5.4` model capped at `'xhigh'`
- **THEN** it clamps the effort down to `'medium'` (on `mini`/`haiku`/`flash-lite`) or `'xhigh'` (on `gpt-5.4`/`o3`/`o4`) without throwing a validation error and records `clampedFrom` / `clampedTo`

#### Scenario: Protocol-compatible route resolution without hardcoded pools
- **WHEN** `resolveRoute` selects a track/pool from live `endpoints` and `roleRoutes`
- **THEN** it picks a protocol-compatible enabled endpoint (checking `desiredModel` support on `explicitPoolId` unless pinned) and returns an explicit Chinese error when no protocol-compatible pool exists rather than falling back to `'pool_api_sticky'`

#### Scenario: Pinned pool strictly overrides ComboHub primary_track
- **WHEN** a thread bound to a `ComboHub` with `primary_track` targeting pool `B` switches to `UsagePriority::Pinned { pool_id: A }`
- **THEN** the resolved effective `ExecutionTrack` targets only pool `A` (never `B`), and dispatches hit endpoint `A` with zero calls to `B`

#### Scenario: Project workflow method binding propagates to initial turn and delegation
- **WHEN** an employee has `method_id = None` and `combo_hub_id = None`, and the workspace is bound to a method via `workflows` with `method_combo_bindings`
- **THEN** both initial thread track resolution and Rust delegation resolve the project method's recommended `ComboHub`

### Requirement: Pure Thread Streaming Reducer and Kernel Message Mapper
The thread streaming hook (`useThreadStreaming.ts` `<= 450` lines) SHALL delegate pure message/thread/ack transitions to `threadStreamingReducer.ts` and kernel message/track formatting (`formatTrackLabel` including `'adaptive'`) to `kernelMessageMapper.ts`, while re-exporting all existing public symbols (`resolveCodeWorkspaceId`, `selectScopedThread`, `toThreadRecord`, `reconcileTurnMessage`, `reconcileTurnAckMessages`, `mergeScopedTelemetryOverview`).

#### Scenario: Adaptive track label formatting
- **WHEN** `formatTrackLabel` receives an `ExecutionTrack` with `track: 'adaptive'`
- **THEN** it formats a plain creator Chinese label prefixed with `自适应轮转 ·` using the model or first pool in `pool_chain`

### Requirement: Atomic ComboHub Switching and Runtime Track Sync
`switch_thread_combo_hub` SHALL execute under a per-thread lock, compute the effective `ExecutionTrack` via `config_resolver`, persist `combo_hub_id`, `usage_priority_json`, `usage_priority_explicit`, `pinned_pool_id`, `track_json`, and optional employee updates in a single SQLite write transaction, and invoke `AgentRuntime::sync_cached_track` before releasing the lock.

#### Scenario: Atomic switch updates DB and cached runtime track together
- **WHEN** `switch_thread_combo_hub` updates a cached thread's `ComboHub` and `UsagePriority`
- **THEN** the SQLite row and in-memory cached `ExecutionTrack` reflect the resolved track atomically without a split two-transaction `switch_track` overwrite
