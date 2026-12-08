use super::harness::*;
use super::*;
use crate::VoiceAssetSample;
use serde_json::Value;
use std::{
    fs,
    sync::{Arc, atomic::Ordering},
};

#[tokio::test]
async fn vw_synthesize_voice_uses_managed_timbre_real_wav_duration_and_atomic_voice_json() {
    let wav = minimal_pcm_wav(16_000, 4_000); // exact 0.25s
    let wav_for_server = wav.clone();
    let (base_url, server_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/audio/speech") {
            return (200, "audio/wav", wav_for_server.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-media-voice".into(),
            pool_id: "pool_media_voice".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-voice".into(),
            models: vec!["gpt-4o-mini-tts".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));
    let telemetry = Arc::new(MockTelemetryStore::default());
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
        .with_telemetry_store(telemetry.clone())
        .with_voice_resolver(resolver)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let timbre = format!("m_{}", "a".repeat(32));
    let voice_doc = json!({
        "version": 1,
        "title": "Narration",
        "voice": timbre,
        "sentences": [
            { "id": "s1", "text": "Line one.", "state": "empty" },
            { "id": "s2", "text": "Line two.", "state": "empty" }
        ],
        "audio": Value::Null,
        "updatedAt": "2026-12-07T00:00:00Z"
    });
    fs::write(
        root.join("narration.voice.json"),
        serde_json::to_string_pretty(&voice_doc).unwrap(),
    )
    .unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    let snapshot =
        studio_video::tools::read_voice_sentence_snapshot(&root, "narration.voice.json", "s1")
            .unwrap();
    let voice_call = |text: &str, key: &str| ToolCall {
        call_id: "tts-1".into(),
        name: "vw_synthesize_voice".into(),
        arguments: json!({"path":"narration.voice.json","sentence_id":"s1","text":text,"format":"wav",
            "idempotency_key":key,"expected_doc_rev":snapshot.doc_rev}),
    };
    let res1 = bridge
        .call_tool(&session, voice_call("Line one.", "tts-key"))
        .await
        .unwrap();
    assert!(res1.ok, "{:?}", res1.content);
    assert_eq!(res1.content[0]["duration_sec"], json!(0.25));

    let replay = bridge
        .call_tool(&session, voice_call("Line one.", "tts-key"))
        .await
        .unwrap();
    assert!(replay.ok, "{:?}", replay.content);
    assert_eq!(replay.content[0]["replayed"], true);
    assert_eq!(replay.content[0]["job_id"], res1.content[0]["job_id"]);
    assert!(replay.wrote_targets.is_empty());
    let changed = bridge
        .call_tool(&session, voice_call("Different text.", "tts-key"))
        .await
        .unwrap();
    assert!(
        changed.content[0]["error"]
            .as_str()
            .unwrap()
            .contains("fingerprint mismatch")
    );
    let stale = bridge
        .call_tool(&session, voice_call("Line one.", "new-key"))
        .await
        .unwrap();
    assert!(
        stale.content[0]["error"]
            .as_str()
            .unwrap()
            .contains("revision conflict")
    );

    let res2 = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-2".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s2",
                    "text": "Line two.",
                    "format": "wav"
                }),
            },
        )
        .await
        .unwrap();
    assert!(res2.ok, "{:?}", res2.content);

    let updated: Value =
        serde_json::from_str(&fs::read_to_string(root.join("narration.voice.json")).unwrap())
            .unwrap();
    let expected_sha = studio_video::tools::hash::sha256_hex(&wav);
    let f1 = updated["sentences"][0]["audio"]["file"].as_str().unwrap();
    let f2 = updated["sentences"][1]["audio"]["file"].as_str().unwrap();
    assert_ne!(f1, f2);
    assert_eq!(f1, format!("narration_audio/s1.{}.wav", &expected_sha[..8]));
    assert_eq!(f2, format!("narration_audio/s2.{}.wav", &expected_sha[..8]));
    assert_eq!(updated.as_object().unwrap().len(), 6);
    assert_eq!(updated["sentences"][0]["state"], json!("ready"));
    assert_eq!(updated["sentences"][1]["state"], json!("ready"));
    assert_eq!(updated["sentences"][0]["audio"]["duration"], json!(0.25));
    assert_eq!(
        updated["sentences"][0]["audio"]["sha256"],
        json!(expected_sha)
    );
    assert_eq!(
        updated["sentences"][1]["audio"]["sha256"],
        json!(expected_sha)
    );
    assert_eq!(
        updated["sentences"][0]["audio"]["sampleRate"],
        json!(16_000)
    );

    let jobs = telemetry.media_jobs.lock().unwrap();
    assert_eq!(jobs.len(), 2);
    assert!(
        jobs.iter()
            .all(|j| j.pack == "voice" && j.status == "completed")
    );

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn vw_synthesize_voice_supports_mp3_and_preflight_blocks_missing_sentence() {
    use std::sync::atomic::AtomicUsize;

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_srv = calls.clone();
    // 10 frames of MPEG-1 Layer III, 128 kbps, 44100 Hz (0.261s).
    let mut mp3 = Vec::new();
    for _ in 0..10 {
        mp3.extend_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        mp3.resize(mp3.len() + 417 - 4, 0);
    }
    let mp3_for_server = mp3.clone();

    let (base_url, server_task) = spawn_http_double(move |_method, path| {
        if path.ends_with("/audio/speech") {
            calls_srv.fetch_add(1, Ordering::SeqCst);
            return (200, "audio/mpeg", mp3_for_server.clone());
        }
        (404, "text/plain", b"not found".to_vec())
    })
    .await;

    let router = Arc::new(os_pool::ManagedPoolRouter::new(vec![
        os_pool::PoolEndpoint {
            id: "ep-media-voice-mp3".into(),
            pool_id: "pool_media_voice_mp3".into(),
            endpoint_kind: os_pool::EndpointKind::MediaDriver {
                driver_id: "openai-compatible".into(),
                base_url: Some(base_url),
            },
            credential_ref: "cred-voice".into(),
            models: vec!["gpt-4o-mini-tts".into()],
            weight: 100,
            max_concurrency: 2,
            enabled: true,
        },
    ]));
    let telemetry = Arc::new(MockTelemetryStore::default());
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
        .with_telemetry_store(telemetry)
        .with_voice_resolver(resolver)
        .with_http_config(studio_video_drivers::HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        });

    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let timbre = format!("m_{}", "b".repeat(32));
    let voice_doc = json!({
        "version": 1,
        "title": "Narration",
        "voice": timbre,
        "sentences": [{ "id": "s1", "text": "Line one.", "state": "empty" }],
        "audio": Value::Null,
        "updatedAt": "2026-12-07T00:00:00Z"
    });
    fs::write(
        root.join("narration.voice.json"),
        serde_json::to_string_pretty(&voice_doc).unwrap(),
    )
    .unwrap();

    let mut session = ctx();
    session.root_path = root.clone();

    // Missing sentence_id fails pre-flight before hitting HTTP endpoint.
    let bad = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-missing".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "nonexistent",
                    "text": "Line."
                }),
            },
        )
        .await
        .unwrap();
    assert!(!bad.ok);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Format omitted: driver defaults to MP3, filename switches cleanly to `.mp3`.
    let res = bridge
        .call_tool(
            &session,
            ToolCall {
                call_id: "tts-mp3".into(),
                name: "vw_synthesize_voice".into(),
                arguments: json!({
                    "path": "narration.voice.json",
                    "sentence_id": "s1",
                    "text": "Line one."
                }),
            },
        )
        .await
        .unwrap();
    assert!(res.ok, "{:?}", res.content);
    let expected_sha = studio_video::tools::hash::sha256_hex(&mp3);
    let expected_rel = format!("narration_audio/s1.{}.mp3", &expected_sha[..8]);
    assert_eq!(res.content[0]["output_rel_path"], expected_rel);
    assert_eq!(res.content[0]["duration_sec"], json!(0.261));
    let updated: Value =
        serde_json::from_str(&fs::read_to_string(root.join("narration.voice.json")).unwrap())
            .unwrap();
    assert_eq!(
        updated["sentences"][0]["audio"]["file"],
        json!(expected_rel)
    );
    assert_eq!(
        updated["sentences"][0]["audio"]["sha256"],
        json!(expected_sha)
    );
    assert_eq!(
        updated["sentences"][0]["audio"]["sampleRate"],
        json!(44_100)
    );

    server_task.abort();
    fs::remove_dir_all(&root).unwrap();
}
