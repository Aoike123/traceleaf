//! Audio header duration inspection and atomic workspace media/voice persistence.

// Rust guideline compliant 2026-10-09

use super::hash::{Sha256, sha1_hex, sha256_hex};
use super::json_order::{Order, stringify};
use super::node_io::{MAX_JSON_DOC_BYTES, read_bounded_bytes};
use super::path_guard::{
    WorkspacePath, file_identity, open_regular, resolve_safe_workspace_path, same, workspace_root,
};
use super::storage::{atomic_write, with_target_lock};
use super::voice::{now_iso, validate_voice};
use super::{Result, ToolError};
use crate::project::store::{StoreError, atomic_write_json, read_json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

mod headers;
use headers::AUDIO_STREAM_CHUNK_BYTES;
pub use headers::{
    MAX_AUDIO_FILE_BYTES, SUPPORTED_VOICE_AUDIO_FORMATS, inspect_audio_duration,
    inspect_audio_sample_rate, is_supported_voice_audio_format,
};
mod commit;
#[cfg(test)]
use commit::commit_voice_synthesis_bytes_inner;
pub use commit::{
    commit_voice_synthesis_bytes, commit_voice_synthesis_versioned_bytes,
    resume_pending_voice_commit,
};
fn verify_publish_candidate(
    root: &Path,
    rel_path: &str,
    target: &WorkspacePath,
    candidate: &Path,
) -> Result<()> {
    let now = resolve_safe_workspace_path(root, rel_path)?;
    if !same(&now.abs_path, &target.abs_path) {
        return Err(ToolError::Conflict("target path changed".into()));
    }
    let verified = if same(candidate, &target.real_root) {
        workspace_root(root)?
    } else {
        resolve_safe_workspace_path(&target.real_root, candidate)?.abs_path
    };
    if !same(&verified, candidate) {
        return Err(ToolError::Conflict("publication path changed".into()));
    }
    Ok(())
}

/// Captured `.voice.json` document revision and target sentence text prior to synthesis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceSentenceSnapshot {
    pub voice_rel_path: String,
    pub doc_rev: String,
    pub sentence_id: String,
    pub sentence_text: String,
}

/// Expected sentence text and document revision verified before updating `.voice.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceSentenceGuard<'a> {
    pub expected_text: &'a str,
    pub expected_doc_rev: &'a str,
}

/// Result of committing a synthesized audio file and updating `.voice.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceSynthesisCommit {
    pub audio_rel_path: String,
    pub sha256: String,
    pub duration_sec: f64,
    pub sample_rate: Option<u32>,
    pub doc_rev: String,
    pub document: Value,
}

fn lock_pair<T>(p1: &Path, p2: &Path, op: impl FnOnce() -> Result<T>) -> Result<T> {
    #[cfg(windows)]
    let (k1, k2) = (
        p1.to_string_lossy().to_lowercase(),
        p2.to_string_lossy().to_lowercase(),
    );
    #[cfg(not(windows))]
    let (k1, k2) = (p1.to_path_buf(), p2.to_path_buf());
    if k1 == k2 {
        return with_target_lock(p1, op);
    }
    if k1 < k2 {
        with_target_lock(p1, || with_target_lock(p2, op))
    } else {
        with_target_lock(p2, || with_target_lock(p1, op))
    }
}

fn fold_segment(seg: &str) -> String {
    #[cfg(windows)]
    {
        seg.trim_end_matches(['.', ' ']).to_lowercase()
    }
    #[cfg(not(windows))]
    {
        seg.to_string()
    }
}

fn same_physical_target(
    root: &Path,
    existing_rel: &str,
    candidate: &WorkspacePath,
) -> Result<bool> {
    let Ok(existing) = resolve_safe_workspace_path(root, existing_rel) else {
        return Ok(false);
    };
    if same(&existing.abs_path, &candidate.abs_path) {
        return Ok(true);
    }
    let existing_fold: Vec<String> = existing.rel_path.split('/').map(fold_segment).collect();
    let candidate_fold: Vec<String> = candidate.rel_path.split('/').map(fold_segment).collect();
    if existing_fold == candidate_fold {
        return Ok(true);
    }
    if let (Some(id_a), Some(id_b)) = (
        file_identity(&existing.abs_path)?,
        file_identity(&candidate.abs_path)?,
    ) && id_a == id_b
    {
        return Ok(true);
    }
    if let (Some(parent_a), Some(parent_b), Some(leaf_a), Some(leaf_b)) = (
        existing.abs_path.parent(),
        candidate.abs_path.parent(),
        existing.abs_path.file_name().and_then(|s| s.to_str()),
        candidate.abs_path.file_name().and_then(|s| s.to_str()),
    ) && fold_segment(leaf_a) == fold_segment(leaf_b)
        && let (Some(pid_a), Some(pid_b)) = (file_identity(parent_a)?, file_identity(parent_b)?)
        && pid_a == pid_b
    {
        return Ok(true);
    }
    Ok(false)
}

/// Derives a content-versioned immutable audio path (`<stem>.<hash8>.<ext>`) from `rel_path`.
#[must_use]
pub fn versioned_audio_rel_path(rel_path: &str, sha256: &str) -> String {
    let normalized = rel_path.trim().replace('\\', "/");
    let short_hash: String = sha256.chars().take(8).collect();
    if short_hash.is_empty() {
        return normalized;
    }
    let (dir, leaf) = match normalized.rsplit_once('/') {
        Some((d, l)) => (Some(d), l),
        None => (None, normalized.as_str()),
    };
    let (stem, ext) = match leaf.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
        _ => (leaf, None),
    };
    let versioned_leaf = if stem.ends_with(&format!(".{short_hash}")) {
        leaf.to_string()
    } else if let Some(ext) = ext {
        format!("{stem}.{short_hash}.{ext}")
    } else {
        format!("{stem}.{short_hash}")
    };
    match dir {
        Some(d) if !d.is_empty() => format!("{d}/{versioned_leaf}"),
        _ => versioned_leaf,
    }
}

fn versioned_audio_with_suffix(rel_path: &str, sha256: &str, attempt: u32) -> String {
    let base = versioned_audio_rel_path(rel_path, sha256);
    if attempt == 0 {
        return base;
    }
    let (dir, leaf) = match base.rsplit_once('/') {
        Some((d, l)) => (Some(d), l),
        None => (None, base.as_str()),
    };
    let (stem, ext) = match leaf.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
        _ => (leaf, None),
    };
    let suffixed = match ext {
        Some(ext) => format!("{stem}-v{attempt}.{ext}"),
        None => format!("{stem}-v{attempt}"),
    };
    match dir {
        Some(d) if !d.is_empty() => format!("{d}/{suffixed}"),
        _ => suffixed,
    }
}

fn check_sentence_audio_collision(
    root: &Path,
    doc: &Value,
    voice_rel_path: &str,
    sentence_id: &str,
    candidate: &WorkspacePath,
) -> Result<()> {
    for top_key in ["audio", "mergedAudio"] {
        if let Some(top_file) = doc[top_key]["file"].as_str()
            && same_physical_target(root, top_file, candidate)?
        {
            return Err(ToolError::Conflict(format!(
                "voice audio path `{}` collides with document `{top_key}` file `{top_file}` in {voice_rel_path}",
                candidate.rel_path
            )));
        }
    }
    if let Some(sentences) = doc["sentences"].as_array() {
        for other in sentences {
            let Some(other_id) = other["id"].as_str() else {
                continue;
            };
            if other_id == sentence_id {
                continue;
            }
            if let Some(other_file) = other["audio"]["file"].as_str()
                && same_physical_target(root, other_file, candidate)?
            {
                return Err(ToolError::Conflict(format!(
                    "voice audio path `{}` collides with sentence `{other_id}` audio `{other_file}` in {voice_rel_path}",
                    candidate.rel_path
                )));
            }
        }
    }
    Ok(())
}

fn verify_written_audio_on_disk(
    abs_path: &Path,
    expected_sha256: &str,
    expected_duration_sec: f64,
) -> Result<()> {
    let disk_bytes = read_bounded_bytes(abs_path, MAX_AUDIO_FILE_BYTES, "audio file")?;
    if disk_bytes.is_empty() {
        return Err(ToolError::Invalid(format!(
            "verified audio file `{}` is empty on disk",
            abs_path.display()
        )));
    }
    let disk_sha = sha256_hex(&disk_bytes);
    if !disk_sha.eq_ignore_ascii_case(expected_sha256) {
        return Err(ToolError::Conflict(format!(
            "disk SHA-256 verification failed for `{}` (expected {expected_sha256}, got {disk_sha})",
            abs_path.display()
        )));
    }
    let disk_duration = inspect_audio_duration(&disk_bytes).ok_or_else(|| {
        ToolError::Invalid(format!(
            "verified audio file `{}` has invalid audio headers on disk",
            abs_path.display()
        ))
    })?;
    if !disk_duration.is_finite()
        || disk_duration <= 0.0
        || (disk_duration - expected_duration_sec).abs() > 1e-6
    {
        return Err(ToolError::Conflict(format!(
            "disk audio duration verification failed for `{}` (expected {expected_duration_sec}, got {disk_duration})",
            abs_path.display()
        )));
    }
    Ok(())
}

fn stream_audio_sha256_bounded(abs_path: &Path, rel_path: &str) -> Result<String> {
    let file = open_regular(abs_path)?;
    let meta = file.metadata()?;
    if meta.len() > MAX_AUDIO_FILE_BYTES {
        return Err(ToolError::Invalid(format!(
            "audio file `{rel_path}` exceeds {MAX_AUDIO_FILE_BYTES} byte limit"
        )));
    }
    let mut reader = BufReader::with_capacity(AUDIO_STREAM_CHUNK_BYTES, file);
    let mut hasher = Sha256::new();
    let mut chunk = [0u8; AUDIO_STREAM_CHUNK_BYTES];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_AUDIO_FILE_BYTES {
            return Err(ToolError::Invalid(format!(
                "audio file `{rel_path}` exceeds {MAX_AUDIO_FILE_BYTES} byte limit"
            )));
        }
        hasher.update(&chunk[..n]);
    }
    if total == 0 {
        return Err(ToolError::Invalid(format!(
            "synthesized audio file `{rel_path}` is empty"
        )));
    }
    Ok(hasher.finish())
}

/// Rejects `output_rel_path` when it resolves to the same workspace file as `voice_rel_path`.
///
/// # Errors
/// Returns [`ToolError::Invalid`] if either path is unsafe or both resolve to the same file.
pub fn ensure_distinct_voice_audio_paths(
    root: &Path,
    voice_rel_path: &str,
    output_rel_path: &str,
) -> Result<(WorkspacePath, WorkspacePath)> {
    let voice_target = resolve_safe_workspace_path(root, voice_rel_path)?;
    let audio_target = resolve_safe_workspace_path(root, output_rel_path)?;
    if same_physical_target(root, &voice_target.rel_path, &audio_target)? {
        return Err(ToolError::Invalid(format!(
            "voice audio output path `{}` must not alias voice script `{}`",
            audio_target.rel_path, voice_target.rel_path
        )));
    }
    Ok((voice_target, audio_target))
}

fn read_voice_doc_and_rev(abs_path: &Path) -> Result<(Value, Order, String)> {
    let raw_bytes = read_bounded_bytes(abs_path, MAX_JSON_DOC_BYTES, "voice document")?;
    let rev = sha256_hex(&raw_bytes);
    let raw = String::from_utf8(raw_bytes)
        .map_err(|_| ToolError::Invalid("voice document must be valid UTF-8".into()))?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    let doc: Value = serde_json::from_str(trimmed)?;
    let order: Order = serde_json::from_str(trimmed)?;
    validate_voice(&doc)?;
    Ok((doc, order, rev))
}

fn check_voice_guard(
    raw_bytes: &[u8],
    doc: &Value,
    voice_rel_path: &str,
    sentence_id: &str,
    guard: VoiceSentenceGuard<'_>,
) -> Result<()> {
    let expected_rev = guard.expected_doc_rev.trim();
    if expected_rev.is_empty() {
        return Err(ToolError::Invalid(
            "expected_doc_rev must not be empty".into(),
        ));
    }
    let actual_rev = if expected_rev.len() == 40 {
        sha1_hex(raw_bytes)
    } else {
        sha256_hex(raw_bytes)
    };
    if !actual_rev.eq_ignore_ascii_case(expected_rev) {
        return Err(ToolError::Conflict(format!(
            "voice document revision conflict for {voice_rel_path}"
        )));
    }
    let sentences = doc["sentences"]
        .as_array()
        .ok_or_else(|| ToolError::Invalid("expected voice sentences array".into()))?;
    let sentence = sentences
        .iter()
        .find(|s| s["id"].as_str() == Some(sentence_id))
        .ok_or_else(|| {
            ToolError::Conflict(format!(
                "sentence `{sentence_id}` no longer exists in {voice_rel_path}"
            ))
        })?;
    if sentence["text"].as_str() != Some(guard.expected_text) {
        return Err(ToolError::Conflict(format!(
            "sentence `{sentence_id}` text changed in {voice_rel_path}"
        )));
    }
    Ok(())
}

/// Captures a `.voice.json` document revision and target sentence text before synthesis.
///
/// # Errors
/// Returns [`ToolError`] if the voice document is missing, invalid, or lacks `sentence_id`.
pub fn read_voice_sentence_snapshot(
    root: &Path,
    voice_rel_path: &str,
    sentence_id: &str,
) -> Result<VoiceSentenceSnapshot> {
    let target = resolve_safe_workspace_path(root, voice_rel_path)?;
    with_target_lock(&target.abs_path, || {
        let (doc, _order, doc_rev) = read_voice_doc_and_rev(&target.abs_path)?;
        let sentences = doc["sentences"]
            .as_array()
            .ok_or_else(|| ToolError::Invalid("expected voice sentences array".into()))?;
        let sentence = sentences
            .iter()
            .find(|s| s["id"].as_str() == Some(sentence_id))
            .ok_or_else(|| {
                ToolError::Invalid(format!(
                    "sentence `{sentence_id}` not found in {}",
                    target.rel_path
                ))
            })?;
        let sentence_text = sentence["text"]
            .as_str()
            .ok_or_else(|| ToolError::Invalid("sentence is missing text".into()))?
            .to_string();
        Ok(VoiceSentenceSnapshot {
            voice_rel_path: target.rel_path,
            doc_rev,
            sentence_id: sentence_id.to_string(),
            sentence_text,
        })
    })
}

/// Explicit key and stable request fingerprint from the host dispatch ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceRequestIdentity<'a> {
    pub idempotency_key: &'a str,
    pub request_fingerprint: &'a str,
}

pub enum VoiceSynthesisPreparation<T> {
    Replay(T),
    Synthesize(VoiceSentenceSnapshot),
}

/// The host looks up a completed response in the current workspace's ledger.
/// A matching explicit request can replay even if its original revision is stale.
/// For new work, pass the returned snapshot's text and revision to the commit guard.
pub fn prepare_voice_synthesis<T>(
    root: &Path,
    voice_rel_path: &str,
    sentence_id: &str,
    expected_doc_rev: Option<&str>,
    request: Option<VoiceRequestIdentity<'_>>,
    completed: Option<(VoiceRequestIdentity<'_>, T)>,
) -> Result<VoiceSynthesisPreparation<T>> {
    if let (Some(request), Some((stored, response))) = (request, completed)
        && !request.idempotency_key.trim().is_empty()
        && request.idempotency_key == stored.idempotency_key
    {
        if request.request_fingerprint.is_empty()
            || request.request_fingerprint != stored.request_fingerprint
        {
            return Err(ToolError::Conflict(
                "completed voice request fingerprint mismatch".into(),
            ));
        }
        return Ok(VoiceSynthesisPreparation::Replay(response));
    }
    let snapshot = read_voice_sentence_snapshot(root, voice_rel_path, sentence_id)?;
    if expected_doc_rev.is_some_and(|rev| !snapshot.doc_rev.eq_ignore_ascii_case(rev.trim())) {
        return Err(ToolError::Conflict(format!(
            "voice document revision conflict for {voice_rel_path}"
        )));
    }
    Ok(VoiceSynthesisPreparation::Synthesize(snapshot))
}

/// Atomically writes binary bytes to a workspace-relative path and returns `(rel_path, sha256_hex)`.
///
/// # Errors
/// Returns [`ToolError`] on path-guard violations, symlink checks, or I/O failures.
pub fn atomic_write_workspace_bytes(
    root: &Path,
    rel_path: &str,
    bytes: &[u8],
) -> Result<(String, String)> {
    let _workspace = crate::project::workspace_write_lock(root)?;
    if (bytes.len() as u64) > MAX_AUDIO_FILE_BYTES {
        return Err(ToolError::Invalid(format!(
            "payload `{rel_path}` exceeds {MAX_AUDIO_FILE_BYTES} byte limit"
        )));
    }
    let target: WorkspacePath = resolve_safe_workspace_path(root, rel_path)?;
    let digest = sha256_hex(bytes);
    with_target_lock(&target.abs_path, || {
        atomic_write(
            &target.abs_path,
            |candidate| verify_publish_candidate(root, rel_path, &target, candidate),
            |file| {
                file.write_all(bytes)?;
                Ok(())
            },
            || {
                resolve_safe_workspace_path(root, rel_path)?;
                Ok(())
            },
        )?;
        Ok(())
    })?;
    Ok((target.rel_path, digest))
}

struct VoiceDocUpdate<'a> {
    root: &'a Path,
    voice_rel_path: &'a str,
    voice_target: &'a WorkspacePath,
    sentence_id: &'a str,
    audio_rel_path: &'a str,
    duration_sec: f64,
    sha256: &'a str,
    sample_rate: Option<u32>,
    guard: Option<VoiceSentenceGuard<'a>>,
}

fn update_voice_doc_locked(update: VoiceDocUpdate<'_>) -> Result<(Value, String)> {
    let VoiceDocUpdate {
        root,
        voice_rel_path,
        voice_target,
        sentence_id,
        audio_rel_path,
        duration_sec,
        sha256,
        sample_rate,
        guard,
    } = update;
    let raw_bytes =
        read_bounded_bytes(&voice_target.abs_path, MAX_JSON_DOC_BYTES, "voice document")?;
    let raw = std::str::from_utf8(&raw_bytes)
        .map_err(|_| ToolError::Invalid("voice document must be valid UTF-8".into()))?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    let mut doc: Value = serde_json::from_str(trimmed)?;
    let order: Order = serde_json::from_str(trimmed)?;
    validate_voice(&doc)?;

    if let Some(g) = guard {
        check_voice_guard(&raw_bytes, &doc, &voice_target.rel_path, sentence_id, g)?;
    }

    let audio_candidate = resolve_safe_workspace_path(root, audio_rel_path)?;
    check_sentence_audio_collision(
        root,
        &doc,
        &voice_target.rel_path,
        sentence_id,
        &audio_candidate,
    )?;

    let sentences = doc["sentences"]
        .as_array_mut()
        .ok_or_else(|| ToolError::Invalid("expected voice sentences array".into()))?;
    let sentence = sentences
        .iter_mut()
        .find(|s| s["id"].as_str() == Some(sentence_id))
        .ok_or_else(|| {
            ToolError::Invalid(format!(
                "sentence `{sentence_id}` not found in {voice_rel_path}"
            ))
        })?;

    let mut audio_obj = json!({
        "file": audio_rel_path,
        "duration": duration_sec,
        "sha256": sha256,
    });
    if let Some(sr) = sample_rate {
        audio_obj["sampleRate"] = json!(sr);
    }
    sentence["state"] = json!("ready");
    sentence["audio"] = audio_obj;
    if let Some(obj) = sentence.as_object_mut() {
        for stale_key in ["error", "recognized", "diff", "words"] {
            obj.remove(stale_key);
        }
    }
    doc["updatedAt"] = json!(now_iso());
    validate_voice(&doc)?;

    let mut out = stringify(&doc, &order, true);
    out.push('\n');
    let next_rev = sha256_hex(out.as_bytes());
    atomic_write(
        &voice_target.abs_path,
        |candidate| verify_publish_candidate(root, voice_rel_path, voice_target, candidate),
        |file| {
            file.write_all(out.as_bytes())?;
            Ok(())
        },
        || {
            resolve_safe_workspace_path(root, voice_rel_path)?;
            Ok(())
        },
    )?;
    Ok((doc, next_rev))
}

/// Atomically updates a sentence's synthesized audio metadata inside a `.voice.json` document.
///
/// # Errors
/// Returns [`ToolError`] if paths alias, the document is invalid, or the sentence is missing.
pub fn write_voice_synthesis_update(
    root: &Path,
    voice_rel_path: &str,
    sentence_id: &str,
    audio_rel_path: &str,
    duration_sec: f64,
    sha256: &str,
    sample_rate: Option<u32>,
) -> Result<Value> {
    let _workspace = crate::project::workspace_write_lock(root)?;
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return Err(ToolError::Invalid(format!(
            "invalid synthesized audio duration: {duration_sec}"
        )));
    }
    let (target, audio_target) =
        ensure_distinct_voice_audio_paths(root, voice_rel_path, audio_rel_path)?;
    with_target_lock(&target.abs_path, || {
        let (doc, _rev) = update_voice_doc_locked(VoiceDocUpdate {
            root,
            voice_rel_path,
            voice_target: &target,
            sentence_id,
            audio_rel_path: &audio_target.rel_path,
            duration_sec,
            sha256,
            sample_rate,
            guard: None,
        })?;
        Ok(doc)
    })
}

/// Verifies `guard` and synced audio file, then atomically updates `.voice.json`.
///
/// # Errors
/// Returns [`ToolError::Conflict`] on stale revision or changed sentence text, or
/// [`ToolError::Invalid`] on path aliasing, missing/empty/mismatched audio, or schema failure.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors write_voice_synthesis_update with explicit guard"
)]
pub fn commit_voice_synthesis_update(
    root: &Path,
    voice_rel_path: &str,
    sentence_id: &str,
    audio_rel_path: &str,
    duration_sec: f64,
    sha256: &str,
    sample_rate: Option<u32>,
    guard: VoiceSentenceGuard<'_>,
) -> Result<Value> {
    let _workspace = crate::project::workspace_write_lock(root)?;
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return Err(ToolError::Invalid(format!(
            "invalid synthesized audio duration: {duration_sec}"
        )));
    }
    let (voice_target, audio_target) =
        ensure_distinct_voice_audio_paths(root, voice_rel_path, audio_rel_path)?;
    lock_pair(&voice_target.abs_path, &audio_target.abs_path, || {
        let actual_sha =
            stream_audio_sha256_bounded(&audio_target.abs_path, &audio_target.rel_path)?;
        if !actual_sha.eq_ignore_ascii_case(sha256) {
            return Err(ToolError::Conflict(format!(
                "audio checksum mismatch for `{}`",
                audio_target.rel_path
            )));
        }
        let (doc, _rev) = update_voice_doc_locked(VoiceDocUpdate {
            root,
            voice_rel_path,
            voice_target: &voice_target,
            sentence_id,
            audio_rel_path: &audio_target.rel_path,
            duration_sec,
            sha256: &actual_sha,
            sample_rate,
            guard: Some(guard),
        })?;
        Ok(doc)
    })
}

#[cfg(test)]
mod tests;
