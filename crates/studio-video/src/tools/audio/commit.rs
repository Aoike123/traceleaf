use super::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingVoiceCommitJournal {
    version: u32,
    voice_rel_path: String,
    sentence_id: String,
    target_rel_path: String,
    audio_sha256: String,
    expected_script_version: String,
    expected_text: String,
    duration_sec: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sample_rate: Option<u32>,
}

impl PendingVoiceCommitJournal {
    fn matches_commit(
        &self,
        sentence_id: &str,
        audio_sha256: &str,
        guard: VoiceSentenceGuard<'_>,
    ) -> bool {
        self.version == 1
            && self.sentence_id == sentence_id
            && self.audio_sha256.eq_ignore_ascii_case(audio_sha256)
            && self
                .expected_script_version
                .eq_ignore_ascii_case(guard.expected_doc_rev.trim())
            && self.expected_text == guard.expected_text
    }
}

fn voice_commit_journal_path(voice_abs_path: &Path) -> Result<PathBuf> {
    let key = os_core::locks::target_lock_key(voice_abs_path)?;
    let journal_dir = os_core::locks::default_locks_dir().with_file_name("voice-journals");
    Ok(journal_dir.join(format!("{key}.json")))
}

fn read_pending_voice_journal(journal_path: &Path) -> Result<Option<PendingVoiceCommitJournal>> {
    match read_json::<PendingVoiceCommitJournal>(journal_path) {
        Ok(journal) => {
            if journal.version != 1 {
                return Ok(None);
            }
            Ok(Some(journal))
        }
        Err(StoreError::Io(err)) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(StoreError::Io(err)) => Err(ToolError::Io(err)),
        Err(StoreError::Json(err)) => Err(ToolError::Json(err)),
        Err(other) => Err(ToolError::Invalid(other.to_string())),
    }
}

fn write_pending_voice_journal(
    journal_path: &Path,
    journal: &PendingVoiceCommitJournal,
) -> Result<()> {
    atomic_write_json(journal_path, journal).map_err(|err| match err {
        StoreError::Io(io_err) => ToolError::Io(io_err),
        StoreError::Json(json_err) => ToolError::Json(json_err),
        other => ToolError::Invalid(other.to_string()),
    })
}

fn remove_pending_voice_journal(journal_path: &Path) -> Result<()> {
    match std::fs::remove_file(journal_path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(ToolError::Io(err)),
    }
}

fn doc_has_sentence_audio(
    doc: &Value,
    sentence_id: &str,
    audio_rel_path: &str,
    expected_sha256: &str,
) -> bool {
    doc["sentences"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["id"].as_str() == Some(sentence_id)
                && row["state"].as_str() == Some("ready")
                && row["audio"]["file"].as_str() == Some(audio_rel_path)
                && row["audio"]["sha256"]
                    .as_str()
                    .is_some_and(|sha| sha.eq_ignore_ascii_case(expected_sha256))
        })
    })
}

fn parse_voice_doc_bytes(raw_bytes: &[u8]) -> Result<(Value, String)> {
    let raw = std::str::from_utf8(raw_bytes)
        .map_err(|_| ToolError::Invalid("voice document must be valid UTF-8".into()))?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    let doc: Value = serde_json::from_str(trimmed)?;
    validate_voice(&doc)?;
    Ok((doc, sha256_hex(raw_bytes)))
}

fn resume_journal_under_pair_lock(
    root: &Path,
    voice_target: &WorkspacePath,
    audio_target: &WorkspacePath,
    journal_path: &Path,
    journal: &PendingVoiceCommitJournal,
) -> Result<Option<VoiceSynthesisCommit>> {
    let raw_bytes =
        read_bounded_bytes(&voice_target.abs_path, MAX_JSON_DOC_BYTES, "voice document")?;
    let (doc, current_rev) = parse_voice_doc_bytes(&raw_bytes)?;

    if doc_has_sentence_audio(
        &doc,
        &journal.sentence_id,
        &audio_target.rel_path,
        &journal.audio_sha256,
    ) {
        if verify_written_audio_on_disk(
            &audio_target.abs_path,
            &journal.audio_sha256,
            journal.duration_sec,
        )
        .is_ok()
        {
            remove_pending_voice_journal(journal_path)?;
            return Ok(Some(VoiceSynthesisCommit {
                audio_rel_path: audio_target.rel_path.clone(),
                sha256: journal.audio_sha256.clone(),
                duration_sec: journal.duration_sec,
                sample_rate: journal.sample_rate,
                doc_rev: current_rev,
                document: doc,
            }));
        }
        remove_pending_voice_journal(journal_path)?;
        return Ok(None);
    }

    let guard = VoiceSentenceGuard {
        expected_text: &journal.expected_text,
        expected_doc_rev: &journal.expected_script_version,
    };
    if check_voice_guard(
        &raw_bytes,
        &doc,
        &voice_target.rel_path,
        &journal.sentence_id,
        guard,
    )
    .is_err()
    {
        remove_pending_voice_journal(journal_path)?;
        return Ok(None);
    }
    if std::fs::symlink_metadata(&audio_target.abs_path).is_err() {
        remove_pending_voice_journal(journal_path)?;
        return Ok(None);
    }
    verify_written_audio_on_disk(
        &audio_target.abs_path,
        &journal.audio_sha256,
        journal.duration_sec,
    )?;

    let (document, doc_rev) = update_voice_doc_locked(VoiceDocUpdate {
        root,
        voice_rel_path: &voice_target.rel_path,
        voice_target,
        sentence_id: &journal.sentence_id,
        audio_rel_path: &audio_target.rel_path,
        duration_sec: journal.duration_sec,
        sha256: &journal.audio_sha256,
        sample_rate: journal.sample_rate,
        guard: Some(guard),
    })?;
    remove_pending_voice_journal(journal_path)?;
    Ok(Some(VoiceSynthesisCommit {
        audio_rel_path: audio_target.rel_path.clone(),
        sha256: journal.audio_sha256.clone(),
        duration_sec: journal.duration_sec,
        sample_rate: journal.sample_rate,
        doc_rev,
        document,
    }))
}

/// Resumes a pending voice commit journal if audio was published before `.voice.json` updated.
///
/// # Errors
/// Returns [`ToolError`] if paths are invalid, disk verification fails, or `.voice.json` update fails.
pub fn resume_pending_voice_commit(
    root: &Path,
    voice_rel_path: &str,
) -> Result<Option<VoiceSynthesisCommit>> {
    let _workspace = crate::project::workspace_write_lock(root)?;
    let voice_pre = resolve_safe_workspace_path(root, voice_rel_path)?;
    let journal_path = voice_commit_journal_path(&voice_pre.abs_path)?;
    let Some(journal) = with_target_lock(&voice_pre.abs_path, || {
        read_pending_voice_journal(&journal_path)
    })?
    else {
        return Ok(None);
    };

    let (voice_target, audio_target) =
        ensure_distinct_voice_audio_paths(root, &voice_pre.rel_path, &journal.target_rel_path)?;
    lock_pair(&voice_target.abs_path, &audio_target.abs_path, || {
        let Some(current_journal) = read_pending_voice_journal(&journal_path)? else {
            return Ok(None);
        };
        resume_journal_under_pair_lock(
            root,
            &voice_target,
            &audio_target,
            &journal_path,
            &current_journal,
        )
    })
}

/// Validates audio bytes, verifies `guard`, writes synced audio (never overwriting active
/// audio in place), verifies disk SHA-256 and duration, and CAS-commits `.voice.json`.
///
/// # Errors
/// Returns [`ToolError::Conflict`] on stale revision, colliding target audio, or changed sentence text, or
/// [`ToolError::Invalid`] on path aliasing, invalid/empty audio, or schema failure.
pub fn commit_voice_synthesis_bytes(
    root: &Path,
    voice_rel_path: &str,
    sentence_id: &str,
    output_rel_path: &str,
    audio_bytes: &[u8],
    guard: VoiceSentenceGuard<'_>,
) -> Result<VoiceSynthesisCommit> {
    commit_voice_synthesis_bytes_inner(
        root,
        voice_rel_path,
        sentence_id,
        output_rel_path,
        audio_bytes,
        guard,
        false,
        |_| Ok(()),
    )
}

/// Validates audio bytes, verifies `guard`, writes a new immutable content-versioned audio file,
/// verifies disk SHA-256 and duration, and CAS-commits `.voice.json`.
///
/// # Errors
/// Returns [`ToolError::Conflict`] on stale revision, colliding target audio, or changed sentence text, or
/// [`ToolError::Invalid`] on path aliasing, invalid/empty audio, or schema failure.
pub fn commit_voice_synthesis_versioned_bytes(
    root: &Path,
    voice_rel_path: &str,
    sentence_id: &str,
    output_rel_path: &str,
    audio_bytes: &[u8],
    guard: VoiceSentenceGuard<'_>,
) -> Result<VoiceSynthesisCommit> {
    commit_voice_synthesis_bytes_inner(
        root,
        voice_rel_path,
        sentence_id,
        output_rel_path,
        audio_bytes,
        guard,
        true,
        |_| Ok(()),
    )
}

fn pick_immutable_target_rel(root: &Path, requested_rel: &str, sha256: &str) -> Result<String> {
    for attempt in 0..64u32 {
        let candidate_rel = versioned_audio_with_suffix(requested_rel, sha256, attempt);
        let candidate_wp = resolve_safe_workspace_path(root, &candidate_rel)?;
        if std::fs::symlink_metadata(&candidate_wp.abs_path).is_err() {
            return Ok(candidate_wp.rel_path);
        }
    }
    Err(ToolError::Conflict(format!(
        "exhausted unique versioned filenames for `{requested_rel}`"
    )))
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal commit helper accepts injectable post-audio hook for deterministic crash tests"
)]
pub(super) fn commit_voice_synthesis_bytes_inner(
    root: &Path,
    voice_rel_path: &str,
    sentence_id: &str,
    output_rel_path: &str,
    audio_bytes: &[u8],
    guard: VoiceSentenceGuard<'_>,
    force_versioned: bool,
    after_audio_publish: impl FnOnce(&Path) -> Result<()>,
) -> Result<VoiceSynthesisCommit> {
    let _workspace = crate::project::workspace_write_lock(root)?;
    if audio_bytes.is_empty() {
        return Err(ToolError::Invalid(
            "synthesized audio payload must not be empty".into(),
        ));
    }
    if (audio_bytes.len() as u64) > MAX_AUDIO_FILE_BYTES {
        return Err(ToolError::Invalid(format!(
            "synthesized audio payload exceeds {MAX_AUDIO_FILE_BYTES} byte limit"
        )));
    }
    let duration_sec = inspect_audio_duration(audio_bytes).ok_or_else(|| {
        ToolError::Invalid(
            "synthesized audio is not a recognized WAV or MP3 stream; cannot compute real duration"
                .into(),
        )
    })?;
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return Err(ToolError::Invalid(format!(
            "invalid synthesized audio duration: {duration_sec}"
        )));
    }
    let sample_rate = inspect_audio_sample_rate(audio_bytes);
    let sha256 = sha256_hex(audio_bytes);

    let (voice_target, requested_target) =
        ensure_distinct_voice_audio_paths(root, voice_rel_path, output_rel_path)?;
    let journal_path = voice_commit_journal_path(&voice_target.abs_path)?;

    let effective_rel_path = with_target_lock(&voice_target.abs_path, || {
        if let Some(pending) = read_pending_voice_journal(&journal_path)?
            && pending.matches_commit(sentence_id, &sha256, guard)
        {
            return Ok(pending.target_rel_path);
        }

        // Pre-verify revision, sentence text, and collisions before touching disk.
        let raw_bytes =
            read_bounded_bytes(&voice_target.abs_path, MAX_JSON_DOC_BYTES, "voice document")?;
        let (doc, _rev) = parse_voice_doc_bytes(&raw_bytes)?;
        check_voice_guard(&raw_bytes, &doc, &voice_target.rel_path, sentence_id, guard)?;
        check_sentence_audio_collision(
            root,
            &doc,
            &voice_target.rel_path,
            sentence_id,
            &requested_target,
        )?;

        let current_active_for_sentence = doc["sentences"]
            .as_array()
            .and_then(|arr| arr.iter().find(|s| s["id"].as_str() == Some(sentence_id)))
            .and_then(|s| s["audio"]["file"].as_str());
        let needs_versioned = force_versioned
            || std::fs::symlink_metadata(&requested_target.abs_path).is_ok()
            || current_active_for_sentence
                .map(|f| same_physical_target(root, f, &requested_target))
                .transpose()?
                .unwrap_or(false);
        if needs_versioned {
            pick_immutable_target_rel(root, &requested_target.rel_path, &sha256)
        } else {
            Ok(requested_target.rel_path.clone())
        }
    })?;

    let (voice_target, audio_target) =
        ensure_distinct_voice_audio_paths(root, voice_rel_path, &effective_rel_path)?;

    lock_pair(&voice_target.abs_path, &audio_target.abs_path, || {
        let existing_journal = read_pending_voice_journal(&journal_path)?;
        let resume_matching = existing_journal.as_ref().is_some_and(|j| {
            j.matches_commit(sentence_id, &sha256, guard)
                && j.target_rel_path == audio_target.rel_path
        });

        // Re-verify revision and sentence text inside the full pair lock before writing.
        let raw_bytes =
            read_bounded_bytes(&voice_target.abs_path, MAX_JSON_DOC_BYTES, "voice document")?;
        let (doc, current_rev) = parse_voice_doc_bytes(&raw_bytes)?;

        if resume_matching
            && doc_has_sentence_audio(&doc, sentence_id, &audio_target.rel_path, &sha256)
        {
            verify_written_audio_on_disk(&audio_target.abs_path, &sha256, duration_sec)?;
            remove_pending_voice_journal(&journal_path)?;
            return Ok(VoiceSynthesisCommit {
                audio_rel_path: audio_target.rel_path.clone(),
                sha256,
                duration_sec,
                sample_rate,
                doc_rev: current_rev,
                document: doc,
            });
        }

        check_voice_guard(&raw_bytes, &doc, &voice_target.rel_path, sentence_id, guard)?;
        check_sentence_audio_collision(
            root,
            &doc,
            &voice_target.rel_path,
            sentence_id,
            &audio_target,
        )?;

        let audio_exists = std::fs::symlink_metadata(&audio_target.abs_path).is_ok();
        if audio_exists {
            if !resume_matching {
                // Re-check if an active or concurrent write materialized at this versioned path.
                return Err(ToolError::Conflict(format!(
                    "immutable audio target `{}` already exists",
                    audio_target.rel_path
                )));
            }
            verify_written_audio_on_disk(&audio_target.abs_path, &sha256, duration_sec)?;
        } else {
            let pending = PendingVoiceCommitJournal {
                version: 1,
                voice_rel_path: voice_target.rel_path.clone(),
                sentence_id: sentence_id.to_string(),
                target_rel_path: audio_target.rel_path.clone(),
                audio_sha256: sha256.clone(),
                expected_script_version: guard.expected_doc_rev.trim().to_string(),
                expected_text: guard.expected_text.to_string(),
                duration_sec,
                sample_rate,
            };
            write_pending_voice_journal(&journal_path, &pending)?;

            atomic_write(
                &audio_target.abs_path,
                |candidate| {
                    verify_publish_candidate(root, &effective_rel_path, &audio_target, candidate)
                },
                |file| {
                    file.write_all(audio_bytes)?;
                    Ok(())
                },
                || {
                    resolve_safe_workspace_path(root, &effective_rel_path)?;
                    Ok(())
                },
            )?;

            verify_written_audio_on_disk(&audio_target.abs_path, &sha256, duration_sec)?;
        }

        after_audio_publish(&audio_target.abs_path)?;

        let (document, doc_rev) = update_voice_doc_locked(VoiceDocUpdate {
            root,
            voice_rel_path,
            voice_target: &voice_target,
            sentence_id,
            audio_rel_path: &audio_target.rel_path,
            duration_sec,
            sha256: &sha256,
            sample_rate,
            guard: Some(guard),
        })?;
        remove_pending_voice_journal(&journal_path)?;

        Ok(VoiceSynthesisCommit {
            audio_rel_path: audio_target.rel_path.clone(),
            sha256,
            duration_sec,
            sample_rate,
            doc_rev,
            document,
        })
    })
}
