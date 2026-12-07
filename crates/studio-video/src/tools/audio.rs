//! Audio header duration inspection and atomic workspace media/voice persistence.

// Rust guideline compliant 2026-10-09

use super::hash::sha256_hex;
use super::json_order::{Order, stringify};
use super::path_guard::{
    WorkspacePath, open_regular, resolve_safe_workspace_path, same, workspace_root,
};
use super::storage::{atomic_write, with_target_lock};
use super::voice::{now_iso, validate_voice};
use super::{Result, ToolError};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::Path;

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
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return Err(ToolError::Invalid(format!(
            "invalid synthesized audio duration: {duration_sec}"
        )));
    }
    let target = resolve_safe_workspace_path(root, voice_rel_path)?;
    with_target_lock(&target.abs_path, || {
        let mut raw = String::new();
        open_regular(&target.abs_path)?.read_to_string(&mut raw)?;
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
            for stale_key in ["error", "recognized", "diff", "words"] {
                obj.remove(stale_key);
            }
        }
        doc["updatedAt"] = json!(now_iso());
        validate_voice(&doc)?;

        let mut out = stringify(&doc, &order, true);
        out.push('\n');
        atomic_write(
            &target.abs_path,
            |candidate| verify_publish_candidate(root, voice_rel_path, &target, candidate),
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
}
