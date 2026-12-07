# Spec Delta: adaptive-track-resolution

## Purpose

Provides pure, deterministic 5-layer track/model/route/effort resolution, thread streaming state transitions, and kernel message mapping decoupled from React UI components.

## ADDED Requirements

### Requirement: Dynamic 5-Layer Track, Model, and Route Resolution
The track resolution module SHALL derive available models from live `pool_endpoints` and `combo_hubs` (never hardcoded static model lists), resolve protocol-compatible pools via `resolveRoute`, clamp reasoning effort onto `EFFORT_LADDER` via `clampEffort`, resolve `Thread > Employee > Method > Global` scope cascades with `missing_combo_hub` fallback and `auto_substitute` (`↪ 替补`) metadata, and construct `ExecutionTrack` (`'adaptive' | 'native' | 'external_cli'`) dynamically.

#### Scenario: Effort clamping across track switches
- **WHEN** `clampEffort` receives `'Max'` or `'xhigh'` for a target track/model capped at `'high'` or `'medium'`
- **THEN** it clamps the effort down to the supported ceiling without throwing a validation error and records `clampedFrom` / `clampedTo`

#### Scenario: Protocol-compatible route resolution without hardcoded pools
- **WHEN** `resolveRoute` selects a track/pool from live `endpoints` and `roleRoutes`
- **THEN** it picks a protocol-compatible enabled endpoint (matching `desiredModel` if present) and returns an explicit Chinese error when no protocol-compatible pool exists rather than falling back to `'pool_api_sticky'`

### Requirement: Pure Thread Streaming Reducer and Kernel Message Mapper
The thread streaming hook (`useThreadStreaming.ts` `<= 450` lines) SHALL delegate pure message/thread/ack transitions to `threadStreamingReducer.ts` and kernel message/track formatting (`formatTrackLabel` including `'adaptive'`) to `kernelMessageMapper.ts`, while re-exporting all existing public symbols (`resolveCodeWorkspaceId`, `selectScopedThread`, `toThreadRecord`, `reconcileTurnMessage`, `reconcileTurnAckMessages`, `mergeScopedTelemetryOverview`).

#### Scenario: Adaptive track label formatting
- **WHEN** `formatTrackLabel` receives an `ExecutionTrack` with `track: 'adaptive'`
- **THEN** it formats a plain creator Chinese label prefixed with `自适应轮转 ·` using the model or first pool in `pool_chain`
