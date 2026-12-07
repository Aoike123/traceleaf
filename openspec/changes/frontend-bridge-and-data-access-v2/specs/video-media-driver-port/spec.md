# Spec Delta: video-media-driver-port

## Purpose

Enables direct media generation (`vw_generate_image`, `vw_generate_video`), sentence-level voice synthesis (`vw_synthesize_voice`), and recent media job telemetry access through `TauriVideoStudioAdapter` and `TauriCodeStudioAdapter` dynamic track derivation.

## ADDED Requirements

### Requirement: Video Studio TTS and Media Generation Port
`TauriVideoStudioAdapter` SHALL declare `capabilities.ttsSynthesis = true`, invoke `vw_synthesize_voice` via `studio_call_tool` in `synthesizeVoice`, expose `generateImage` (`vw_generate_image`), `generateVideo` (`vw_generate_video`), and `listRecentMediaJobs`, and never hardcode `'pool_api_sticky'` when hydrating sessions.

#### Scenario: Voice synthesis via vw_synthesize_voice
- **WHEN** `TauriVideoStudioAdapter.synthesizeVoice` is called with a valid studio context and `.voice.json` path
- **THEN** it invokes `studio_call_tool` with `name: 'vw_synthesize_voice'` and returns `{ supported: true, ... }` with the updated `VoiceDocument` when provided

### Requirement: Dynamic Default Track in Code Studio Port
`TauriCodeStudioAdapter` SHALL derive its default `ExecutionTrack` dynamically from provided `getDefaultTrack`, `defaultTrack`, or live `endpoints`/`roleRoutes` (defaulting to `'adaptive'` instead of hardcoded `'native'` / `'pool_api_sticky'` / `'gpt-5.4'`).

#### Scenario: Code adapter default thread creation without hardcoded native track
- **WHEN** `TauriCodeStudioAdapter` creates a thread without an explicit `defaultTrack`
- **THEN** the emitted `ExecutionTrack` uses dynamic endpoint/route derivation or `'adaptive'` rather than hardcoded `'pool_api_sticky'` and `'gpt-5.4'`
