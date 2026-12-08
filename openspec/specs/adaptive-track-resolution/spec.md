# adaptive-track-resolution Specification

## Purpose

Provides pure, deterministic 5-layer track/model/route/effort resolution, thread streaming state transitions, and kernel message mapping decoupled from React UI components.

## Requirements

### Requirement: Dynamic 5-Layer Track, Model, and Route Resolution
`config_resolver` SHALL align 1:1 with TS track resolution as canonical authority across `Thread > Employee > Method > Global`, resolve protocol-compatible pools via a single shared `resolve_route_core` engine, clamp effort on `EFFORT_LADDER`, enforce `UsagePriority::Pinned`, surface `missing_combo_hub`, and persist the FULL authorized `[S, B, ...]` chain in `ExecutionTrack::Adaptive` / `threads.track_json` while filtering cooled-down pools at per-turn dispatch (`S -> B -> S`).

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

#### Scenario: Full adaptive chain persists across QuotaGuard cooldown and restores to primary
- **WHEN** primary pool `S` in `[S, B]` hits a rate-limit cooldown (`QuotaGuard`)
- **THEN** `threads.track_json` retains `[S, B]`, turns during cooldown route to `B`, and once `resets_at_ms` elapses the next turn routes back to `S`

### Requirement: Pure Thread Streaming Reducer and Kernel Message Mapper
The thread streaming hook (`useThreadStreaming.ts` `<= 450` lines) SHALL delegate pure message/thread/ack transitions to `threadStreamingReducer.ts` and kernel message/track formatting (`formatTrackLabel` including `'adaptive'`) to `kernelMessageMapper.ts`, while re-exporting all existing public symbols (`resolveCodeWorkspaceId`, `selectScopedThread`, `toThreadRecord`, `reconcileTurnMessage`, `reconcileTurnAckMessages`, `mergeScopedTelemetryOverview`).

#### Scenario: Adaptive track label formatting
- **WHEN** `formatTrackLabel` receives an `ExecutionTrack` with `track: 'adaptive'`
- **THEN** it formats a plain creator Chinese label prefixed with `自适应轮转 ·` using the model or first pool in `pool_chain`

### Requirement: Atomic ComboHub Switching and Runtime Track Sync
`switch_thread_combo_hub` SHALL run under a per-thread lock shared with `send_turn`, preserve existing `threads.track_json` when the hub has `primary_track: None` without priority/pin overrides, persist hub/employee updates and notice clearing in one transaction, and call `AgentRuntime::sync_cached_track`. `delete_combo_hub` SHALL return affected `thread_id`s and invalidate their runtime cache.

#### Scenario: Atomic switch updates DB and cached runtime track together
- **WHEN** `switch_thread_combo_hub` updates a cached thread's `ComboHub` and `UsagePriority`
- **THEN** the SQLite row and in-memory cached `ExecutionTrack` reflect the resolved track atomically without a split two-transaction `switch_track` overwrite

#### Scenario: Switching to a hub with primary_track None preserves existing track_json
- **WHEN** `switch_thread_combo_hub` selects a `ComboHub` with `primary_track: None` and passes no explicit `usage_priority` or `pinned_pool_id`
- **THEN** `threads.combo_hub_id` updates to the hub ID and `threads.track_json` remains unchanged

### Requirement: Pinned Conflict Handling and Initial Thread Overrides
`switch_track(thread_id, track, unpin_pool)` SHALL reject incompatible tracks while pinned with `AppError::Conflict` unless `unpin_pool == Some(true)` atomically clears the pin and updates `track_json`. `CreateThreadSpec` SHALL accept optional `combo_hub_id`, `usage_priority` (`os_core::UsagePriority`), `usage_priority_explicit`, and `pinned_pool_id` and persist them atomically.

#### Scenario: Pinned track switch requires explicit unpin_pool
- **WHEN** a thread pinned to `pool-a` calls `switch_track` targeting `pool-b` with `unpin_pool = None` or `Some(false)`
- **THEN** `switch_track` returns `Conflict` without altering `pinned_pool_id` or `track_json`, whereas calling with `unpin_pool = Some(true)` atomically clears the pin, resets `usage_priority` to `Matrix` (`usage_priority_explicit = true`), and updates both SQLite and runtime cache (and `unpin_pool = Some(true)` also clears the pin on compatible targets)

### Requirement: Typed Adaptive Failure Classification
`os-runtime` SHALL distinguish pre-claim candidate rejection (`DriverFailure::ClaimFailed`) from executed endpoint failures (`DriverFailure::Attempted`) so a CLI claim miss never excludes a previously healthy API endpoint during adaptive failover.

#### Scenario: CLI pre-claim miss leaves prior healthy API endpoint eligible
- **WHEN** an adaptive pool chain proposes a CLI candidate whose `PoolRouter::acquire` rejects pre-claim with `NoHealthyEndpoint`
- **THEN** failover excludes only the rejected CLI endpoint and leaves healthy API endpoints in the pool chain eligible for rotation
