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

#[test]
fn legacy_home_and_library_read_only_dedup_and_scrub() {
    let t = Tree::new();
    let home = legacy_fixture(&t);
    let before = fs::metadata(home.join("assets/presets/a.json"))
        .unwrap()
        .modified()
        .unwrap();
    let scan = scan_legacy_library(Some(&home), true).unwrap();
    assert_eq!(
        (
            scan.total_scanned,
            scan.unique_count,
            scan.duplicates_skipped
        ),
        (5, 4, 1)
    );
    let scan = json!(scan);
    assert_eq!(scan["duplicateHashes"].as_array().unwrap().len(), 1);
    let manifest = &scan["assets"][0]["manifestEntry"];
    assert_eq!(manifest["metadata"]["dependencies"], json!(["ordinary"]));
    assert_eq!(manifest["metadata"]["note"], "Keep and here");
    assert_eq!(manifest["metadata"]["nested"], json!({}));
    for s in [
        "dsh_",
        "cordisSession",
        concat!("@", "deepseek", "-ai/"),
        "localhost",
        "Bearer",
        "api_key",
        "pipe",
    ] {
        assert!(!manifest.to_string().contains(s), "{s}");
    }
    let method = &scan["methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "tech-sop")
        .unwrap()["sopMethod"];
    assert_eq!(
        method["method_json"],
        r#"{"title":"SOP","id":"tech-sop","version":2,"steps":["Use"],"studio_id":"video"}"#
    );
    assert_eq!(method["gates_json"], r#"[{"max":65}]"#);
    let full = json!(scan_legacy_library(Some(&home), false).unwrap());
    assert_eq!(full["assets"][1]["duplicateOf"], "title-card");
    let listing = scan_legacy_home(Some(&home)).unwrap();
    assert_eq!(listing.asset_files.len(), 5);
    assert_eq!(listing.method_files.len(), 2);
    assert_eq!(
        before,
        fs::metadata(home.join("assets/presets/a.json"))
            .unwrap()
            .modified()
            .unwrap()
    );
    assert!(!scan_legacy_home(Some(&t.path("missing"))).unwrap().exists);
    assert!(!t.path("missing").exists());
}

#[test]
fn import_reads_existing_manifest_and_roundtrips_binary_payload() {
    let t = Tree::new();
    let home = legacy_fixture(&t);
    let data = t.path("data");
    let ctx = t.ctx();
    let import = |args: Value| {
        let mut args = args;
        args["legacyRootDir"] = json!(home);
        let out = dispatch_local_tool(&data, &[], &ctx, "vw_import_legacy_item", &args).unwrap();
        assert!(out.wrote_targets.is_empty());
        out.content.into_iter().next().unwrap()
    };
    let first = import(json!({"itemId":"record_01"}));
    assert_eq!(first["imported"], true);
    assert_eq!(first["sha256"], sha256_hex([1, 2, 3, 4]));
    let dest: Value =
        serde_json::from_slice(&fs::read(first["targetPath"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(dest["tags"], json!(["foo"]));
    assert_eq!(
        fs::read(
            data.join("imports")
                .join(dest["payload_rel_path"].as_str().unwrap())
        )
        .unwrap(),
        [1, 2, 3, 4]
    );
    let dedup = import(json!({"sha256":first["sha256"]}));
    assert_eq!(dedup["reason"], "duplicate_sha256");
    let explicit = import(json!({"rel_path":"assets/presets/b.json","dedupe_by_hash":false}));
    assert_eq!(explicit["imported"], true);
    let dup = import(json!({"rel_path":"assets/presets/a.json"}));
    assert_eq!(dup["targetPath"], explicit["targetPath"]);
    let method = import(json!({"item_id":"tech-sop"}));
    let contents = fs::read_to_string(method["targetPath"].as_str().unwrap()).unwrap();
    assert!(!contents.contains("sk-"));
    assert!(!contents.contains("dsh_"));
    let manifest: Value =
        serde_json::from_slice(&fs::read(data.join("imports/import-manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["items"].as_object().unwrap().len(), 3);
    assert_eq!(fs::read_dir(ctx.root_path).unwrap().count(), 0);
}

#[test]
fn import_checks_every_root_alias_and_every_registered_project() {
    let t = Tree::new();
    let home = legacy_fixture(&t);
    let data = t.dir("data");
    let ctx = t.ctx();
    let registered = vec![t.dir("data/other-project"), ctx.root_path.clone()];
    let invoke = |extra: Value| {
        let mut args = json!({"legacy_root_dir":home,"item_id":"tech-sop"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        import_legacy_item(&data, &registered, &ctx, &args)
    };
    for key in [
        "project_root_dir",
        "projectRootDir",
        "root_path",
        "rootPath",
    ] {
        let mut extra = json!({});
        extra[key] = json!(registered[0]);
        assert!(
            invoke(extra)
                .unwrap_err()
                .to_string()
                .contains("ctx.root_path")
        );
    }
    for target in [
        t.path("outside"),
        data.join("other-project/import"),
        data.join(".VW/import"),
        data.join("a/.meridian/import"),
        home.join("imports"),
        ctx.root_path.join("import"),
    ] {
        assert!(invoke(json!({"targetDir":target})).is_err());
        assert!(!target.exists());
    }
    assert!(
        invoke(json!({"targetDir":data.join("safe"),"target_dir":data.join("different")})).is_err()
    );
    assert!(invoke(json!({"relPath":"../legacy/methods/sop.json"})).is_err());
    assert_eq!(fs::read_dir(&data).unwrap().count(), 1);
    assert!(
        invoke(json!({"targetDir":data.join("custom/deep"),"projectRootDir":ctx.root_path}))
            .is_ok()
    );
}

#[test]
fn import_rechecks_manifest_duplicate_destinations_and_preserves_other_records() {
    let t = Tree::new();
    let home = legacy_fixture(&t);
    let ctx = t.ctx();
    let data = t.path("data");
    let run = |id| {
        import_legacy_item(
            &data,
            &[],
            &ctx,
            &json!({"legacy_root_dir":home,"item_id":id}),
        )
    };
    let (one, two) = std::thread::scope(|s| {
        let a = s.spawn(|| run("title-card"));
        let b = s.spawn(|| run("tech-sop"));
        (a.join().unwrap().unwrap(), b.join().unwrap().unwrap())
    });
    let path = Path::new(one["manifestPath"].as_str().unwrap());
    let mut manifest: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(manifest["items"].as_object().unwrap().len(), 2);
    manifest["items"][two["sha256"].as_str().unwrap()]["targetPath"] =
        json!(t.path("project/unsafe"));
    fs::write(path, manifest.to_string()).unwrap();
    assert!(run("tech-sop").is_err());
    assert!(!t.path("project/unsafe").exists());
}

#[test]
fn paired_json_payload_is_cleaned_and_hashed_before_scrubbing() {
    let t = Tree::new();
    let raw = r#"{"keep":"yes","host_endpoint":"secret"}"#;
    t.write(
        "legacy/assets/set/record.json",
        r#"{"label":"Title","dsh_key":"bad"}"#,
    );
    t.write("legacy/assets/set/content.json", raw);
    let scan = json!(scan_legacy_library(Some(&t.path("legacy")), true).unwrap());
    assert_eq!(scan["totalScanned"], 1);
    let item = &scan["assets"][0];
    assert_eq!(item["sha256"], sha256_hex(raw));
    assert_eq!(item["manifestEntry"]["content"], json!({"keep":"yes"}));
    assert_eq!(
        item["manifestEntry"]["payload_rel_path"],
        "assets/set/content.json"
    );
    assert!(
        item["strippedMetadataKeys"]
            .as_array()
            .unwrap()
            .contains(&json!("content.host_endpoint"))
    );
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
fn import_checks_descendants_before_creating_manifest_or_copying_assets() {
    let t = Tree::new();
    let home = legacy_fixture(&t);
    let data = t.dir("data");
    let ctx = t.ctx();
    let args = json!({"legacy_root_dir":home,"item_id":"record_01"});
    for protected in ["imports/assets", "imports/import-manifest.json"] {
        // The import base is allowed, but one of its future children is a separate registered project.
        let roots = [data.join(protected)];
        assert!(import_legacy_item(&data, &roots, &ctx, &args).is_err());
        assert!(!data.join("imports").exists());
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

#[test]
fn legacy_scrubbing_preserves_property_order_after_array_removals() {
    let t = Tree::new();
    t.write("library/methods/order.json",r#"{"id":"ordered","endpoint_token":"old","steps":["dsh_plugin",{"z":1,"a":2}],"api_key":"old"}"#);
    let result = json!(scan_legacy_library(Some(&t.path("library")), true).unwrap());
    let item = &result["methods"][0];
    assert_eq!(
        item["strippedMetadataKeys"],
        json!(["method.endpoint_token", "method.steps[0]", "method.api_key"])
    );
    assert_eq!(
        item["sopMethod"]["method_json"],
        r#"{"id":"ordered","steps":[{"z":1,"a":2}],"studio_id":"video","title":"order","version":1}"#
    );
}

#[test]
fn json_dotfile_is_scrubbed_before_import() {
    let t = Tree::new();
    t.write(
        "legacy/assets/.JSON",
        r#"{"api_key":"private","label":"safe"}"#,
    );
    let args = json!({"legacy_root_dir":t.path("legacy"),"rel_path":"assets/.JSON"});
    let out = import_legacy_item(&t.path("data"), &[], &t.ctx(), &args).unwrap();
    let path = Path::new(out["targetPath"].as_str().unwrap());
    let contents = fs::read_to_string(path).unwrap();
    assert!(!contents.contains("private"));
    let doc: Value = serde_json::from_str(&contents).unwrap();
    assert_eq!(doc["content"], json!({"label":"safe"}));
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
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
