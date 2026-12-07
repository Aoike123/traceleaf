//! Audio header duration inspection and atomic workspace media/voice persistence.

// Rust guideline compliant 2026-10-09

use super::hash::sha256_hex;
use super::json_order::{Order, stringify};
use super::path_guard::{WorkspacePath, resolve_safe_workspace_path, same, workspace_root};
use super::storage::{atomic_write, with_target_lock};
use super::voice::{now_iso, validate_voice};
use super::{Result, ToolError};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;

/// Inspects WAV (RIFF/WAVE) or MP3 frame headers and returns duration in seconds.
pub fn inspect_audio_duration(bytes: &[u8]) -> Option<f64> {
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        return wav_duration(bytes);
    }
    mp3_duration(bytes)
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

fn wav_duration(buf: &[u8]) -> Option<f64> {
    if buf.len() < 44 {
        return None;
    }
    let (mut byte_rate, mut data_size) = (0u32, 0u32);
    let mut chunks = &buf[12..];
    while chunks.len() >= 8 {
        let tag = chunks.get(..4)?;
        let size = le32(chunks, 4)?;
        match tag {
            b"fmt " if size >= 16 => {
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
    if byte_rate == 0 || data_size == 0 {
        return None;
    }
    let raw = f64::from(data_size) / f64::from(byte_rate);
    Some((raw * 1000.0).round() / 1000.0)
}

fn mp3_duration(buf: &[u8]) -> Option<f64> {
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
    let mut found_frame = false;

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
                    if !found_frame {
                        // Check for Xing/Info VBR header in the first frame.
                        let side_info_len = match (version_bits == 3, channel_mode == 3) {
                            (true, true) => 17,
                            (true, false) => 32,
                            (false, true) => 9,
                            (false, false) => 17,
                        };
                        let xing_off = offset + 4 + side_info_len;
                        if let Some(tag) = buf.get(xing_off..xing_off + 4)
                            && (tag == b"Xing" || tag == b"Info")
                            && let Some(flags) = be32(buf, xing_off + 4)
                            && (flags & 0x01) != 0
                            && let Some(frames) = be32(buf, xing_off + 8)
                            && frames > 0
                        {
                            let dur = f64::from(frames) * f64::from(samples_per_frame)
                                / f64::from(sample_rate);
                            return Some((dur * 1000.0).round() / 1000.0);
                        }
                    }
                    let frame_len =
                        ((samples_per_frame / 8) * (kbps * 1000) / sample_rate + padding) as usize;
                    if frame_len >= 4 && offset + frame_len <= buf.len() {
                        found_frame = true;
                        total_sec += f64::from(samples_per_frame) / f64::from(sample_rate);
                        offset += frame_len;
                        continue;
                    }
                }
            }
        }
        offset += 1;
    }

    found_frame.then(|| (total_sec * 1000.0).round() / 1000.0)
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
    let target: WorkspacePath = resolve_safe_workspace_path(root, rel_path)?;
    let digest = sha256_hex(bytes);
    with_target_lock(&target.abs_path, || {
        atomic_write(
            &target.abs_path,
            |candidate| {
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
            },
            |file| {
                file.write_all(bytes)?;
                Ok(())
            },
            || {
                resolve_safe_workspace_path(root, rel_path)?;
                Ok(())
            },
        )?;
        Ok((target.rel_path, digest))
    })
}

/// Atomically updates a sentence's synthesized audio metadata inside a `.voice.json` document.
///
/// # Errors
/// Returns [`ToolError`] if the document is missing, fails strict 6-key schema validation, or
/// the sentence id is not found.
pub fn write_voice_synthesis_update(
    root: &Path,
    voice_rel_path: &str,
    sentence_id: &str,
    audio_rel_path: &str,
    duration_sec: f64,
    sha256: &str,
    sample_rate: Option<u32>,
) -> Result<Value> {
    let target = resolve_safe_workspace_path(root, voice_rel_path)?;
    with_target_lock(&target.abs_path, || {
        let raw = std::fs::read_to_string(&target.abs_path)?;
        let trimmed = raw.trim_start_matches('\u{feff}');
        let mut doc: Value = serde_json::from_str(trimmed)?;
        let order: Order = serde_json::from_str(trimmed)?;
        validate_voice(&doc)?;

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
            obj.remove("error");
        }
        doc["updatedAt"] = json!(now_iso());
        validate_voice(&doc)?;

        let mut out = stringify(&doc, &order, true);
        out.push('\n');
        atomic_write(
            &target.abs_path,
            |candidate| {
                let now = resolve_safe_workspace_path(root, voice_rel_path)?;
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
            },
            |file| {
                file.write_all(out.as_bytes())?;
                Ok(())
            },
            || {
                resolve_safe_workspace_path(root, voice_rel_path)?;
                Ok(())
            },
        )?;
        Ok(doc)
    })
}
