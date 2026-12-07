use super::path_guard::{
    absolute, is_link, lstat, resolve_canonical_path, resolve_safe_workspace_path,
};
use super::{Result, ToolError, opt_string};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Default, Debug, Deserialize)]
pub struct QaProbeOptions {
    #[serde(alias = "rootPath")]
    pub root_path: Option<PathBuf>,
    #[serde(alias = "minWidth")]
    pub min_width: Option<f64>,
    #[serde(alias = "minHeight")]
    pub min_height: Option<f64>,
    #[serde(alias = "expectedWidth")]
    pub expected_width: Option<f64>,
    #[serde(alias = "expectedHeight")]
    pub expected_height: Option<f64>,
    #[serde(alias = "sidecarPath")]
    pub sidecar_path: Option<PathBuf>,
    #[serde(alias = "useFfprobe")]
    pub use_ffprobe: Option<bool>,
}

pub struct ProbeCommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub trait ProbeCommandRunner {
    fn run(&self, media_path: &Path, args: &[OsString]) -> io::Result<ProbeCommandOutput>;
}

struct SystemFfprobe;
impl ProbeCommandRunner for SystemFfprobe {
    fn run(&self, _: &Path, args: &[OsString]) -> io::Result<ProbeCommandOutput> {
        const OUTPUT_LIMIT: u64 = 2 * 1024 * 1024;
        let mut cmd = Command::new("ffprobe");
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("ffprobe stdout pipe unavailable"))?;
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
            Ok::<_, io::Error>(bytes)
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(result.err().unwrap_or_else(|| {
                        io::Error::new(io::ErrorKind::TimedOut, "ffprobe timed out")
                    }));
                }
            }
        };
        let bytes = reader
            .join()
            .map_err(|_| io::Error::other("ffprobe reader stopped"))??;
        if bytes.len() as u64 > OUTPUT_LIMIT {
            return Err(io::Error::other("ffprobe output limit exceeded"));
        }
        Ok(ProbeCommandOutput {
            exit_code: status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&bytes).into(),
            stderr: String::new(),
        })
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QaFields {
    pub duration_sec: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub fps: Option<f64>,
    pub lufs_integrated: Option<f64>,
    pub peak_db: Option<f64>,
    pub black_frame_ratio: Option<f64>,
    pub subtitle_coverage_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QaProbeMetrics {
    pub media_path: PathBuf,
    pub exists: bool,
    pub size_bytes: u64,
    #[serde(flatten)]
    pub fields: QaFields,
    pub resolution_ok: bool,
    pub probe_source: &'static str,
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.trim().parse().ok())
        .filter(|n| n.is_finite())
}

fn rounded(n: f64) -> f64 {
    // Round the exact binary input, as Number(n.toFixed(3)) does. Multiplying in
    // floating point first can turn a value just below a midpoint into a tie.
    let bits = n.abs().to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let shift = 1075 - exponent.max(1);
    if shift <= 0 {
        return n;
    }
    if shift >= 128 {
        return 0.0;
    }
    let mantissa = (bits & ((1 << 52) - 1)) | if exponent == 0 { 0 } else { 1 << 52 };
    let scaled = (u128::from(mantissa) * 1000 + (1u128 << (shift - 1))) >> shift;
    (scaled as f64 / 1000.0).copysign(n)
}

fn rate(v: &Value) -> Option<f64> {
    let n = if let Some((a, b)) = v.as_str().and_then(|s| s.trim().split_once('/')) {
        let denominator = b.trim().parse::<f64>().ok()?;
        if denominator <= 0.0 {
            return None;
        }
        a.trim().parse::<f64>().ok()? / denominator
    } else {
        number(v)?
    };
    (n > 0.0 && n.is_finite()).then(|| rounded(n))
}

impl QaFields {
    fn extract(obj: &Value) -> Self {
        let pick = |keys: &[&str]| keys.iter().find_map(|k| number(&obj[*k]));
        Self {
            duration_sec: pick(&["durationSec", "duration_sec", "duration"]),
            width: pick(&["width"]),
            height: pick(&["height"]),
            fps: ["fps", "frameRate", "frame_rate"]
                .iter()
                .find_map(|k| obj.get(*k).filter(|v| !v.is_null()))
                .and_then(rate),
            lufs_integrated: pick(&["lufsIntegrated", "lufs_integrated", "integratedLufs"]),
            peak_db: pick(&["peakDb", "peak_db", "truePeakDb", "true_peak_db"]),
            black_frame_ratio: pick(&["blackFrameRatio", "black_frame_ratio"]),
            subtitle_coverage_ratio: pick(&["subtitleCoverageRatio", "subtitle_coverage_ratio"]),
            warnings: vec![],
        }
    }
    fn fill(&mut self, other: Self) {
        self.duration_sec = self.duration_sec.or(other.duration_sec);
        self.width = self.width.or(other.width);
        self.height = self.height.or(other.height);
        self.fps = self.fps.or(other.fps);
        self.lufs_integrated = self.lufs_integrated.or(other.lufs_integrated);
        self.peak_db = self.peak_db.or(other.peak_db);
        self.black_frame_ratio = self.black_frame_ratio.or(other.black_frame_ratio);
        self.subtitle_coverage_ratio = self
            .subtitle_coverage_ratio
            .or(other.subtitle_coverage_ratio);
    }
    fn warning(message: &str) -> Self {
        Self {
            warnings: vec![message.into()],
            ..Self::default()
        }
    }
}

fn parse_ffprobe(s: &str) -> Option<QaFields> {
    let obj: Value = serde_json::from_str(s).ok()?;
    obj.as_object()?;
    let video = obj["streams"]
        .as_array()
        .and_then(|s| s.iter().find(|s| s["codec_type"] == "video"))
        .unwrap_or(&Value::Null);
    let mut qa = QaFields::extract(&obj["qa"]);
    let top = QaFields::extract(&obj);
    let tags = QaFields::extract(&obj["format"]["tags"]);
    qa.duration_sec = number(&obj["format"]["duration"])
        .or_else(|| number(&video["duration"]))
        .or(top.duration_sec)
        .or(qa.duration_sec);
    qa.width = number(&video["width"]).or(top.width).or(qa.width);
    qa.height = number(&video["height"]).or(top.height).or(qa.height);
    qa.fps = rate(&video["avg_frame_rate"])
        .or_else(|| rate(&video["r_frame_rate"]))
        .or(top.fps)
        .or(qa.fps);
    qa.fill(top);
    qa.lufs_integrated = qa.lufs_integrated.or(tags.lufs_integrated);
    qa.peak_db = qa.peak_db.or(tags.peak_db);
    qa.black_frame_ratio = qa.black_frame_ratio.or(tags.black_frame_ratio);
    qa.subtitle_coverage_ratio = qa.subtitle_coverage_ratio.or(tags.subtitle_coverage_ratio);
    Some(qa)
}

fn locate(root: Option<&Path>, path: &Path) -> Result<PathBuf> {
    if let Some(root) = root {
        return Ok(resolve_safe_workspace_path(root, path)?.abs_path);
    }
    let path = absolute(path)?;
    if lstat(&path)?.is_some_and(|s| is_link(&s)) {
        return Err(ToolError::Invalid("symlink probe target blocked".into()));
    }
    resolve_canonical_path(path)
}

fn sidecar(media: &Path, opts: &QaProbeOptions) -> Result<Option<QaFields>> {
    const LIMIT: u64 = 1024 * 1024;
    let mut paths = Vec::new();
    if let Some(path) = &opts.sidecar_path {
        paths.push(locate(opts.root_path.as_deref(), path)?);
    }
    for suffix in [".qa.json", ".meta.json"] {
        let mut candidate = media.as_os_str().to_owned();
        candidate.push(suffix);
        paths.push(candidate.into());
    }
    for path in paths {
        if !lstat(&path)?.is_some_and(|s| !is_link(&s) && s.is_file() && s.len() <= LIMIT) {
            continue;
        }
        let path = locate(opts.root_path.as_deref(), &path)?;
        let mut buf = String::new();
        if File::open(path)
            .and_then(|f| f.take(LIMIT + 1).read_to_string(&mut buf))
            .is_err()
            || buf.len() as u64 > LIMIT
        {
            continue;
        }
        if let Ok(obj) = serde_json::from_str::<Value>(buf.trim_start_matches('\u{feff}'))
            && obj.is_object()
        {
            return Ok(Some(QaFields::extract(&obj)));
        }
    }
    Ok(None)
}

fn be32(buf: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes: [u8; 4] = buf.get(offset..end)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}
fn be64(buf: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    let bytes: [u8; 8] = buf.get(offset..end)?.try_into().ok()?;
    Some(u64::from_be_bytes(bytes))
}
fn le32(buf: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes: [u8; 4] = buf.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

// A child only ever sees its own payload. Malformed, extended and zero-sized boxes
// cannot advance the iterator outside its parent or overflow cursor arithmetic.
fn boxes(mut buf: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let tag = buf.get(4..8)?;
        let (size, header) = match be32(buf, 0)? {
            0 => (buf.len(), 8),
            1 => (usize::try_from(be64(buf, 8)?).ok()?, 16),
            n => (n as usize, 8),
        };
        let payload = buf.get(header..size)?;
        buf = buf.get(size..).unwrap_or_default();
        Some((tag, payload))
    })
}
fn child<'a>(buf: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(buf)
        .find(|(tag, _)| tag == kind)
        .map(|(_, body)| body)
}

fn clock_fields(buf: &[u8]) -> Option<(u32, u64)> {
    match buf.first()? {
        0 => Some((be32(buf, 12)?, be32(buf, 16)? as u64)),
        1 => Some((be32(buf, 20)?, be64(buf, 24)?)),
        _ => None,
    }
}

fn mp4(buf: &[u8]) -> QaFields {
    let Some(moov) = child(buf, b"moov") else {
        return QaFields::warning("mp4_moov_box_not_found_in_header_slice");
    };
    let mut qa = QaFields::default();
    if let Some((scale, dur)) = child(moov, b"mvhd").and_then(clock_fields)
        && scale > 0
        && dur > 0
    {
        qa.duration_sec = Some(rounded(dur as f64 / scale as f64));
    }
    for (_, trak) in boxes(moov).filter(|(t, _)| *t == b"trak") {
        let mdia = child(trak, b"mdia");
        if let Some(tkhd) = child(trak, b"tkhd") {
            let off = if tkhd.first() == Some(&1) { 88 } else { 76 };
            if let (Some(w), Some(h)) = (be32(tkhd, off), be32(tkhd, off + 4)) {
                let w = (w as f64 / 65536.0).round();
                let h = (h as f64 / 65536.0).round();
                if w > 0.0 && h > 0.0 {
                    qa.width = Some(w);
                    qa.height = Some(h);
                }
            }
        }
        let Some(mdia) = mdia else { continue };
        let Some((scale, _)) = child(mdia, b"mdhd").and_then(clock_fields) else {
            continue;
        };
        let stts = child(mdia, b"minf")
            .and_then(|b| child(b, b"stbl"))
            .and_then(|b| child(b, b"stts"));
        if let Some(stts) = stts
            && be32(stts, 4).unwrap_or(0) > 0
            && let Some(delta) = be32(stts, 12).filter(|n| *n > 0 && scale > 0)
        {
            qa.fps = Some(rounded(scale as f64 / delta as f64));
        }
    }
    qa
}

fn wave(buf: &[u8]) -> QaFields {
    if buf.len() < 44 {
        return QaFields::warning("truncated_wav_header");
    }
    let (mut byte_rate, mut data_size) = (0, 0);
    let mut chunks = &buf[12..];
    while chunks.len() >= 8 {
        let Some(tag) = chunks.get(..4) else {
            break;
        };
        let Some(size) = le32(chunks, 4) else {
            break;
        };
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
    QaFields {
        duration_sec: (byte_rate > 0 && data_size > 0)
            .then(|| rounded(f64::from(data_size) / f64::from(byte_rate))),
        ..Default::default()
    }
}

fn header(buf: &[u8]) -> QaFields {
    if buf.is_empty() {
        return QaFields::warning("empty_media_file");
    }
    if buf.len() >= 12 && matches!(&buf[4..8], b"ftyp" | b"moov") {
        return mp4(buf);
    }
    if buf.starts_with(b"RIFF") && buf.get(8..12) == Some(b"WAVE") {
        return wave(buf);
    }
    if buf.starts_with(b"\x89PNG") && buf.get(12..16) == Some(b"IHDR") && buf.len() >= 24 {
        return QaFields {
            width: be32(buf, 16).map(f64::from),
            height: be32(buf, 20).map(f64::from),
            ..Default::default()
        };
    }
    if buf.starts_with(b"\x1a\x45\xdf\xa3") {
        return QaFields::warning("ebml_container_header_only");
    }
    QaFields::warning("unrecognized_media_container_header")
}

pub fn probe_qa_metrics(
    media_path: &Path,
    opts: &QaProbeOptions,
    runner: Option<&dyn ProbeCommandRunner>,
) -> Result<QaProbeMetrics> {
    let media_path = locate(opts.root_path.as_deref(), media_path)?;
    let mut result = QaProbeMetrics {
        media_path,
        exists: false,
        size_bytes: 0,
        fields: Default::default(),
        resolution_ok: false,
        probe_source: "missing",
    };
    let Some(meta) = lstat(&result.media_path)?.filter(|s| s.is_file() && !is_link(s)) else {
        return Ok(result);
    };
    result.exists = true;
    result.size_bytes = meta.len();
    let sidecar = sidecar(&result.media_path, opts)?;
    let runner = runner.or_else(|| {
        (opts.use_ffprobe != Some(false)).then_some(&SystemFfprobe as &dyn ProbeCommandRunner)
    });
    let ffprobe = runner.and_then(|runner| {
        let mut args: Vec<OsString> = [
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ]
        .map(Into::into)
        .into();
        args.push(result.media_path.clone().into_os_string());
        let output = runner.run(&result.media_path, &args).ok()?;
        (output.exit_code == 0)
            .then(|| parse_ffprobe(&output.stdout))
            .flatten()
    });
    (result.probe_source, result.fields) = if let Some(mut fields) = ffprobe {
        if let Some(sidecar) = sidecar {
            fields.fill(sidecar);
        }
        ("ffprobe", fields)
    } else if let Some(fields) = sidecar {
        ("sidecar", fields)
    } else {
        let mut bytes = Vec::new();
        File::open(&result.media_path)?
            .take(512 * 1024)
            .read_to_end(&mut bytes)?;
        ("header_fallback", header(&bytes))
    };
    if let (Some(w), Some(h)) = (result.fields.width, result.fields.height) {
        result.resolution_ok = w > 0.0
            && h > 0.0
            && match (opts.expected_width, opts.expected_height) {
                (Some(expected_w), Some(expected_h)) => w == expected_w && h == expected_h,
                _ => w >= opts.min_width.unwrap_or(720.0) && h >= opts.min_height.unwrap_or(720.0),
            };
    }
    Ok(result)
}

pub(super) fn dispatch(root: &Path, args: &Value) -> Result<Value> {
    let media = opt_string(args, &["media_path", "mediaPath"])?
        .ok_or_else(|| ToolError::Invalid("missing media_path".into()))?;
    let mut opts: QaProbeOptions = serde_json::from_value(args.clone())?;
    if opts.root_path.as_ref().is_some_and(|p| p != root) {
        return Err(ToolError::Invalid(
            "root_path cannot override session workspace".into(),
        ));
    }
    opts.root_path = Some(root.to_path_buf());
    Ok(serde_json::to_value(probe_qa_metrics(
        Path::new(media),
        &opts,
        None,
    )?)?)
}
