use super::*;

#[test]
fn qa_iso_bmff_versions_extended_sizes_and_malformed_headers() {
    let t = Tree::new();
    let opts = probe_opts(&t.0);
    for version in 0..=1 {
        let bytes = movie(version);
        t.write("good.mp4", &bytes);
        let qa = probe_qa_metrics(Path::new("good.mp4"), &opts, None).unwrap();
        assert_eq!(qa.probe_source, "header_fallback");
        assert!(qa.resolution_ok);
        assert_eq!(
            (
                qa.fields.width,
                qa.fields.height,
                qa.fields.duration_sec,
                qa.fields.fps
            ),
            (Some(1920.0), Some(1080.0), Some(12.5), Some(30.0))
        );
        let extended = [
            &bytes[..12],
            &1_u32.to_be_bytes(),
            b"moov",
            &((bytes.len() - 12 + 8) as u64).to_be_bytes(),
            &bytes[20..],
        ]
        .concat();
        t.write("extended.mov", extended);
        assert_eq!(
            probe_qa_metrics(Path::new("extended.mov"), &opts, None)
                .unwrap()
                .fields
                .fps,
            Some(30.0)
        );
    }
    t.write(
        "bad.mp4",
        [&1_u32.to_be_bytes()[..], b"moov", &u64::MAX.to_be_bytes()].concat(),
    );
    assert_eq!(
        probe_qa_metrics(Path::new("bad.mp4"), &opts, None)
            .unwrap()
            .fields
            .warnings,
        ["mp4_moov_box_not_found_in_header_slice"]
    );
}

#[test]
fn qa_wave_png_missing_and_empty_have_protocol_shape() {
    let t = Tree::new();
    let ctx = t.ctx();
    let probe = |name| {
        dispatch_local_tool(
            &t.path("data"),
            &[],
            &ctx,
            "vw_probe_qa_metrics",
            &json!({"mediaPath":name,"useFfprobe":false}),
        )
        .unwrap()
        .content
        .remove(0)
    };
    assert_eq!(
        probe("missing.mp4"),
        json!({"mediaPath":ctx.root_path.join("missing.mp4"),"exists":false,"sizeBytes":0,
        "durationSec":null,"width":null,"height":null,"fps":null,"lufsIntegrated":null,"peakDb":null,
        "blackFrameRatio":null,"subtitleCoverageRatio":null,"resolutionOk":false,"probeSource":"missing"})
    );
    let mut wav = vec![0; 44];
    wav[..4].copy_from_slice(b"RIFF");
    wav[8..16].copy_from_slice(b"WAVEfmt ");
    wav[16..20].copy_from_slice(&16_u32.to_le_bytes());
    wav[28..32].copy_from_slice(&16000_u32.to_le_bytes());
    wav[36..40].copy_from_slice(b"data");
    wav[40..].copy_from_slice(&32000_u32.to_le_bytes());
    t.write("project/a.wav", wav);
    assert_eq!(probe("a.wav")["durationSec"], 2.0);
    let png = [
        &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..],
        &1000u32.to_be_bytes(),
        &800u32.to_be_bytes(),
    ]
    .concat();
    t.write("project/a.png", png);
    assert_eq!(probe("a.png")["resolutionOk"], true);
    t.write("project/empty", []);
    assert_eq!(probe("empty")["warnings"], json!(["empty_media_file"]));
}

#[test]
fn qa_runner_sidecar_precedence_aliases_and_resolution() {
    struct Stub;
    impl ProbeCommandRunner for Stub {
        fn run(
            &self,
            media: &Path,
            args: &[std::ffi::OsString],
        ) -> std::io::Result<qa_probe::ProbeCommandOutput> {
            assert_eq!(args.last().unwrap(), media.as_os_str());
            assert_eq!(args[4], "-show_format");
            Ok(qa_probe::ProbeCommandOutput {exit_code:0,stdout:json!({"format":{"duration":"12.5","tags":{"peak_db":-2}},
                "streams":[{"codec_type":"audio"},{"codec_type":"video","width":1920,"height":1080,"avg_frame_rate":"0/0","r_frame_rate":"60000/1001"}],
                "qa":{"peakDb":-1}}).to_string(),stderr:String::new()})
        }
    }
    let t = Tree::new();
    t.write("a.mp4", "stub");
    t.write("a.mp4.qa.json", "bad");
    t.write("a.mp4.meta.json",r#"{"duration_sec":7,"width":720,"height":720,"frame_rate":"24/1","lufs_integrated":-14,"subtitle_coverage_ratio":0.8,"blackFrameRatio":0}"#);
    let mut opts = probe_opts(&t.0);
    let media = Path::new("a.mp4");
    let side = probe_qa_metrics(media, &opts, None).unwrap();
    assert_eq!(side.probe_source, "sidecar");
    assert!(side.resolution_ok);
    assert_eq!(side.fields.fps, Some(24.0));
    opts.expected_width = Some(2560.0);
    opts.expected_height = Some(1440.0);
    let merged = probe_qa_metrics(media, &opts, Some(&Stub)).unwrap();
    assert_eq!(merged.probe_source, "ffprobe");
    assert!(!merged.resolution_ok);
    assert_eq!(
        (
            merged.fields.duration_sec,
            merged.fields.fps,
            merged.fields.peak_db
        ),
        (Some(12.5), Some(59.94), Some(-1.0))
    );
    assert_eq!(
        (
            merged.fields.lufs_integrated,
            merged.fields.subtitle_coverage_ratio
        ),
        (Some(-14.0), Some(0.8))
    );
    opts.sidecar_path = Some("../escape.json".into());
    assert!(probe_qa_metrics(media, &opts, None).is_err());
}

#[test]
fn default_probe_command_or_offline_fallback_reads_pcm_wave() {
    let t = Tree::new();
    let mut wav = b"RIFF".to_vec();
    wav.extend(16036_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes()); // PCM
    wav.extend(1_u16.to_le_bytes()); // mono
    wav.extend(8000_u32.to_le_bytes());
    wav.extend(16000_u32.to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(16000_u32.to_le_bytes());
    wav.resize(16044, 0);
    t.write("pcm.wav", &wav);
    let opts = qa_probe::QaProbeOptions {
        root_path: Some(t.0.clone()),
        ..Default::default()
    };
    let result = probe_qa_metrics(Path::new("pcm.wav"), &opts, None).unwrap();
    assert!(matches!(result.probe_source, "ffprobe" | "header_fallback"));
    assert_eq!(result.fields.duration_sec, Some(1.0));
    assert_eq!(result.size_bytes, wav.len() as u64);
}

#[test]
fn qa_decimal_rounding_matches_number_to_fixed() {
    let t = Tree::new();
    t.write("clip", "stub");
    for (raw, expected) in [("1.0625", 1.063), ("1.0005", 1.0), ("1.0006", 1.001)] {
        t.write("clip.qa.json", json!({"fps":raw}).to_string());
        let probe = probe_qa_metrics(Path::new("clip"), &probe_opts(&t.0), None).unwrap();
        assert_eq!(probe.fields.fps, Some(expected));
    }
}

#[test]
fn qa_wave_malformed_odd_and_overflow_chunks_do_not_panic() {
    let t = Tree::new();
    let opts = probe_opts(&t.0);

    // Odd-sized JUNK chunk (3 bytes + 1 pad byte) followed by valid fmt and truncated data header.
    let mut odd_wav = Vec::new();
    odd_wav.extend_from_slice(b"RIFF");
    odd_wav.extend_from_slice(&0u32.to_le_bytes());
    odd_wav.extend_from_slice(b"WAVE");
    odd_wav.extend_from_slice(b"JUNK");
    odd_wav.extend_from_slice(&3u32.to_le_bytes());
    odd_wav.extend_from_slice(b"abc\0"); // 3 bytes + 1 pad
    odd_wav.extend_from_slice(b"fmt ");
    odd_wav.extend_from_slice(&16u32.to_le_bytes());
    odd_wav.extend_from_slice(&[0u8; 8]);
    odd_wav.extend_from_slice(&16_000u32.to_le_bytes()); // byte_rate at offset 16
    odd_wav.extend_from_slice(&[0u8; 4]);
    odd_wav.extend_from_slice(b"data");
    odd_wav.extend_from_slice(&32_000u32.to_le_bytes());
    t.write("odd.wav", &odd_wav);
    let odd = probe_qa_metrics(Path::new("odd.wav"), &opts, None).unwrap();
    assert_eq!(odd.fields.duration_sec, Some(2.0));

    // Malformed u32::MAX chunk size and trailing short bytes (< 8) must break cleanly without panic.
    let mut overflow_wav = vec![0u8; 49];
    overflow_wav[..4].copy_from_slice(b"RIFF");
    overflow_wav[8..12].copy_from_slice(b"WAVE");
    overflow_wav[12..16].copy_from_slice(b"JUNK");
    overflow_wav[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    t.write("overflow.wav", &overflow_wav);
    let overflow = probe_qa_metrics(Path::new("overflow.wav"), &opts, None).unwrap();
    assert_eq!(overflow.fields.duration_sec, None);

    // Truncated fmt chunk (len < 24 in remaining slice after JUNK) must not panic or read byte_rate.
    let mut short_fmt = vec![0u8; 44];
    short_fmt[..4].copy_from_slice(b"RIFF");
    short_fmt[8..12].copy_from_slice(b"WAVE");
    short_fmt[12..16].copy_from_slice(b"JUNK");
    short_fmt[16..20].copy_from_slice(&16u32.to_le_bytes());
    short_fmt[36..40].copy_from_slice(b"fmt ");
    short_fmt[40..44].copy_from_slice(&16u32.to_le_bytes());
    t.write("short_fmt.wav", &short_fmt);
    let short_fmt_qa = probe_qa_metrics(Path::new("short_fmt.wav"), &opts, None).unwrap();
    assert_eq!(short_fmt_qa.fields.duration_sec, None);
}
