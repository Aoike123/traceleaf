use super::*;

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
