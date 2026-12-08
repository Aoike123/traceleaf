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

/// Audio container formats supported by local voice header inspection and `.voice.json` commits.
pub const SUPPORTED_VOICE_AUDIO_FORMATS: &[&str] = &["wav", "mp3"];

/// Maximum byte size accepted for workspace audio files during inspection and commit (32 MiB).
pub const MAX_AUDIO_FILE_BYTES: u64 = 32 * 1024 * 1024;

const AUDIO_STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Returns `true` when `fmt` is a supported local voice audio format (`wav` or `mp3`).
#[must_use]
pub fn is_supported_voice_audio_format(fmt: &str) -> bool {
    let normalized = fmt.trim().to_ascii_lowercase();
    SUPPORTED_VOICE_AUDIO_FORMATS.contains(&normalized.as_str())
}

/// Inspects WAV (RIFF/WAVE) or MP3 frame headers and returns duration in seconds.
#[must_use]
pub fn inspect_audio_duration(bytes: &[u8]) -> Option<f64> {
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        return wav_duration(bytes);
    }
    mp3_duration(bytes)
}

/// Inspects WAV (RIFF/WAVE) or MP3 frame headers and returns sample rate in Hz, if recognized.
#[must_use]
pub fn inspect_audio_sample_rate(bytes: &[u8]) -> Option<u32> {
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        return parse_wav_info(bytes).and_then(|(sr, _, _)| (sr > 0).then_some(sr));
    }
    parse_mp3_info(bytes).map(|(_, sr)| sr)
}

fn le32(buf: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes: [u8; 4] = buf.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn be32(buf: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes: [u8; 4] = buf.get(offset..end)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn parse_wav_info(buf: &[u8]) -> Option<(u32, u32, u32)> {
    if buf.len() < 44 {
        return None;
    }
    let (mut sample_rate, mut byte_rate, mut data_size) = (0u32, 0u32, 0u32);
    let mut chunks = &buf[12..];
    while chunks.len() >= 8 {
        let tag = chunks.get(..4)?;
        let size = le32(chunks, 4)?;
        match tag {
            b"fmt " if size >= 16 => {
                if let Some(sr) = le32(chunks, 12) {
                    sample_rate = sr;
                }
                if let Some(rate) = le32(chunks, 16) {
                    byte_rate = rate;
                }
            }
            b"data" => data_size = size,
            _ => (),
        }
        let advance = 8 + u64::from(size) + u64::from(size % 2);
        let Some(next) = usize::try_from(advance)
            .ok()
            .and_then(|offset| chunks.get(offset..))
        else {
            break;
        };
        chunks = next;
    }
    (byte_rate > 0 && data_size > 0).then_some((sample_rate, byte_rate, data_size))
}

fn wav_duration(buf: &[u8]) -> Option<f64> {
    let (_, byte_rate, data_size) = parse_wav_info(buf)?;
    let raw = f64::from(data_size) / f64::from(byte_rate);
    let rounded = (raw * 1000.0).round() / 1000.0;
    Some(if rounded > 0.0 { rounded } else { 0.001 })
}

fn mp3_duration(buf: &[u8]) -> Option<f64> {
    parse_mp3_info(buf).map(|(dur, _)| dur)
}

fn parse_mp3_info(buf: &[u8]) -> Option<(f64, u32)> {
    // Skip optional ID3v2 header.
    let mut offset = 0usize;
    if buf.len() >= 10 && buf.starts_with(b"ID3") {
        let s0 = usize::from(buf[6] & 0x7f);
        let s1 = usize::from(buf[7] & 0x7f);
        let s2 = usize::from(buf[8] & 0x7f);
        let s3 = usize::from(buf[9] & 0x7f);
        let tag_len = (s0 << 21) | (s1 << 14) | (s2 << 7) | s3;
        offset = 10usize.saturating_add(tag_len);
    }

    const BITRATES_V1_L3: [u32; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const BITRATES_V2_L3: [u32; 16] = [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ];
    const SAMPLE_RATES_V1: [u32; 4] = [44100, 48000, 32000, 0];
    const SAMPLE_RATES_V2: [u32; 4] = [22050, 24000, 16000, 0];
    const SAMPLE_RATES_V25: [u32; 4] = [11025, 12000, 8000, 0];

    let mut total_sec = 0.0f64;
    let mut first_sample_rate = None;

    while offset + 4 <= buf.len() {
        if buf[offset] == 0xff && (buf[offset + 1] & 0xe0) == 0xe0 {
            let b1 = buf[offset + 1];
            let b2 = buf[offset + 2];
            let b3 = buf[offset + 3];
            let version_bits = (b1 >> 3) & 0x03;
            let layer_bits = (b1 >> 1) & 0x03;
            let bitrate_idx = usize::from((b2 >> 4) & 0x0f);
            let sample_idx = usize::from((b2 >> 2) & 0x03);
            let padding = u32::from((b2 >> 1) & 0x01);
            let channel_mode = (b3 >> 6) & 0x03;

            // Layer III (`layer_bits == 1`) with valid version (`!= 1`), bitrate, and sample rate.
            if layer_bits == 1 && version_bits != 1 {
                let sample_rate = match version_bits {
                    3 => SAMPLE_RATES_V1[sample_idx],
                    2 => SAMPLE_RATES_V2[sample_idx],
                    0 => SAMPLE_RATES_V25[sample_idx],
                    _ => 0,
                };
                let kbps = if version_bits == 3 {
                    BITRATES_V1_L3[bitrate_idx]
                } else {
                    BITRATES_V2_L3[bitrate_idx]
                };
                if sample_rate > 0 && kbps > 0 {
                    let samples_per_frame = if version_bits == 3 { 1152u32 } else { 576u32 };
                    if first_sample_rate.is_none() {
                        // Check for Xing/Info VBR header in the first frame.
                        let side_info_len = match (version_bits == 3, channel_mode == 3) {
                            (true, true) => 17,
                            (true, false) => 32,
                            (false, true) => 9,
                            (false, false) => 17,
                        };
                        let xing_off = offset + 4 + side_info_len;
                        if let Some(tag_end) = xing_off.checked_add(4)
                            && let Some(tag) = buf.get(xing_off..tag_end)
                            && (tag == b"Xing" || tag == b"Info")
                            && let Some(flags) = be32(buf, tag_end)
                            && (flags & 0x01) != 0
                            && let Some(frames) = be32(buf, tag_end + 4)
                            && frames > 0
                        {
                            let dur = f64::from(frames) * f64::from(samples_per_frame)
                                / f64::from(sample_rate);
                            return Some(((dur * 1000.0).round() / 1000.0, sample_rate));
                        }
                    }
                    let frame_len =
                        ((samples_per_frame / 8) * (kbps * 1000) / sample_rate + padding) as usize;
                    if frame_len >= 4 && offset + frame_len <= buf.len() {
                        first_sample_rate.get_or_insert(sample_rate);
                        total_sec += f64::from(samples_per_frame) / f64::from(sample_rate);
                        offset += frame_len;
                        continue;
                    }
                }
            }
        }
        offset += 1;
    }

    first_sample_rate.map(|sr| ((total_sec * 1000.0).round() / 1000.0, sr))
}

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

/// Atomically writes binary bytes to a workspace-relative path and returns `(rel_path, sha256_hex)`.
///
/// # Errors
/// Returns [`ToolError`] on path-guard violations, symlink checks, or I/O failures.
pub fn atomic_write_workspace_bytes(
    root: &Path,
    rel_path: &str,
    bytes: &[u8],
) -> Result<(String, String)> {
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
fn commit_voice_synthesis_bytes_inner(
    root: &Path,
    voice_rel_path: &str,
    sentence_id: &str,
    output_rel_path: &str,
    audio_bytes: &[u8],
    guard: VoiceSentenceGuard<'_>,
    force_versioned: bool,
    after_audio_publish: impl FnOnce(&Path) -> Result<()>,
) -> Result<VoiceSynthesisCommit> {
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

#[cfg(test)]
mod tests {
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
        let (audio_rel, digest) =
            atomic_write_workspace_bytes(&root, "audio/s1.wav", &wav).unwrap();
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
        let (s2_audio_rel, s2_sha) =
            atomic_write_workspace_bytes(&root, "audio/s2.wav", &wav).unwrap();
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
}
