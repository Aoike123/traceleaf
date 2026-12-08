use super::harness::*;
use super::*;
use crate::VoiceAssetSample;
use serde_json::Value;
use std::{
    fs,
    sync::{Arc, atomic::Ordering},
};

#[tokio::test]
async fn tts_rejects_alias_paths_pre_http_and_stale_rev_mid_flight_and_uses_capability() {
    use std::sync::atomic::AtomicUsize;

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let voice_file = root.join("script.voice.json");
    let wav = minimal_pcm_wav(16_000, 4_000);
    let wav_srv = wav.clone();

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let mutate_on_hit = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mutate_srv = mutate_on_hit.clone();
    let voice_file_srv = voice_file.clone();

    let (base_url, server_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/audio/speech") {
            hits_srv.fetch_add(1, Ordering::SeqCst);
            if mutate_srv.load(Ordering::SeqCst) {
                let current = fs::read_to_string(&voice_file_srv).unwrap();
                let mutated = current.replace("Line one.", "Line one edited mid-flight.");
                fs::write(&voice_file_srv, mutated).unwrap();
            }
            return (200, "audio/wav", wav_srv.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;

    // OpenRouter uses PresetVoice capability (no VoiceAssetResolver needed, no hardcoded string branching).
    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-or-tts".into(),
            pool_id: "pool_or_tts".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openrouter".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-or".into(),
            models: vec!["openai/gpt-4o-mini-tts".into()],
            weight: 100,
            max_concurrency: 1,
            enabled: true,
        },
    ]));
    let telemetry = Arc::new(MockTelemetryStore::default());
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router.clone())
        .with_telemetry_store(telemetry)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let voice_doc = json!({
        "version": 1,
        "title": "TTS Guards",
        "voice": Value::Null,
        "sentences": [{ "id": "s1", "text": "Line one.", "state": "empty" }],
        "audio": Value::Null,
        "updatedAt": "2026-12-07T00:00:00Z"
    });
    fs::write(
        &voice_file,
        serde_json::to_string_pretty(&voice_doc).unwrap(),
    )
    .unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    // 1. Same path & alias rejection MUST happen BEFORE billing/HTTP.
    for alias in ["script.voice.json", "./script.voice.json"] {
        let alias_err = bridge
            .call_tool(
                &session,
                ToolCall {
                    call_id: "tts-alias".into(),
                    name: "vw_synthesize_voice".into(),
                    arguments: json!({
                        "path": "script.voice.json",
                        "sentence_id": "s1",
                        "text": "Line one.",
                        "output_rel_path": alias
                    }),
                },
            )
            .await
            .unwrap();
        assert!(!alias_err.ok);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    // 2. Stale sentence text rejected BEFORE billing/HTTP.
    let stale_pre = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-stale-pre".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "script.voice.json",
                    "sentence_id": "s1",
                    "text": "Outdated text"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!stale_pre.ok);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // 3. Mid-flight .voice.json mutation rejected at commit without writing audio or corrupting .voice.json.
    mutate_on_hit.store(true, Ordering::SeqCst);
    let mid_conflict = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-mid-conflict".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "script.voice.json",
                    "sentence_id": "s1",
                    "text": "Line one.",
                    "output_rel_path": "audio/s1.wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!mid_conflict.ok);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(!root.join("audio/s1.wav").exists());

    let alerts = router.ambiguous_alerts().unwrap();
    assert_eq!(alerts.len(), 1);
    assert!(router.resolve_ambiguous(&alerts[0].job_id));

    // 4. Matching updated sentence succeeds via PresetVoice capability without VoiceAssetResolver.
    mutate_on_hit.store(false, Ordering::SeqCst);
    let ok = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-ok".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "script.voice.json",
                    "sentence_id": "s1",
                    "text": "Line one edited mid-flight.",
                    "output_rel_path": "audio/s1.wav",
                    "format": "wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(ok.ok, "{:?}", ok.content);
    let written_rel = ok.content[0]["output_rel_path"].as_str().unwrap();
    assert!(written_rel.starts_with("audio/s1."));
    assert!(written_rel.ends_with(".wav"));
    assert_eq!(fs::read(root.join(written_rel)).unwrap(), wav);

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn voice_synthesis_validates_capabilities_pre_http_and_versions_audio_on_resynthesis() {
    use std::sync::atomic::AtomicUsize;

    let hit_count = Arc::new(AtomicUsize::new(0));
    let synth_call = Arc::new(AtomicUsize::new(0));
    let wav1 = minimal_pcm_wav(16_000, 4000);
    let wav2 = minimal_pcm_wav(16_000, 8000);
    let wav1_srv = wav1.clone();
    let wav2_srv = wav2.clone();
    let hit_count_srv = hit_count.clone();
    let synth_call_srv = synth_call.clone();

    let (base_url, server_task) = spawn_http_double(move |_method, _path| {
        hit_count_srv.fetch_add(1, Ordering::SeqCst);
        let n = synth_call_srv.fetch_add(1, Ordering::SeqCst);
        let audio = if n == 0 {
            wav1_srv.clone()
        } else {
            wav2_srv.clone()
        };
        (200, "audio/wav", audio)
    })
    .await;

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-tts".into(),
            pool_id: "pool_tts".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-tts".into(),
            models: vec!["gpt-4o-mini-tts".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));

    let resolver = Arc::new(MockVoiceResolver {
        sample: VoiceAssetSample {
            mime: "audio/wav".into(),
            data: minimal_pcm_wav(16_000, 1_600),
            transcript: Some("reference line".into()),
            preset_id: None,
        },
    });
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router)
        .with_telemetry_store(Arc::new(MockTelemetryStore::default()))
        .with_voice_resolver(resolver)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let timbre = format!("m_{}", "a".repeat(32));
    fs::write(
        root.join("narration.voice.json"),
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "title": "Narration",
            "voice": timbre,
            "sentences": [
                { "id": "s1", "text": "First version.", "state": "empty" }
            ],
            "audio": Value::Null,
            "updatedAt": "2026-12-07T00:00:00Z"
        }))
        .unwrap(),
    )
    .unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    // Unsupported format must be rejected BEFORE any upstream HTTP request.
    let bad_fmt = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-bad-fmt".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s1",
                    "text": "First version.",
                    "format": "ogg"
                }),
            },
        )
        .await
        .unwrap();
    assert!(!bad_fmt.ok);
    assert_eq!(hit_count.load(Ordering::SeqCst), 0);

    // First synthesis writes versioned wav1.
    let res1 = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-v1".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s1",
                    "text": "First version.",
                    "format": "wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(res1.ok, "{:?}", res1.content);
    let rel1 = res1.content[0]["output_rel_path"]
        .as_str()
        .unwrap()
        .to_owned();

    // Second synthesis writes distinct versioned wav2 while preserving wav1 on disk.
    let res2 = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-v2".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s1",
                    "text": "First version.",
                    "format": "wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(res2.ok, "{:?}", res2.content);
    let rel2 = res2.content[0]["output_rel_path"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(rel1, rel2);
    assert_eq!(fs::read(root.join(&rel1)).unwrap(), wav1);
    assert_eq!(fs::read(root.join(&rel2)).unwrap(), wav2);

    let updated: Value =
        serde_json::from_str(&fs::read_to_string(root.join("narration.voice.json")).unwrap())
            .unwrap();
    assert_eq!(updated["sentences"][0]["audio"]["file"], json!(rel2));

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn voice_synthesis_rejects_unsupported_format_direct_and_via_provider_options_before_http() {
    use std::sync::atomic::AtomicUsize;

    let hit_count = Arc::new(AtomicUsize::new(0));
    let hit_count_srv = hit_count.clone();
    let (base_url, server_task) = spawn_http_double(move |_method, _path| {
        hit_count_srv.fetch_add(1, Ordering::SeqCst);
        (200, "audio/wav", minimal_pcm_wav(16_000, 4000))
    })
    .await;

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-tts-fmt".into(),
            pool_id: "pool_tts_fmt".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-tts-fmt".into(),
            models: vec!["gpt-4o-mini-tts".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));

    let resolver = Arc::new(MockVoiceResolver {
        sample: VoiceAssetSample {
            mime: "audio/wav".into(),
            data: minimal_pcm_wav(16_000, 1_600),
            transcript: Some("ref".into()),
            preset_id: None,
        },
    });
    let bridge = VideoStudioBridge::new(config(1))
        .with_pool_router(router)
        .with_telemetry_store(Arc::new(MockTelemetryStore::default()))
        .with_voice_resolver(resolver)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let timbre = format!("m_{}", "b".repeat(32));
    fs::write(
        root.join("narration.voice.json"),
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "title": "Narration",
            "voice": timbre,
            "sentences": [
                { "id": "s1", "text": "Hello world.", "state": "empty" }
            ],
            "audio": Value::Null,
            "updatedAt": "2026-12-07T00:00:00Z"
        }))
        .unwrap(),
    )
    .unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    // Direct `flac` and `provider_options` `response_format: flac` must BOTH fail with 0 HTTP POSTs.
    for (call_id, args) in [
        (
            "tts-flac-direct",
            json!({
                "path": "narration.voice.json",
                "sentence_id": "s1",
                "text": "Hello world.",
                "format": "flac"
            }),
        ),
        (
            "tts-flac-provider-opts",
            json!({
                "path": "narration.voice.json",
                "sentence_id": "s1",
                "text": "Hello world.",
                "provider_options": { "response_format": "flac" }
            }),
        ),
    ] {
        let res = bridge
            .call_tool(
                &session,
                ToolCall {
                    call_id: call_id.into(),
                    name: "vw_synthesize_voice".into(),
                    arguments: args,
                },
            )
            .await
            .unwrap();
        assert!(
            !res.ok,
            "{call_id} must fail before billing: {:?}",
            res.content
        );
    }
    assert_eq!(
        hit_count.load(Ordering::SeqCst),
        0,
        "unsupported TTS formats must send 0 HTTP POSTs"
    );

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}
