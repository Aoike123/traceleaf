/// Audio container formats supported by local voice header inspection and `.voice.json` commits.
pub const SUPPORTED_VOICE_AUDIO_FORMATS: &[&str] = &["wav", "mp3"];

/// Maximum byte size accepted for workspace audio files during inspection and commit (32 MiB).
pub const MAX_AUDIO_FILE_BYTES: u64 = 32 * 1024 * 1024;

pub(super) const AUDIO_STREAM_CHUNK_BYTES: usize = 64 * 1024;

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
