use super::*;

#[tokio::test]
async fn external_storage_refuses_project_data_dirs_and_later_root_registrations() {
    let f = Fixture::new();
    let ctx = f.ctx();
    let b = VideoStudioBridge::new(VideoWorkerConfig {
        node_bin: "__nonexistent_node_binary__".into(),
        data_dir: ctx.root_path.join(".meridian"),
        ..f.config()
    });
    let args = json!({"legacy_root_dir":f.0.join("legacy"), "rel_path":"methods/hook.md"});
    assert!(!call(&b, &ctx, "vw_import_legacy_item", args).await.ok);
    assert!(b.managed_trash(&ctx).is_err());
    assert!(!b.config.data_dir.exists());

    let b = f.native();
    let trash = b.managed_trash(&ctx).unwrap();
    let other = StudioSessionCtx {
        root_path: trash.state_dir().into(),
        workspace_id: "other".into(),
        ..ctx.clone()
    };
    b.list_tools(&other).await.unwrap();
    assert!(trash.soft_delete("intro.md", "human").is_err());
    assert!(ctx.root_path.join("intro.md").is_file());
    assert!(!trash.state_dir().exists());
}

#[tokio::test]
async fn all_local_operations_work_with_a_missing_node_executable() {
    let f = Fixture::new();
    let (b, ctx) = (f.native(), f.ctx());
    assert!(b.ping().await.unwrap().node.is_none());
    assert_eq!(b.list_drivers().await.unwrap().as_array().unwrap().len(), 8);
    let scan = b.scan_workspace(&ctx).await.unwrap();
    assert!(scan.has_canvas);
    assert_eq!(
        b.render_context(&ctx).await.unwrap().state_hash,
        scan.state_hash
    );
    assert!(
        b.verify_edits(&ctx, &["intro.md".into()])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        b.verify_edits(&ctx, &["../outside".into()])
            .await
            .unwrap()
            .len(),
        1
    );
    let legacy = f.0.join("legacy");
    for (name, args) in [
        ("vw_drivers_list", json!({})),
        ("vw_workspace_scan", json!({})),
        ("vw_list_dir", json!({})),
        ("vw_canvas_read", json!({})),
        ("vw_legacy_scan", json!({"home_dir":legacy})),
        ("vw_node_write", json!({"path":"notes.md","text":"Native"})),
        ("vw_node_read", json!({"path":"notes.md"})),
        (
            "vw_composition_write",
            json!({"path":"main.composition.json","composition":{"version":1,"id":"main","name":"Main","width":1920,"height":1080,"fps":30,"duration":10,"tracks":[{"id":"v1","label":"V1","kind":"video","order":1}],"layers":[]}}),
        ),
        (
            "vw_voice_update",
            json!({"path":"speech.voice.json","patch":{"sentences":[{"id":"s","text":"Hello"}]}}),
        ),
        ("vw_file_ops", json!({"action":"mkdir","path":"shots"})),
        ("vw_scan_legacy_library", json!({"legacy_root_dir":legacy})),
        (
            "vw_import_legacy_item",
            json!({"legacy_root_dir":legacy,"rel_path":"methods/hook.md"}),
        ),
        (
            "vw_probe_qa_metrics",
            json!({"media_path":"preview.mp4","use_ffprobe":false}),
        ),
    ] {
        success(&b, &ctx, name, args).await;
    }
    let deleted = success(
        &b,
        &ctx,
        "vw_file_ops",
        json!({"action":"delete","path":"notes.md"}),
    )
    .await;
    let trash_id = deleted["content"][0]["trash_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!ctx.root_path.join("notes.md").exists());
    let restored = success(
        &b,
        &ctx,
        "vw_file_ops",
        json!({"action":"restore","trash_id":trash_id}),
    )
    .await;
    assert_eq!(restored["content"][0]["path"], "notes.md");
    assert!(ctx.root_path.join("notes.md").is_file());
    let status = success(&b, &ctx, "vw_export_status", json!({"job_id":"missing"})).await;
    assert_eq!(status["content"][0].get("job"), Some(&Value::Null));
    assert!(b.queue_status(None).await.unwrap().jobs.unwrap().is_empty());
    assert_eq!(b.render_gate.acquired_total(), 0);
    assert!(
        b.config
            .data_dir
            .join("imports/import-manifest.json")
            .is_file()
    );
    let trash = b.managed_trash(&ctx).unwrap();
    trash.soft_delete("notes.md", "human").unwrap();
    assert!(trash.trash_meta_path().starts_with(&b.config.data_dir));
    assert!(trash.trash_meta_path().is_file());
    assert!(!ctx.root_path.join(".meridian").exists());
    assert!(!ctx.root_path.join(".vw").exists());
}

#[tokio::test]
async fn imports_bind_every_caller_alias_and_protect_other_registered_roots() {
    let f = Fixture::new();
    let (b, ctx) = (f.native(), f.ctx());
    let other = StudioSessionCtx {
        workspace_id: "other".into(),
        root_path: b.config.data_dir.join("edited-project"),
        ..ctx.clone()
    };
    fs::create_dir_all(&other.root_path).unwrap();
    b.list_tools(&other).await.unwrap();
    let args = json!({"legacy_root_dir":f.0.join("legacy"), "rel_path":"methods/hook.md", "projectRootDir":ctx.root_path});
    for key in [
        "rootPath",
        "root_path",
        "projectRootDir",
        "project_root_dir",
    ] {
        let mut spoof = args.clone();
        spoof[key] = json!(other.root_path);
        let result = call(&b, &ctx, "vw_import_legacy_item", spoof).await;
        assert!(!result.ok);
        assert!(
            result.content[0]["error"]
                .as_str()
                .unwrap()
                .contains("ctx.root_path")
        );
    }
    let mut dest = args;
    dest["target_dir"] = json!(other.root_path.join("imports"));
    assert!(!call(&b, &ctx, "vw_import_legacy_item", dest).await.ok);
    assert_eq!(fs::read_dir(&other.root_path).unwrap().count(), 0);
}
