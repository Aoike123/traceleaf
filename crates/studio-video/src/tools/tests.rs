use super::hash::{sha1_hex, sha256_hex};
use super::path_guard::{resolve_canonical_path, resolve_safe_workspace_path};
use super::*;
use std::fs;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

struct Tree(PathBuf);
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

fn link_dir(from: &Path, to: &Path) -> bool {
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

#[test]
fn path_guard_checks_both_separator_styles_and_new_suffixes() {
    let t = Tree::new();
    let root = t.dir("project");
    for p in [
        "",
        ".",
        "..",
        "a/../b",
        r"..\other",
        "/\0",
        r"\\server\share",
        "//server/share",
        "a/.MERIDIAN/b",
        r"a\.Vw\b",
        r"C:file",
        "a.txt:payload",
        "NUL.txt",
        "COM1",
        "dir./a",
    ] {
        assert!(resolve_safe_workspace_path(&root, p).is_err(), "{p:?}");
    }
    assert_eq!(
        resolve_safe_workspace_path(&root, r"new\more/file.md")
            .unwrap()
            .abs_path,
        root.join("new/more/file.md")
    );
    assert!(resolve_safe_workspace_path(&root, t.path("project-other/file.md")).is_err());
    assert_eq!(
        resolve_canonical_path(root.join("new/t.txt")).unwrap(),
        root.join("new/t.txt")
    );
    assert!(!root.join("new").exists());
}

#[test]
fn symlink_ancestors_cannot_escape_or_alias_metadata() {
    let t = Tree::new();
    let root = t.dir("project");
    if !link_dir(&t.dir("other"), &root.join("out")) {
        #[cfg(windows)]
        {
            // Restricted Windows tokens can inspect the standard All Users junction.
            let home = std::env::home_dir().unwrap();
            let users = home.parent().unwrap();
            let junction = users.join("All Users");
            assert!(path_guard::is_link(
                &fs::symlink_metadata(&junction).unwrap()
            ));
            assert!(path_guard::no_symlinks(&junction.join("new")).is_err());
            assert!(resolve_safe_workspace_path(users, &junction).is_err());
            assert!(resolve_safe_workspace_path(users, junction.join("new/file.txt")).is_err());
            assert!(!scanner::plain_dir(&junction));
            return;
        }
    }
    assert!(link_dir(&t.dir("project/.meridian"), &root.join("hidden")));
    assert!(link_dir(&t.dir("project/plain"), &root.join("alias")));
    assert!(resolve_safe_workspace_path(&root, "out/new/file.txt").is_err());
    assert!(resolve_safe_workspace_path(&root, "hidden/file.txt").is_err());
    assert!(resolve_safe_workspace_path(&root, "alias").is_err());
    assert_eq!(
        resolve_safe_workspace_path(&root, "alias/file.txt")
            .unwrap()
            .abs_path,
        root.join("plain/file.txt")
    );
    assert!(node_write(&root, &json!({"path":"out/new/file.txt","text":"x"})).is_err());
    assert!(!t.path("other/new").exists());
}

#[test]
fn workspace_shape_depth_first_hash_and_canvas() {
    let t = Tree::new();
    let ctx = t.ctx();
    for p in [
        "z.MD",
        ".env",
        "_notes",
        "A-Z",
        "A.txt",
        "aDir/first.txt",
        "aDir/nested.MD",
        "target/skip",
        "docs/.git/skip",
        ".vw/skip",
    ] {
        t.write(&format!("project/{p}"), "a");
    }
    assert_eq!(
        read_canvas(&ctx.root_path).unwrap(),
        json!({"exists":false})
    );
    t.write("project/canvas.json", r#"{"nodes":[]}"#);
    let out =
        dispatch_local_tool(&t.path("data"), &[], &ctx, "vw_workspace_scan", &json!({})).unwrap();
    assert!(out.ok && out.wrote_targets.is_empty());
    assert_eq!(
        out.content,
        vec![json!({"scan":{
            "root_path":ctx.root_path,"has_canvas":true,"total_files":8,"truncated":false,
            "by_extension":{"(no_ext)":3,".txt":2,".md":2,".json":1},
            "sample_files":["_notes",".env","A-Z","A.txt","aDir/first.txt","aDir/nested.MD","canvas.json","z.MD"],
            "state_hash":"aec22c8c9e13ec6d"
        }})]
    );
    assert_eq!(
        read_canvas(&ctx.root_path).unwrap()["canvas"],
        json!({"nodes":[]})
    );
    t.write("project/canvas.json", "malformed");
    assert!(read_canvas(&ctx.root_path).unwrap()["error"].is_string());
    assert_eq!(render_context(&ctx).unwrap().state_hash, "aec22c8c9e13ec6d");
    assert_eq!(
        verify_edits(&ctx, &["good.md".into(), "../bad".into(), ".vw/a".into()]).len(),
        2
    );
}

#[test]
fn scanner_depth_limit_and_sample_size() {
    let t = Tree::new();
    let root = t.dir("p");
    for i in 0..45 {
        t.write(&format!("p/{i:02}.txt"), "");
    }
    t.write(&format!("p/{}yes", "d/".repeat(10)), "");
    t.write(&format!("p/{}no", "d/".repeat(11)), "");
    let scan = scan_workspace(&root).unwrap();
    assert_eq!(
        (scan.total_files, scan.sample_files.len(), scan.truncated),
        (46, 40, false)
    );
}

#[test]
fn node_slices_types_hashes_eol_and_atomic_patch() {
    let t = Tree::new();
    let ctx = t.ctx();
    let root = &ctx.root_path;
    let call = |name, args| dispatch_local_tool(&t.path("data"), &[], &ctx, name, &args);
    let first = call(
        "vw_node_write",
        json!({"path":"sub/a.MD","text":"x\r\ny\r\ny\r\n"}),
    )
    .unwrap();
    assert_eq!(first.wrote_targets, ["sub/a.MD"]);
    assert_eq!(first.content[0]["created"], true);
    let read = node_read(root, &json!({"path":"sub/a.MD","start":2,"end":99})).unwrap();
    assert_eq!(read["text"], "y\ny\n");
    assert_eq!(read["total_lines"], 4);
    assert_eq!(read["end"], 4);
    assert_eq!(read["hash"], sha1_hex("x\r\ny\r\ny\r\n"));
    assert_eq!(read["node_type"], "md");
    assert_eq!(read["editable"], true);
    let args = json!({"path":"sub/a.MD","expected_hash":read["hash"],"revision":read["hash"],"base_mtime":read["mtime"],
        "patch":[{"oldText":"y","newText":"a\nb"},{"oldText":"x","newText":""}]});
    let saved = node_write(root, &args).unwrap();
    let bytes = fs::read(root.join("sub/a.MD")).unwrap();
    assert_eq!(bytes, b"\r\na\r\nb\r\ny\r\n");
    assert_eq!(saved["hash"], sha1_hex(bytes));
    assert!(node_write(root, &args).is_err());
    assert!(node_write(root, &json!({"path":"sub/a.MD","text":"x","base_mtime":0})).is_err());
    assert!(node_read(root, &json!({"path":"sub/a.MD","start":0})).is_err());
    for (name, kind) in [
        ("thing.COMPOSITION.json", "composition"),
        ("image.svg", "image"),
        ("unknown.zzz", "file"),
    ] {
        t.write(&format!("project/{name}"), "");
        let read = node_read(root, &json!({"path":name})).unwrap();
        assert_eq!(read["editable"], false);
        assert_eq!(read["node_type"], kind);
        assert!(node_write(root, &json!({"path":name,"text":"x"})).is_err());
    }
    assert_eq!(fs::read_dir(root.join("sub")).unwrap().count(), 1);
}

#[test]
fn deleted_targets_fail_closed_for_each_guard() {
    let t = Tree::new();
    let ctx = t.ctx();
    for (kind, name) in [
        ("vw_voice_update", "sub/x.voice.json"),
        ("vw_node_write", "sub/x.txt"),
    ] {
        for (key, v) in [
            ("revision", json!("old")),
            ("expected_hash", json!("old")),
            ("base_mtime", json!(0)),
        ] {
            let mut args = json!({"path":name,"text":"x","create_if_missing":true});
            args[key] = v;
            let error = dispatch_local_tool(&t.path("data"), &[], &ctx, kind, &args).unwrap_err();
            assert!(matches!(error, ToolError::Conflict(_)), "{error}");
        }
    }
    assert!(!ctx.root_path.join("sub").exists());
}

#[test]
fn concurrent_optimistic_writers_publish_only_one_revision() {
    let t = Tree::new();
    let ctx = t.ctx();
    t.write("project/a.md", "initial");
    let barrier = std::sync::Barrier::new(8);
    std::thread::scope(|s| {
        let mut handles = vec![];
        for i in 0..8 {
            let (root, b) = (&ctx.root_path, &barrier);
            handles.push(s.spawn(move || {
                b.wait();
                node_write(root,&json!({"path":"a.md","expected_hash":sha1_hex("initial"),"text":i.to_string()}))
            }));
        }
        assert_eq!(
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(Result::is_ok)
                .count(),
            1
        );
    });
    assert_eq!(fs::read_dir(&ctx.root_path).unwrap().count(), 1);
}

#[test]
fn voice_revision_hashes_exact_worker_serialization_and_text_patch() {
    let t = Tree::new();
    let root = t.dir("p");
    let raw = r#"{"title":"One","version":1,"voice":null,"sentences":[{"text":"Hi","id":"s","state":"empty"}],"updatedAt":"2025-01-02T00:00:00Z"}"#;
    let v = voice_update(
        &root,
        &json!({"path":"x.voice.json","text":format!("\u{feff}{raw}")}),
    )
    .unwrap();
    assert_eq!(
        v["revision"],
        "17ecfb95f1aec1732f963138247624e23c4295a36115ead06b49fc50f094f5a1"
    );
    assert_eq!(v["hash"], "a5352bb32ce367f0f492a5c3fcbdda76cfa1cc9c");
    let next=voice_update(&root,&json!({"path":"x.voice.json","expected_hash":v["hash"],"revision":v["revision"],"base_mtime":v["mtime"],
        "patch":[{"oldText":"\"Hi\"","newText":"\"Bye\""}]})).unwrap();
    assert_eq!(next["document"]["sentences"][0]["text"], "Bye");
    assert_eq!(
        next["revision"],
        sha256_hex(fs::read(root.join("x.voice.json")).unwrap())
    );
    assert!(
        voice_update(
            &root,
            &json!({"path":"x.voice.json","revision":v["revision"],"patch":{"title":"late"}})
        )
        .is_err()
    );
}

fn audio(file: &str, duration: f64) -> Value {
    json!({"file":file,"duration":duration,"sha256":"a".repeat(64)})
}
fn voice_doc() -> Value {
    json!({"version":1,"title":"demo","voice":null,"updatedAt":"2025-12-31T00:00:00.510+08:00","audio":audio("mix.wav",5.0),
        "sentences":[{"id":"a","text":"first","state":"ready","audio":audio("a.wav",1.5),"gapAfter":0.25,
            "error":"old","diff":[],"recognized":"one","words":[{"text":"one","start":0,"end":1.5}]},
            {"id":"b","text":"none","state":"empty","gapAfter":10},
            {"id":"c","text":"last","state":"ready","audio":audio("c.wav",2.5),"gapAfter":10}]})
}

#[test]
fn voice_structured_edit_preserves_audio_and_invalidates_stale_transcripts() {
    let doc = voice_doc();
    let timed = timing(&validate_voice(&doc).unwrap()).unwrap();
    assert_eq!(timed.duration, 4.25);
    assert_eq!(timed.sentences[2]["start"], 1.75);
    let title = edit_voice(&doc, &json!({"title":"new"})).unwrap();
    assert_eq!(title["audio"], doc["audio"]);
    let reordered = edit_voice(
        &doc,
        &json!({"sentences": [
            {"id": "c", "text": "last"}, {"id": "a", "text": "first"}
        ]}),
    )
    .unwrap();
    assert_eq!(
        reordered["sentences"][0]["audio"],
        doc["sentences"][2]["audio"]
    );
    assert_eq!(reordered["sentences"][1]["recognized"], "one");
    let changed = edit_voice(&doc, &json!({"voice":format!("m_{}","a".repeat(32))})).unwrap();
    assert!(changed.get("audio").is_none());
    let row = &changed["sentences"][0];
    assert_eq!(row["state"], "stale");
    assert_eq!(row["audio"], doc["sentences"][0]["audio"]);
    for k in ["error", "diff", "recognized"] {
        assert!(row.get(k).is_none());
    }
    let t = Tree::new();
    let root = t.dir("p");
    let new = voice_update(
        &root,
        &json!({"path":"audio/demo.voice.json","patch":{"sentences":[{"id":"a","text":"hi"}]}}),
    )
    .unwrap();
    assert_eq!(new["document"]["title"], "demo");
    assert_eq!(new["document"]["sentences"][0]["state"], "empty");
}

#[test]
fn voice_rejects_invalid_audio_ids_words_fields_and_dates() {
    for (pointer, value) in [
        ("/version", json!(2)),
        ("/updatedAt", json!("2025-13-40")),
        ("/voice", json!("v0")),
        ("/sentences/1/id", json!("a")),
        ("/sentences/0/audio/file", json!("../audio.wav")),
        ("/audio/file", json!("a.wav")),
        ("/sentences/0/audio/duration", json!(0)),
        ("/sentences/0/words/0/end", json!(1.6)),
        ("/sentences/0/gapAfter", json!(61)),
        ("/sentences/0/audio", Value::Null),
        ("/sentences/0/text", json!("\0")),
    ] {
        let mut doc = voice_doc();
        *doc.pointer_mut(pointer).unwrap() = value;
        assert!(validate_voice(&doc).is_err(), "{pointer}");
    }
    let mut doc = voice_doc();
    doc["extra"] = json!(0);
    assert!(validate_voice(&doc).is_err());
}

#[test]
fn checked_read_rejects_a_replaced_file_even_with_identical_metadata_length() {
    let t = Tree::new();
    let path = t.path("doc.txt");
    t.write("doc.txt", "first");
    let opened = path_guard::open_regular(&path).unwrap();
    fs::rename(&path, t.path("original")).unwrap();
    t.write("doc.txt", "other");
    assert!(path_guard::verify_open(&path, &opened).is_err());
    assert_eq!(
        node_read(&t.0, &json!({"path":"doc.txt"})).unwrap()["text"],
        "other"
    );
}

#[test]
fn publication_rejects_replaced_temp_and_leaves_the_replacement_intact() {
    let t = Tree::new();
    let dest = t.path("doc.txt");
    t.write("doc.txt", "previous");
    let swapped = std::cell::RefCell::new(None);
    let result = storage::atomic_write(
        &dest,
        |_| Ok(()),
        |f| Ok(f.write_all(b"new")?),
        || {
            let temp = fs::read_dir(&t.0)?
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|ext| ext == "tmp"))
                .unwrap();
            fs::rename(&temp, t.path("original-temp"))?;
            fs::write(&temp, b"replacement")?;
            *swapped.borrow_mut() = Some(temp);
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(&dest).unwrap(), b"previous");
    assert_eq!(
        fs::read(swapped.into_inner().unwrap()).unwrap(),
        b"replacement"
    );
}

#[test]
fn atomic_publication_rechecks_after_staging_and_cleans_up() {
    let t = Tree::new();
    let dest = t.path("doc.txt");
    t.write("doc.txt", "old");
    let published = std::cell::Cell::new(false);
    let result = storage::atomic_write(
        &dest,
        |p| {
            if published.get() && p == dest {
                return Err(ToolError::Invalid("changed target".into()));
            }
            Ok(())
        },
        |file| Ok(file.write_all(b"new")?),
        || {
            published.set(true);
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(dest).unwrap(), b"old");
    assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
}

fn legacy_fixture(t: &Tree) -> PathBuf {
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

fn bx(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
    [
        ((data.len() + 8) as u32).to_be_bytes().as_slice(),
        tag,
        data,
    ]
    .concat()
}
fn movie(version: u8) -> Vec<u8> {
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

fn probe_opts(root: &Path) -> qa_probe::QaProbeOptions {
    qa_probe::QaProbeOptions {
        root_path: Some(root.into()),
        use_ffprobe: Some(false),
        ..Default::default()
    }
}

#[test]
fn scanning_and_node_reads_enforce_the_worker_limits() {
    let t = Tree::new();
    for i in 0..2001 {
        t.write(&format!("{i:04}.txt"), b"");
    }
    let scan = scan_workspace(&t.0).unwrap();
    assert!(scan.truncated);
    assert_eq!(scan.total_files, 2000);
    assert_eq!(scan.by_extension[".txt"], 2000);
    let file = fs::File::create(t.path("big.txt")).unwrap();
    file.set_len(4 * 1024 * 1024 + 1).unwrap();
    assert!(node_read(&t.0, &json!({"path":"big.txt","start":1,"end":1})).is_err());
}

#[test]
fn legacy_voice_timestamps_survive_full_text_updates() {
    for raw in [
        "2024/6/3",
        "05 Oct 2011 14:48 GMT",
        "Tue, 01 Jul 2003 10:52:37 +0200",
        "+012345-01-01T00:00:00Z",
        "2025-01-01T24:00:00.000Z",
    ] {
        let mut doc = voice_doc();
        doc["updatedAt"] = json!(raw);
        assert_eq!(validate_voice(&doc).unwrap()["updatedAt"], raw);
    }
}

#[cfg(windows)]
#[test]
fn windows_sharing_retry_rechecks_before_rename() {
    use std::cell::{Cell, RefCell};
    use std::os::windows::fs::OpenOptionsExt;
    let t = Tree::new();
    t.write("doc.txt", "before");
    let dest = t.path("doc.txt");
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(&dest)
        .unwrap();
    let holder = RefCell::new(Some(reader));
    let attempts = Cell::new(0);
    storage::atomic_write(
        &dest,
        |_| Ok(()),
        |f| Ok(f.write_all(b"after")?),
        || {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 2 {
                holder.borrow_mut().take();
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(attempts.get(), 2);
    assert_eq!(fs::read(dest).unwrap(), b"after");
}

#[test]
fn composition_write_validates_path_schema_and_cas_guards() {
    let t = Tree::new();
    let ctx = t.ctx();
    let call =
        |args| dispatch_local_tool(&t.path("data"), &[], &ctx, "vw_composition_write", &args);

    // Reject non-.composition.json paths and traversal/hidden dirs
    for bad_path in [
        "main.json",
        ".composition.json",
        "../out.composition.json",
        ".meridian/a.composition.json",
    ] {
        assert!(
            call(json!({
                "path": bad_path,
                "composition": {"version": 1, "width": 1920, "height": 1080, "fps": 30, "duration": 10, "layers": []}
            }))
            .is_err(),
            "{bad_path}"
        );
    }

    // Reject invalid schemas (missing version, non-finite/non-positive dimensions, missing tracks/layers)
    for bad_doc in [
        json!("not-an-object"),
        json!({"version": 2, "width": 1920, "height": 1080, "fps": 30, "duration": 10, "layers": []}),
        json!({"version": 1, "width": 0, "height": 1080, "fps": 30, "duration": 10, "layers": []}),
        json!({"version": 1, "width": 1920, "height": -1, "fps": 30, "duration": 10, "layers": []}),
        json!({"version": 1, "width": 1920, "height": 1080, "fps": 0, "duration": 10, "layers": []}),
        json!({"version": 1, "width": 1920, "height": 1080, "fps": 30, "duration": 0, "layers": []}),
        json!({"version": 1, "width": 1920, "height": 1080, "fps": 30, "duration": 10}),
        json!({"version": 1, "width": 1920, "height": 1080, "fps": 30, "duration": 10, "layers": "bad"}),
        json!({"version": 1, "width": 1920, "height": 1080, "fps": 30, "duration": 10, "tracks": [123]}),
        json!({"version": 1, "width": 1920, "height": 1080, "fps": 30, "duration": 10, "layers": [], "sources": []}),
    ] {
        assert!(
            call(json!({"path": "main.composition.json", "composition": bad_doc})).is_err(),
            "{bad_doc}"
        );
    }

    // Reject both or neither text/composition
    assert!(call(json!({"path": "main.composition.json"})).is_err());
    assert!(
        call(json!({
            "path": "main.composition.json",
            "text": "{}",
            "composition": {}
        }))
        .is_err()
    );

    // Valid UI-style composition object (with tracks + layers)
    let valid = json!({
        "version": 1,
        "id": "comp_main",
        "name": "Main",
        "width": 1920,
        "height": 1080,
        "fps": 30,
        "duration": 15.5,
        "sources": {},
        "tracks": [{"id": "t1", "label": "V1", "kind": "video", "order": 1}],
        "layers": []
    });
    let created = call(json!({"path": "main.composition.json", "composition": valid})).unwrap();
    assert!(created.ok);
    assert_eq!(created.wrote_targets, ["main.composition.json"]);
    assert_eq!(created.content[0]["created"], true);
    assert_eq!(created.content[0]["node_type"], "composition");

    // vw_node_write must continue rejecting raw .composition.json
    assert!(
        node_write(
            &ctx.root_path,
            &json!({"path": "main.composition.json", "text": "{}"})
        )
        .is_err()
    );

    // CAS guards: stale hash/mtime/revision must fail closed with Conflict; valid CAS succeeds via `text`
    let err = call(json!({
        "path": "main.composition.json",
        "expected_hash": "0000000000000000000000000000000000000000",
        "composition": valid
    }))
    .unwrap_err();
    assert!(matches!(err, ToolError::Conflict(_)));

    let mut next_doc = valid.clone();
    next_doc["duration"] = json!(20.0);
    let updated = call(json!({
        "path": "main.composition.json",
        "expected_hash": created.content[0]["hash"],
        "revision": created.content[0]["revision"],
        "base_mtime": created.content[0]["mtime"],
        "text": format!("\u{feff}{}", next_doc)
    }))
    .unwrap();
    assert_eq!(updated.content[0]["document"]["duration"], json!(20.0));
}

#[test]
fn list_dir_returns_full_tree_without_40_file_cap_and_filters_hidden_roots() {
    let t = Tree::new();
    let ctx = t.ctx();
    for i in 0..55 {
        t.write(&format!("project/clips/c{i:02}.mp4"), "clip");
    }
    t.write("project/canvas.json", "{}");
    t.write("project/.meridian/secret.json", "hidden");
    t.write("project/.vw/secret.json", "hidden");
    t.write("project/node_modules/pkg/index.js", "skip");

    let out = dispatch_local_tool(&t.path("data"), &[], &ctx, "vw_list_dir", &json!({})).unwrap();
    assert!(out.ok);
    let payload = &out.content[0];
    assert_eq!(payload["total_files"], 56);
    assert_eq!(payload["total_dirs"], 1);
    assert_eq!(payload["truncated"], false);
    let entries = payload["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 57);
    assert!(
        entries
            .iter()
            .any(|e| e["path"] == "clips" && e["dir"] == true)
    );
    assert!(
        entries
            .iter()
            .any(|e| e["path"] == "clips/c54.mp4" && e["kind"] == "video")
    );
    assert!(
        !entries
            .iter()
            .any(|e| e["path"].as_str().unwrap().contains(".meridian"))
    );
    assert!(
        !entries
            .iter()
            .any(|e| e["path"].as_str().unwrap().contains(".vw"))
    );
    assert!(
        !entries
            .iter()
            .any(|e| e["path"].as_str().unwrap().contains("node_modules"))
    );

    // Non-recursive listing of root returns only direct children
    let shallow = dispatch_local_tool(
        &t.path("data"),
        &[],
        &ctx,
        "vw_list_dir",
        &json!({"recursive": false}),
    )
    .unwrap();
    assert_eq!(shallow.content[0]["total_entries"], 2);

    // Unsafe paths are rejected
    for bad in ["../other", ".meridian", ".vw"] {
        assert!(
            dispatch_local_tool(
                &t.path("data"),
                &[],
                &ctx,
                "vw_list_dir",
                &json!({"path": bad}),
            )
            .is_err()
        );
    }
}

#[test]
fn file_ops_mkdir_rename_move_delete_and_restore_work_safely_with_trash() {
    let t = Tree::new();
    let ctx = t.ctx();
    let data = t.path("data");
    let call = |args| dispatch_local_tool(&data, &[], &ctx, "vw_file_ops", &args);

    let mk = call(json!({"action": "mkdir", "path": "assets/raw"})).unwrap();
    assert_eq!(mk.content[0]["created"], true);
    assert!(ctx.root_path.join("assets/raw").is_dir());
    let mk_again = call(json!({"action": "mkdir", "path": "assets/raw"})).unwrap();
    assert_eq!(mk_again.content[0]["created"], false);

    t.write("project/assets/raw/take1.txt", "hello");
    t.write("project/assets/raw/existing.txt", "keep");

    // Rename refuses overwrite of existing target
    let conflict = call(json!({
        "action": "rename",
        "path": "assets/raw/take1.txt",
        "target_path": "assets/raw/existing.txt"
    }))
    .unwrap_err();
    assert!(matches!(conflict, ToolError::Conflict(_)));

    let renamed = call(json!({
        "action": "rename",
        "path": "assets/raw/take1.txt",
        "target_path": "assets/raw/take1_final.txt"
    }))
    .unwrap();
    assert_eq!(
        renamed.wrote_targets,
        ["assets/raw/take1.txt", "assets/raw/take1_final.txt"]
    );
    assert!(!ctx.root_path.join("assets/raw/take1.txt").exists());
    assert_eq!(
        fs::read_to_string(ctx.root_path.join("assets/raw/take1_final.txt")).unwrap(),
        "hello"
    );

    let moved = call(json!({
        "action": "move",
        "path": "assets/raw/take1_final.txt",
        "target_path": "shots/take1_final.txt"
    }))
    .unwrap();
    assert_eq!(moved.content[0]["target_path"], "shots/take1_final.txt");
    assert!(ctx.root_path.join("shots/take1_final.txt").is_file());

    // Soft-delete via ManagedTrashStore (nothing hidden created inside project_root)
    let deleted = call(json!({"action": "delete", "path": "shots/take1_final.txt"})).unwrap();
    let trash_id = deleted.content[0]["trash_id"].as_str().unwrap().to_string();
    assert!(!ctx.root_path.join("shots/take1_final.txt").exists());
    assert!(!ctx.root_path.join(".meridian").exists());
    assert!(!ctx.root_path.join(".vw").exists());

    // Restore by trash_id
    let restored = call(json!({"action": "restore", "trash_id": trash_id})).unwrap();
    assert_eq!(restored.content[0]["path"], "shots/take1_final.txt");
    assert_eq!(
        fs::read_to_string(ctx.root_path.join("shots/take1_final.txt")).unwrap(),
        "hello"
    );

    // Delete and restore by path
    call(json!({"action": "delete", "path": "shots/take1_final.txt"})).unwrap();
    let restored_by_path =
        call(json!({"action": "restore", "path": "shots/take1_final.txt"})).unwrap();
    assert_eq!(restored_by_path.content[0]["path"], "shots/take1_final.txt");
    assert_eq!(
        fs::read_to_string(ctx.root_path.join("shots/take1_final.txt")).unwrap(),
        "hello"
    );

    // Traversal is rejected
    assert!(call(json!({"action": "mkdir", "path": "../escape"})).is_err());
    assert!(call(json!({"action": "delete", "path": "../escape"})).is_err());
}

#[test]
fn storage_host_file_lock_child_worker() {
    let Ok(target_raw) = std::env::var("MERIDIAN_VIDEO_LOCK_TARGET") else {
        return;
    };
    let ready_flag = std::env::var("MERIDIAN_VIDEO_LOCK_READY").unwrap();
    let release_flag = std::env::var("MERIDIAN_VIDEO_LOCK_RELEASE").unwrap();
    let target = std::path::PathBuf::from(target_raw);
    super::storage::with_target_lock(&target, || {
        fs::write(&ready_flag, b"locked").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !std::path::Path::new(&release_flag).exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for parent release signal"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        fs::write(&target, b"from-child").unwrap();
        Ok(())
    })
    .unwrap();
    println!("VIDEO_LOCK_CHILD_DONE");
}

#[test]
fn storage_host_file_lock_serializes_writers_across_processes() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let tmp = Tree::new();
    let target = tmp.path("shared.json");
    fs::write(&target, b"initial").unwrap();
    let ready_flag = tmp.path("ready.flag");
    let release_flag = tmp.path("release.flag");

    let exe = std::env::current_exe().unwrap();
    let mut child = Command::new(exe)
        .args([
            "--exact",
            "tools::tests::storage_host_file_lock_child_worker",
            "--nocapture",
        ])
        .env("MERIDIAN_VIDEO_LOCK_TARGET", &target)
        .env("MERIDIAN_VIDEO_LOCK_READY", &ready_flag)
        .env("MERIDIAN_VIDEO_LOCK_RELEASE", &release_flag)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let wait_ready = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ready_flag.exists() {
        assert!(
            std::time::Instant::now() < wait_ready,
            "child did not acquire target lock in time"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let acquired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let acquired_bg = std::sync::Arc::clone(&acquired);
    let target_bg = target.clone();
    let parent_handle = std::thread::spawn(move || {
        super::storage::with_target_lock(&target_bg, || {
            acquired_bg.store(true, std::sync::atomic::Ordering::SeqCst);
            assert_eq!(fs::read(&target_bg).unwrap(), b"from-child");
            fs::write(&target_bg, b"from-parent").unwrap();
            Ok(())
        })
        .unwrap();
    });

    std::thread::sleep(std::time::Duration::from_millis(150));
    assert!(
        !acquired.load(std::sync::atomic::Ordering::SeqCst),
        "parent must remain blocked while child process holds HostFileLock"
    );

    fs::write(&release_flag, b"go").unwrap();
    parent_handle.join().unwrap();

    let mut line = String::new();
    while reader.read_line(&mut line).unwrap() > 0 {
        if line.contains("VIDEO_LOCK_CHILD_DONE") {
            break;
        }
        line.clear();
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "child process failed: {status}");
    assert_eq!(fs::read(&target).unwrap(), b"from-parent");
    let _ = fs::remove_dir_all(&tmp.0);
}

#[test]
fn reserved_directories_reject_git_meridian_vw_case_dot_short_names_and_symlinks() {
    let t = Tree::new();
    let ctx = t.ctx();
    let root = &ctx.root_path;
    let data = t.path("data");
    t.write("project/.git/HEAD", "ref: refs/heads/main\n");
    t.write("project/.meridian/state.json", "{}");
    t.write("project/.vw/canvas.json", "{}");
    t.write("project/notes.txt", "keep");

    let call_file_ops = |args| dispatch_local_tool(&data, &[], &ctx, "vw_file_ops", &args);

    for bad in [
        ".git",
        ".GIT",
        ".Git/HEAD",
        ".git.",
        ".git ",
        "sub/.git/config",
        ".meridian",
        ".MERIDIAN",
        ".meridian.",
        ".vw",
        ".VW",
        ".vw.",
    ] {
        assert!(
            resolve_safe_workspace_path(root, bad).is_err(),
            "path_guard should reject {bad}"
        );
        assert!(
            node_read(root, &json!({"path": bad})).is_err(),
            "node_read should reject {bad}"
        );
        assert!(
            node_write(root, &json!({"path": bad, "text": "x"})).is_err(),
            "node_write should reject {bad}"
        );
        assert!(
            call_file_ops(json!({"action": "mkdir", "path": bad})).is_err(),
            "mkdir should reject {bad}"
        );
        assert!(
            call_file_ops(json!({"action": "delete", "path": bad})).is_err(),
            "delete should reject {bad}"
        );
        assert!(
            call_file_ops(json!({"action": "rename", "path": "notes.txt", "target_path": bad}))
                .is_err(),
            "rename target should reject {bad}"
        );
        assert!(
            call_file_ops(json!({"action": "rename", "path": bad, "target_path": "escaped.txt"}))
                .is_err(),
            "rename source should reject {bad}"
        );
    }

    assert!(
        composition_write(
            root,
            &json!({
                "path": ".GIT/a.composition.json",
                "composition": {"version": 1, "width": 1920, "height": 1080, "fps": 30, "duration": 10, "layers": []}
            })
        )
        .is_err()
    );
    assert_eq!(
        verify_edits(&ctx, &[".git/HEAD".into(), ".GIT".into()]).len(),
        2
    );

    // NTFS 8.3 short-name aliases when enabled on volume
    #[cfg(windows)]
    for short in ["GIT~1", "MERIDI~1", "VW~1"] {
        if root.join(short).exists() {
            assert!(
                resolve_safe_workspace_path(root, short).is_err(),
                "8.3 alias {short} must be rejected"
            );
            assert!(
                node_write(
                    root,
                    &json!({"path": format!("{short}/new.txt"), "text": "x"})
                )
                .is_err(),
                "write through 8.3 alias {short} must be rejected"
            );
            assert!(
                call_file_ops(json!({"action": "delete", "path": short})).is_err(),
                "delete through 8.3 alias {short} must be rejected"
            );
        }
    }

    // Symlink / junction targeting `.git`
    let linked = if link_dir(&root.join(".git"), &root.join("git_alias")) {
        true
    } else {
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(root.join("git_alias"))
                .arg(root.join(".git"))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            matches!(status, Ok(s) if s.success())
        }
        #[cfg(not(windows))]
        false
    };
    if linked {
        assert!(resolve_safe_workspace_path(root, "git_alias").is_err());
        assert!(resolve_safe_workspace_path(root, "git_alias/HEAD").is_err());
        assert!(node_read(root, &json!({"path": "git_alias/HEAD"})).is_err());
        assert!(call_file_ops(json!({"action": "delete", "path": "git_alias/HEAD"})).is_err());
    }

    assert_eq!(
        fs::read_to_string(root.join(".git/HEAD")).unwrap(),
        "ref: refs/heads/main\n"
    );
}

#[test]
fn oversized_json_and_node_files_are_rejected_before_allocation() {
    let t = Tree::new();
    let root = &t.0;

    let big_txt = root.join("huge.txt");
    let f = fs::File::create(&big_txt).unwrap();
    f.set_len(MAX_JSON_DOC_BYTES + 1).unwrap();
    drop(f);

    let read_err = node_read(root, &json!({"path": "huge.txt"})).unwrap_err();
    assert!(read_err.to_string().contains("limit"), "{read_err}");

    let write_err = node_write(
        root,
        &json!({
            "path": "huge.txt",
            "patch": [{"oldText": "a", "newText": "b"}]
        }),
    )
    .unwrap_err();
    assert!(write_err.to_string().contains("limit"), "{write_err}");

    let big_comp = root.join("huge.composition.json");
    let cf = fs::File::create(&big_comp).unwrap();
    cf.set_len(MAX_JSON_DOC_BYTES + 1).unwrap();
    drop(cf);

    let comp_err = composition_write(
        root,
        &json!({
            "path": "huge.composition.json",
            "composition": {"version": 1, "width": 1920, "height": 1080, "fps": 30, "duration": 10, "layers": []}
        }),
    )
    .unwrap_err();
    assert!(comp_err.to_string().contains("limit"), "{comp_err}");

    let big_canvas = root.join("canvas.json");
    let caf = fs::File::create(&big_canvas).unwrap();
    caf.set_len(MAX_JSON_DOC_BYTES + 1).unwrap();
    drop(caf);

    let canvas_res = read_canvas(root).unwrap();
    assert!(
        canvas_res["error"]
            .as_str()
            .is_some_and(|msg| msg.contains("limit")),
        "{canvas_res}"
    );
}

mod imports;
mod media_probe;
