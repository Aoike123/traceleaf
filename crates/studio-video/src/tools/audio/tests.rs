use super::*;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

fn scratch_dir() -> std::path::PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let dir = std::env::temp_dir().join(format!(
        "meridian-audio-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn pcm_wav(sample_rate: u32, data_bytes: u32) -> Vec<u8> {
    let byte_rate = sample_rate * 2;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    out.resize(44 + data_bytes as usize, 0);
    out
}

#[test]
fn wav_and_mp3_duration_and_sample_rate_inspection() {
    let wav = pcm_wav(16_000, 16_000); // 0.5s
    assert_eq!(inspect_audio_duration(&wav), Some(0.5));
    assert_eq!(inspect_audio_sample_rate(&wav), Some(16_000));

    // Tiny valid WAV (<0.5ms) still reports non-zero 0.001s so schema validation passes.
    let tiny_wav = pcm_wav(48_000, 2);
    assert_eq!(inspect_audio_duration(&tiny_wav), Some(0.001));

    // MPEG-1 Layer III, 128 kbps (index 9), 44100 Hz (index 0), no padding:
    // frame_len = 144 * 128000 / 44100 = 417 bytes, 1152/44100 = 0.0261224s per frame.
    // 10 frames = 0.261s.
    let frame_hdr = [0xff, 0xfb, 0x90, 0x00];
    let mut cbr_mp3 = Vec::new();
    for _ in 0..10 {
        cbr_mp3.extend_from_slice(&frame_hdr);
        cbr_mp3.resize(cbr_mp3.len() + 417 - 4, 0);
    }
    assert_eq!(inspect_audio_duration(&cbr_mp3), Some(0.261));
    assert_eq!(inspect_audio_sample_rate(&cbr_mp3), Some(44_100));

    // ID3v2 + Xing VBR header reporting 100 frames (100 * 1152 / 44100 = 2.612s).
    let mut xing_mp3 = Vec::new();
    xing_mp3.extend_from_slice(b"ID3\x03\x00\x00\x00\x00\x00\x04");
    xing_mp3.extend_from_slice(b"TIT2");
    let mut frame = vec![0u8; 417];
    frame[..4].copy_from_slice(&frame_hdr);
    let xing_off = 4 + 32;
    frame[xing_off..xing_off + 4].copy_from_slice(b"Xing");
    frame[xing_off + 4..xing_off + 8].copy_from_slice(&1u32.to_be_bytes());
    frame[xing_off + 8..xing_off + 12].copy_from_slice(&100u32.to_be_bytes());
    xing_mp3.extend_from_slice(&frame);
    assert_eq!(inspect_audio_duration(&xing_mp3), Some(2.612));
    assert_eq!(inspect_audio_sample_rate(&xing_mp3), Some(44_100));

    assert_eq!(inspect_audio_duration(b"not-audio"), None);
    assert_eq!(inspect_audio_sample_rate(b"not-audio"), None);
}

#[test]
fn write_voice_synthesis_update_clears_stale_fields_and_preserves_six_key_schema() {
    let root = scratch_dir();
    let wav = pcm_wav(24_000, 24_000);
    let (audio_rel, digest) = atomic_write_workspace_bytes(&root, "audio/s1.wav", &wav).unwrap();
    assert_eq!(audio_rel, "audio/s1.wav");
    assert_eq!(digest, sha256_hex(&wav));

    let old_sha = sha256_hex(b"old-audio");
    let voice_doc = json!({
        "version": 1,
        "title": "Test",
        "voice": Value::Null,
        "sentences": [{
            "id": "s1",
            "text": "Hello",
            "state": "failed",
            "error": "previous timeout",
            "audio": {
                "file": "audio/old_s1.wav",
                "duration": 10.0,
                "sha256": old_sha
            },
            "recognized": "old words",
            "diff": [{"op": "equal", "text": "old"}],
            "words": [{"text": "old", "start": 0.0, "end": 9.5}]
        }],
        "audio": Value::Null,
        "updatedAt": "2026-12-07T00:00:00Z"
    });
    fs::write(
        root.join("script.voice.json"),
        serde_json::to_string_pretty(&voice_doc).unwrap(),
    )
    .unwrap();

    let updated = write_voice_synthesis_update(
        &root,
        "script.voice.json",
        "s1",
        &audio_rel,
        0.5,
        &digest,
        Some(24_000),
    )
    .unwrap();
    let s1 = &updated["sentences"][0];
    assert_eq!(s1["state"], "ready");
    assert_eq!(s1["audio"]["file"], "audio/s1.wav");
    assert_eq!(s1["audio"]["duration"], 0.5);
    assert_eq!(s1["audio"]["sha256"], digest);
    assert_eq!(s1["audio"]["sampleRate"], 24_000);
    assert!(s1.get("error").is_none());
    assert!(s1.get("recognized").is_none());
    assert!(s1.get("diff").is_none());
    assert!(s1.get("words").is_none());
    assert_eq!(updated.as_object().unwrap().len(), 6);

    assert!(
        write_voice_synthesis_update(
            &root,
            "script.voice.json",
            "missing",
            &audio_rel,
            0.5,
            &digest,
            None,
        )
        .is_err()
    );
    assert!(
        write_voice_synthesis_update(
            &root,
            "script.voice.json",
            "s1",
            &audio_rel,
            0.0,
            &digest,
            None,
        )
        .is_err()
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn audio_commit_rejects_alias_paths_and_stale_sentence_revisions() {
    let root = scratch_dir();
    let wav = pcm_wav(24_000, 24_000);
    let voice_doc = json!({
        "version": 1,
        "title": "Alias & Rev Test",
        "voice": Value::Null,
        "sentences": [
            {
                "id": "s1",
                "text": "First line",
                "state": "empty",
                "audio": Value::Null
            },
            {
                "id": "s2",
                "text": "Second line",
                "state": "empty",
                "audio": Value::Null
            }
        ],
        "audio": Value::Null,
        "updatedAt": "2026-12-07T00:00:00Z"
    });
    let voice_rel = "sub/script.voice.json";
    fs::create_dir_all(root.join("sub")).unwrap();
    let initial_text = format!("{}\n", serde_json::to_string_pretty(&voice_doc).unwrap());
    fs::write(root.join(voice_rel), &initial_text).unwrap();

    let snap = read_voice_sentence_snapshot(&root, voice_rel, "s1").unwrap();
    assert_eq!(snap.sentence_text, "First line");

    // Reject identical and aliased output paths before writing audio or touching .voice.json.
    let aliases = [
        "sub/script.voice.json",
        "./sub/script.voice.json",
        "sub//script.voice.json",
        "sub\\script.voice.json",
        #[cfg(windows)]
        "SUB/SCRIPT.VOICE.JSON",
    ];
    for alias in aliases {
        assert!(
            ensure_distinct_voice_audio_paths(&root, voice_rel, alias).is_err(),
            "expected alias rejection for {alias}"
        );
        assert!(
            commit_voice_synthesis_bytes(
                &root,
                voice_rel,
                "s1",
                alias,
                &wav,
                VoiceSentenceGuard {
                    expected_text: &snap.sentence_text,
                    expected_doc_rev: &snap.doc_rev,
                },
            )
            .is_err(),
            "expected commit_voice_synthesis_bytes alias rejection for {alias}"
        );
        assert!(
            write_voice_synthesis_update(
                &root,
                voice_rel,
                "s1",
                alias,
                0.5,
                &sha256_hex(&wav),
                Some(24_000),
            )
            .is_err(),
            "expected write_voice_synthesis_update alias rejection for {alias}"
        );
    }
    assert_eq!(
        fs::read_to_string(root.join(voice_rel)).unwrap(),
        initial_text
    );

    // Reject empty or unrecognized audio before touching disk.
    assert!(
        commit_voice_synthesis_bytes(
            &root,
            voice_rel,
            "s1",
            "audio/s1.wav",
            b"",
            VoiceSentenceGuard {
                expected_text: &snap.sentence_text,
                expected_doc_rev: &snap.doc_rev,
            },
        )
        .is_err()
    );
    assert!(
        commit_voice_synthesis_bytes(
            &root,
            voice_rel,
            "s1",
            "audio/s1.wav",
            b"not-valid-audio",
            VoiceSentenceGuard {
                expected_text: &snap.sentence_text,
                expected_doc_rev: &snap.doc_rev,
            },
        )
        .is_err()
    );
    assert!(!root.join("audio/s1.wav").exists());

    // Reject stale sentence text or stale doc_rev before updating .voice.json.
    assert!(matches!(
        commit_voice_synthesis_bytes(
            &root,
            voice_rel,
            "s1",
            "audio/s1.wav",
            &wav,
            VoiceSentenceGuard {
                expected_text: "Edited line",
                expected_doc_rev: &snap.doc_rev,
            },
        ),
        Err(ToolError::Conflict(_))
    ));
    assert!(!root.join("audio/s1.wav").exists());

    // Happy path commit writes synced audio and advances .voice.json.
    let committed = commit_voice_synthesis_bytes(
        &root,
        voice_rel,
        "s1",
        "audio/s1.wav",
        &wav,
        VoiceSentenceGuard {
            expected_text: &snap.sentence_text,
            expected_doc_rev: &snap.doc_rev,
        },
    )
    .unwrap();
    assert_eq!(committed.audio_rel_path, "audio/s1.wav");
    assert_eq!(committed.document["sentences"][0]["state"], "ready");
    assert_ne!(committed.doc_rev, snap.doc_rev);
    assert_eq!(fs::read(root.join("audio/s1.wav")).unwrap(), wav);

    // Reusing the old `snap.doc_rev` for s2 fails with Conflict (stale doc_rev).
    let (s2_audio_rel, s2_sha) = atomic_write_workspace_bytes(&root, "audio/s2.wav", &wav).unwrap();
    assert!(matches!(
        commit_voice_synthesis_update(
            &root,
            voice_rel,
            "s2",
            &s2_audio_rel,
            0.5,
            &s2_sha,
            Some(24_000),
            VoiceSentenceGuard {
                expected_text: "Second line",
                expected_doc_rev: &snap.doc_rev,
            },
        ),
        Err(ToolError::Conflict(_))
    ));

    // Mismatched audio sha256 fails cleanly.
    let s2_snap = read_voice_sentence_snapshot(&root, voice_rel, "s2").unwrap();
    assert!(matches!(
        commit_voice_synthesis_update(
            &root,
            voice_rel,
            "s2",
            &s2_audio_rel,
            0.5,
            &sha256_hex(b"wrong-bytes"),
            Some(24_000),
            VoiceSentenceGuard {
                expected_text: &s2_snap.sentence_text,
                expected_doc_rev: &s2_snap.doc_rev,
            },
        ),
        Err(ToolError::Conflict(_))
    ));

    // Valid snapshot succeeds.
    let s2_updated = commit_voice_synthesis_update(
        &root,
        voice_rel,
        "s2",
        &s2_audio_rel,
        0.5,
        &s2_sha,
        Some(24_000),
        VoiceSentenceGuard {
            expected_text: &s2_snap.sentence_text,
            expected_doc_rev: &s2_snap.doc_rev,
        },
    )
    .unwrap();
    assert_eq!(s2_updated["sentences"][1]["state"], "ready");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn resynthesis_creates_versioned_immutable_file_and_blocks_physical_path_collisions() {
    let root = scratch_dir();
    let voice_rel = "script.voice.json";
    let initial = json!({
        "version": 1,
        "title": "Narration",
        "voice": Value::Null,
        "sentences": [
            { "id": "s1", "text": "Line one", "state": "empty" },
            { "id": "s2", "text": "Line two", "state": "empty" }
        ],
        "audio": Value::Null,
        "updatedAt": "2026-01-01T00:00:00Z"
    });
    fs::write(
        root.join(voice_rel),
        serde_json::to_string_pretty(&initial).unwrap(),
    )
    .unwrap();

    let wav_v1 = pcm_wav(16_000, 16_000);
    let snap1 = read_voice_sentence_snapshot(&root, voice_rel, "s1").unwrap();
    let commit1 = commit_voice_synthesis_bytes(
        &root,
        voice_rel,
        "s1",
        "audio/s1.wav",
        &wav_v1,
        VoiceSentenceGuard {
            expected_text: &snap1.sentence_text,
            expected_doc_rev: &snap1.doc_rev,
        },
    )
    .unwrap();
    assert_eq!(commit1.audio_rel_path, "audio/s1.wav");
    assert_eq!(fs::read(root.join("audio/s1.wav")).unwrap(), wav_v1);

    // Stale CAS fails without overwriting existing active audio.
    let wav_v2 = pcm_wav(24_000, 24_000);
    assert!(matches!(
        commit_voice_synthesis_bytes(
            &root,
            voice_rel,
            "s1",
            "audio/s1.wav",
            &wav_v2,
            VoiceSentenceGuard {
                expected_text: &snap1.sentence_text,
                expected_doc_rev: &snap1.doc_rev,
            },
        ),
        Err(ToolError::Conflict(_))
    ));
    assert_eq!(fs::read(root.join("audio/s1.wav")).unwrap(), wav_v1);

    // Valid re-synthesis writes an immutable versioned file and preserves old active audio.
    let snap2 = read_voice_sentence_snapshot(&root, voice_rel, "s1").unwrap();
    let commit2 = commit_voice_synthesis_bytes(
        &root,
        voice_rel,
        "s1",
        "audio/s1.wav",
        &wav_v2,
        VoiceSentenceGuard {
            expected_text: &snap2.sentence_text,
            expected_doc_rev: &snap2.doc_rev,
        },
    )
    .unwrap();
    assert_ne!(commit2.audio_rel_path, "audio/s1.wav");
    assert!(commit2.audio_rel_path.starts_with("audio/s1."));
    assert_eq!(fs::read(root.join("audio/s1.wav")).unwrap(), wav_v1);
    assert_eq!(
        fs::read(root.join(&commit2.audio_rel_path)).unwrap(),
        wav_v2
    );

    // Explicit versioned commit always uses `<stem>.<hash8>.<ext>`.
    let snap_s2 = read_voice_sentence_snapshot(&root, voice_rel, "s2").unwrap();
    let s2_commit = commit_voice_synthesis_versioned_bytes(
        &root,
        voice_rel,
        "s2",
        "audio/s2.wav",
        &wav_v2,
        VoiceSentenceGuard {
            expected_text: &snap_s2.sentence_text,
            expected_doc_rev: &snap_s2.doc_rev,
        },
    )
    .unwrap();
    assert!(s2_commit.audio_rel_path.starts_with("audio/s2."));

    // Physical collision across sentences (e.g. mixed-case alias to s1's active file) is rejected.
    let snap_s2_again = read_voice_sentence_snapshot(&root, voice_rel, "s2").unwrap();
    let collided = commit_voice_synthesis_bytes(
        &root,
        voice_rel,
        "s2",
        &commit2.audio_rel_path.to_uppercase(),
        &wav_v1,
        VoiceSentenceGuard {
            expected_text: &snap_s2_again.sentence_text,
            expected_doc_rev: &snap_s2_again.doc_rev,
        },
    );
    assert!(
        matches!(collided, Err(ToolError::Conflict(_))),
        "{collided:?}"
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn supported_voice_audio_formats_and_crash_resume_idempotency() {
    assert_eq!(SUPPORTED_VOICE_AUDIO_FORMATS, &["wav", "mp3"]);
    assert!(is_supported_voice_audio_format("wav"));
    assert!(is_supported_voice_audio_format("WAV"));
    assert!(is_supported_voice_audio_format(" mp3 "));
    assert!(!is_supported_voice_audio_format("flac"));
    assert!(!is_supported_voice_audio_format("ogg"));
    assert!(!is_supported_voice_audio_format("aac"));
    assert!(!is_supported_voice_audio_format(""));

    let root = scratch_dir();
    let voice_rel = "script.voice.json";
    let initial = json!({
        "version": 1,
        "title": "Crash Resume",
        "voice": Value::Null,
        "sentences": [
            { "id": "s1", "text": "Line one", "state": "empty" },
            { "id": "s2", "text": "Line two", "state": "empty" }
        ],
        "audio": Value::Null,
        "updatedAt": "2026-01-01T00:00:00Z"
    });
    fs::write(
        root.join(voice_rel),
        format!("{}\n", serde_json::to_string_pretty(&initial).unwrap()),
    )
    .unwrap();

    let wav = pcm_wav(16_000, 16_000);
    let snap1 = read_voice_sentence_snapshot(&root, voice_rel, "s1").unwrap();

    // Simulate crash right after audio file publish and before `.voice.json` update.
    let crash_err = commit_voice_synthesis_bytes_inner(
        &root,
        voice_rel,
        "s1",
        "audio/s1.wav",
        &wav,
        VoiceSentenceGuard {
            expected_text: &snap1.sentence_text,
            expected_doc_rev: &snap1.doc_rev,
        },
        true,
        |audio_abs_path| {
            assert!(audio_abs_path.exists());
            Err(ToolError::Io(std::io::Error::other(
                "simulated crash before .voice.json update",
            )))
        },
    )
    .unwrap_err();
    assert!(crash_err.to_string().contains("simulated crash"));

    // Script is still at `snap1.doc_rev` while versioned audio is already on disk.
    let after_crash_snap = read_voice_sentence_snapshot(&root, voice_rel, "s1").unwrap();
    assert_eq!(after_crash_snap.doc_rev, snap1.doc_rev);

    // Explicit resume completes `.voice.json` update idempotently without duplicating audio.
    let resumed = resume_pending_voice_commit(&root, voice_rel)
        .unwrap()
        .expect("pending journal should resume");
    assert!(resumed.audio_rel_path.starts_with("audio/s1."));
    assert_eq!(resumed.document["sentences"][0]["state"], "ready");
    assert_eq!(
        resumed.document["sentences"][0]["audio"]["file"],
        resumed.audio_rel_path
    );
    assert_eq!(fs::read_dir(root.join("audio")).unwrap().count(), 1);
    assert!(
        resume_pending_voice_commit(&root, voice_rel)
            .unwrap()
            .is_none(),
        "second resume must be an idempotent no-op"
    );

    // Retrying the exact same commit call after a crash between audio publish and `.voice.json`
    // update also resumes idempotently and reuses the published path (no `-v1` duplicate).
    let snap2 = read_voice_sentence_snapshot(&root, voice_rel, "s2").unwrap();
    let crash_err2 = commit_voice_synthesis_bytes_inner(
        &root,
        voice_rel,
        "s2",
        "audio/s2.wav",
        &wav,
        VoiceSentenceGuard {
            expected_text: &snap2.sentence_text,
            expected_doc_rev: &snap2.doc_rev,
        },
        true,
        |_| Err(ToolError::Io(std::io::Error::other("crash s2"))),
    )
    .unwrap_err();
    assert!(crash_err2.to_string().contains("crash s2"));

    let retried = commit_voice_synthesis_versioned_bytes(
        &root,
        voice_rel,
        "s2",
        "audio/s2.wav",
        &wav,
        VoiceSentenceGuard {
            expected_text: &snap2.sentence_text,
            expected_doc_rev: &snap2.doc_rev,
        },
    )
    .unwrap();
    assert!(!retried.audio_rel_path.contains("-v1"));
    assert_eq!(retried.document["sentences"][1]["state"], "ready");
    assert_eq!(fs::read_dir(root.join("audio")).unwrap().count(), 2);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn oversized_voice_doc_and_audio_files_are_rejected_before_allocation() {
    let root = scratch_dir();
    let big_voice = root.join("huge.voice.json");
    let f = fs::File::create(&big_voice).unwrap();
    f.set_len(MAX_JSON_DOC_BYTES + 1).unwrap();
    drop(f);

    let err = read_voice_sentence_snapshot(&root, "huge.voice.json", "s1").unwrap_err();
    assert!(err.to_string().contains("limit"), "{err}");

    let valid_voice = json!({
        "version": 1,
        "title": "Small",
        "voice": Value::Null,
        "sentences": [{ "id": "s1", "text": "Hi", "state": "empty" }],
        "audio": Value::Null,
        "updatedAt": "2026-01-01T00:00:00Z"
    });
    fs::write(
        root.join("small.voice.json"),
        format!("{}\n", serde_json::to_string_pretty(&valid_voice).unwrap()),
    )
    .unwrap();
    let snap = read_voice_sentence_snapshot(&root, "small.voice.json", "s1").unwrap();

    let big_wav = root.join("huge.wav");
    let af = fs::File::create(&big_wav).unwrap();
    af.set_len(MAX_AUDIO_FILE_BYTES + 1).unwrap();
    drop(af);

    let err = commit_voice_synthesis_update(
        &root,
        "small.voice.json",
        "s1",
        "huge.wav",
        1.0,
        &"00".repeat(32),
        Some(16_000),
        VoiceSentenceGuard {
            expected_text: &snap.sentence_text,
            expected_doc_rev: &snap.doc_rev,
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("limit"), "{err}");

    let err = verify_written_audio_on_disk(&big_wav, &"00".repeat(32), 1.0).unwrap_err();
    assert!(err.to_string().contains("limit"), "{err}");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn completed_request_replays_before_revision_validation() {
    let root = scratch_dir();
    let voice = "script.voice.json";
    fs::write(
        root.join(voice),
        serde_json::to_vec(&json!({
            "version":1, "title":"replay", "voice":null, "audio":null,
            "updatedAt":"2026-01-01T00:00:00Z",
            "sentences":[{"id":"s","text":"hello","state":"empty"}]
        }))
        .unwrap(),
    )
    .unwrap();
    let snapshot = read_voice_sentence_snapshot(&root, voice, "s").unwrap();
    let guard = VoiceSentenceGuard {
        expected_text: "hello",
        expected_doc_rev: &snapshot.doc_rev,
    };
    let completed =
        commit_voice_synthesis_bytes(&root, voice, "s", "s.wav", &pcm_wav(16000, 32000), guard)
            .unwrap();
    let request = VoiceRequestIdentity {
        idempotency_key: "retry",
        request_fingerprint: "stable-fingerprint",
    };
    let prepare = |stored| {
        prepare_voice_synthesis(
            &root,
            voice,
            "s",
            Some(&snapshot.doc_rev),
            Some(request),
            stored,
        )
    };
    assert!(
        matches!(prepare(Some((request, &completed))),Ok(VoiceSynthesisPreparation::Replay(result)) if result == &completed)
    );
    let different = VoiceRequestIdentity {
        request_fingerprint: "different",
        ..request
    };
    assert!(
        matches!(prepare(Some((different, &completed))),Err(ToolError::Conflict(msg)) if msg.contains("fingerprint"))
    );
    assert!(matches!(prepare(None),Err(ToolError::Conflict(msg)) if msg.contains("revision")));
    fs::remove_dir_all(root).unwrap();
}
