# video-media-driver-port Specification

## Purpose

Enables direct media generation (`vw_generate_image`, `vw_generate_video`), sentence-level voice synthesis (`vw_synthesize_voice`), and recent media job telemetry access through `TauriVideoStudioAdapter` and `TauriCodeStudioAdapter` dynamic track derivation. Browser-preview adapter fallbacks (`previewVideoPort`, `ExternalSeedCodeAdapter`) are removed: outside the Tauri kernel, unconnected `Unconnected*Adapter` implementations fail closed with `TauriRuntimeRequiredError`.

## Requirements

### Requirement: Video Studio TTS and Media Generation Port
`TauriVideoStudioAdapter` SHALL declare `capabilities.ttsSynthesis = true`, invoke `vw_synthesize_voice` via `studio_call_tool` in `synthesizeVoice`, expose `generateImage` (`vw_generate_image`), `generateVideo` (`vw_generate_video`), and `listRecentMediaJobs`, and never hardcode `'pool_api_sticky'` when hydrating sessions. No fake TTS or media-generation preview adapter MAY exist; when the Tauri kernel is absent, the unconnected adapter (`UnconnectedVideoAdapter`) MUST fail closed with `TauriRuntimeRequiredError` instead of synthesizing fake media states.

#### Scenario: Voice synthesis via vw_synthesize_voice
- **WHEN** `TauriVideoStudioAdapter.synthesizeVoice` is called with a valid studio context and `.voice.json` path
- **THEN** it invokes `studio_call_tool` with `name: 'vw_synthesize_voice'` and returns `{ supported: true, ... }` with the updated `VoiceDocument` when provided

#### Scenario: Fail-closed unconnected video adapter without the kernel
- **WHEN** the video studio port is entered while `!hasTauriKernel()`
- **THEN** `UnconnectedVideoAdapter` rejects TTS synthesis and media generation with `TauriRuntimeRequiredError` and no fake preview data, fake TTS, or preview adapter (`previewVideoPort`) participates in the runtime

### Requirement: Dynamic Default Track in Code Studio Port
`TauriCodeStudioAdapter` SHALL derive its default `ExecutionTrack` dynamically from provided `getDefaultTrack`, `defaultTrack`, or live `endpoints`/`roleRoutes` (defaulting to `'adaptive'` instead of hardcoded `'native'` / `'pool_api_sticky'` / `'gpt-5.4'`). Fake seeded code adapters (`ExternalSeedCodeAdapter`) MUST NOT exist; the unconnected code adapter fails closed identically.

#### Scenario: Code adapter default thread creation without hardcoded native track
- **WHEN** `TauriCodeStudioAdapter` creates a thread without an explicit `defaultTrack`
- **THEN** the emitted `ExecutionTrack` uses dynamic endpoint/route derivation or `'adaptive'` rather than hardcoded `'pool_api_sticky'` and `'gpt-5.4'`

#### Scenario: Fail-closed unconnected code adapter without the kernel
- **WHEN** the code studio port is entered while `!hasTauriKernel()`
- **THEN** the unconnected code adapter rejects thread operations with `TauriRuntimeRequiredError` and no `ExternalSeedCodeAdapter` fake seeded adapter exists in `apps/web/src/`
