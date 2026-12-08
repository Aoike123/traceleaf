use super::hash::{sha1_hex, sha256_hex};
use super::path_guard::{resolve_canonical_path, resolve_safe_workspace_path};
use super::*;
use std::fs;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct Tree(PathBuf);
impl Tree {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let tmp = resolve_canonical_path(std::env::temp_dir()).unwrap();
        loop {
            let path = tmp.join(format!(
                "meridian-w4b-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(e) => panic!("{e}"),
            }
        }
    }
    fn path(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }
    fn dir(&self, p: &str) -> PathBuf {
        let p = self.path(p);
        fs::create_dir_all(&p).unwrap();
        p
    }
    fn write(&self, p: &str, data: impl AsRef<[u8]>) {
        let p = self.path(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }
    fn ctx(&self) -> VideoSessionCtx {
        VideoSessionCtx {
            root_path: self.dir("project"),
            ..Default::default()
        }
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        if self.0.parent() == resolve_canonical_path(std::env::temp_dir()).ok().as_deref()
            && fs::symlink_metadata(&self.0).is_ok_and(|s| s.is_dir() && !path_guard::is_link(&s))
        {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
}

pub(super) fn link_dir(from: &Path, to: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(from, to).unwrap();
        true
    }
    #[cfg(windows)]
    {
        match std::os::windows::fs::symlink_dir(from, to) {
            Ok(()) => true,
            Err(e) if matches!(e.raw_os_error(), Some(5 | 1314)) => false,
            Err(e) => panic!("cannot create test link: {e}"),
        }
    }
}

pub(super) fn legacy_fixture(t: &Tree) -> PathBuf {
    let asset=json!({"id":"title-card","label":"Title","api_key":"hidden","cordisSession":"private",
        "dependencies":[concat!("@","deepseek","-ai/old-pack"),"dsh_plugin","ordinary"],"nested":{"host":"ws://localhost:4200/q"},
        "note":r"Keep  Bearer xyz+/= and \\.\pipe\old  here"}).to_string();
    t.write("legacy/assets/presets/a.json", &asset);
    t.write("legacy/assets/presets/b.json", &asset);
    t.write(
        "legacy/assets/store/one/record.json",
        r#"{"id":"record_01","type":"media.ref","label":"Binary","tags":["foo",2]}"#,
    );
    t.write("legacy/assets/store/one/content.bin", [1, 2, 3, 4]);
    t.write("legacy/assets/trash/ignored", "gone");
    t.write("legacy/methods/sop.json",r#"{"title":"SOP","id":"tech-sop","version":2,"dsh_id":"x","gates":[{"max":65}],"steps":["Use sk-abcdefgh"]}"#);
    t.write(
        "legacy/methods/hook.md",
        "# Hook\nA dsh_token with http://127.0.0.1:9999/token and unix:///foo.",
    );
    t.path("legacy")
}

pub(super) fn bx(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
    [
        ((data.len() + 8) as u32).to_be_bytes().as_slice(),
        tag,
        data,
    ]
    .concat()
}
pub(super) fn movie(version: u8) -> Vec<u8> {
    let mut mvhd = vec![0; 32];
    mvhd[0] = version;
    let (scale, duration, dim) = if version == 1 {
        (20, 24, 88)
    } else {
        (12, 16, 76)
    };
    mvhd[scale..scale + 4].copy_from_slice(&1000_u32.to_be_bytes());
    if version == 1 {
        mvhd[duration..duration + 8].copy_from_slice(&12500_u64.to_be_bytes());
    } else {
        mvhd[duration..duration + 4].copy_from_slice(&12500_u32.to_be_bytes());
    }
    let mut tkhd = vec![0; dim + 8];
    tkhd[0] = version;
    tkhd[dim..dim + 4].copy_from_slice(&(1920_u32 << 16).to_be_bytes());
    tkhd[dim + 4..].copy_from_slice(&(1080_u32 << 16).to_be_bytes());
    let mut mdhd = mvhd.clone();
    mdhd[scale..scale + 4].copy_from_slice(&90000_u32.to_be_bytes());
    let mut stts = vec![0; 16];
    stts[4..8].copy_from_slice(&1_u32.to_be_bytes());
    stts[8..12].copy_from_slice(&375_u32.to_be_bytes());
    stts[12..].copy_from_slice(&3000_u32.to_be_bytes());
    let mdia = bx(
        b"mdia",
        &[
            bx(b"mdhd", &mdhd),
            bx(b"minf", &bx(b"stbl", &bx(b"stts", &stts))),
        ]
        .concat(),
    );
    let trak = bx(b"trak", &[bx(b"tkhd", &tkhd), mdia].concat());
    [
        bx(b"ftyp", b"isom"),
        bx(b"moov", &[bx(b"mvhd", &mvhd), trak].concat()),
    ]
    .concat()
}

pub(super) fn probe_opts(root: &Path) -> qa_probe::QaProbeOptions {
    qa_probe::QaProbeOptions {
        root_path: Some(root.into()),
        use_ffprobe: Some(false),
        ..Default::default()
    }
}

mod documents;
mod files;
mod imports;
mod media_probe;
mod paths;
