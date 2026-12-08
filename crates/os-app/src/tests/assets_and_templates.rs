use super::*;

#[tokio::test]
async fn phase2_assets_hub_supports_crud_trash_restore_and_apply_to_project() {
    use crate::dto::{GlobalAssetCategory, ListGlobalAssetsQuery, UpsertGlobalAssetRequest};

    let data = temp_dir("phase2-assets-data");
    let ws_root = temp_dir("phase2-assets-ws");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws_assets", "thr_assets", &ws_root);

    let created = app
        .upsert_global_asset(UpsertGlobalAssetRequest {
            id: None,
            category: GlobalAssetCategory::Voice,
            pack: "voice".into(),
            title: "纪录片沉稳男声".into(),
            summary: "24kHz 高清旁白音色".into(),
            source_rel_path: None,
            preview_url: None,
            tags: vec!["旁白".into(), "纪录片".into()],
            duration_sec: Some(12.5),
            metadata_json: Some(json!({ "timbreId": "narrator_calm" })),
        })
        .await
        .unwrap();

    assert_eq!(created.category, GlobalAssetCategory::Voice);
    assert!(!created.trashed);

    let active = app
        .list_global_assets(Some(ListGlobalAssetsQuery {
            category: Some(GlobalAssetCategory::Voice),
            search: Some("沉稳".into()),
            include_trashed: Some(false),
        }))
        .await
        .unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, created.id);

    let applied = app
        .apply_asset_to_project(&created.id, "ws_assets")
        .await
        .unwrap();
    assert!(applied.target_rel_path.starts_with("assets/voice/"));
    assert!(applied.target_rel_path.ends_with(".voice.json"));
    let bytes = std::fs::read(ws_root.join(&applied.target_rel_path)).unwrap();
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    studio_video::tools::validate_voice(&doc).unwrap();
    assert_eq!(
        doc["sentences"],
        json!([{"id": "s1", "text": "默认旁白句子", "state": "empty"}])
    );

    app.trash_global_asset(&created.id, Some(false))
        .await
        .unwrap();
    assert!(app.list_global_assets(None).await.unwrap().is_empty());

    let trashed = app
        .list_global_assets(Some(ListGlobalAssetsQuery {
            include_trashed: Some(true),
            ..Default::default()
        }))
        .await
        .unwrap();
    assert_eq!(trashed.len(), 1);

    let restored = app.restore_global_asset(&created.id).await.unwrap();
    assert!(!restored.trashed);

    app.trash_global_asset(&created.id, Some(true))
        .await
        .unwrap();
    assert!(
        app.list_global_assets(Some(ListGlobalAssetsQuery {
            include_trashed: Some(true),
            ..Default::default()
        }))
        .await
        .unwrap()
        .is_empty()
    );

    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&ws_root);
}

#[tokio::test]
async fn phase2_apply_keeps_assets_with_colliding_slugs_distinct() {
    let root = temp_dir("asset-collision");
    let app = MeridianApp::in_memory().unwrap();
    register_workspace_and_thread(&app, "workspace", "thread", &root);
    let a = app
        .upsert_global_asset(voice_asset("voice/1", "旁白"))
        .await
        .unwrap();
    let b = app
        .upsert_global_asset(voice_asset("voice:1", "解說"))
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        app.apply_asset_to_project(&a.id, "workspace"),
        app.apply_asset_to_project(&b.id, "workspace"),
    );
    let first = first.unwrap().target_rel_path;
    let second = second.unwrap().target_rel_path;
    assert_ne!(first, second);
    assert_eq!(
        app.apply_asset_to_project(&a.id, "workspace")
            .await
            .unwrap()
            .target_rel_path,
        first
    );
    for (path, title) in [(first, a.title), (second, b.title)] {
        let body: Value = serde_json::from_slice(&std::fs::read(root.join(path)).unwrap()).unwrap();
        assert_eq!(body["title"], title);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn empty_template_source_creates_a_composition_and_missing_source_preserves_it() {
    use std::fs;

    let root = temp_dir("asset-template");
    let data = temp_dir("asset-template-source");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thread", &root);
    let mut template = voice_asset("template", "开场");
    template.category = crate::dto::GlobalAssetCategory::Template;
    template.source_rel_path = Some(" ".into());
    app.upsert_global_asset(template.clone()).await.unwrap();
    let applied = app.apply_asset_to_project("template", "ws").await.unwrap();
    assert!(applied.target_rel_path.ends_with(".composition.json"));
    let target = root.join(applied.target_rel_path);
    let original = fs::read(&target).unwrap();
    let doc: Value = serde_json::from_slice(&original).unwrap();
    studio_video::tools::validate_composition(&doc).unwrap();
    assert_eq!(
        (&doc["fps"], &doc["duration"], &doc["tracks"]),
        (&json!(30), &json!(15), &json!([]))
    );

    fs::create_dir_all(data.join("assets")).unwrap();
    let source = data.join("assets/source.composition.json");
    template.source_rel_path = Some("source.composition.json".into());
    app.upsert_global_asset(template).await.unwrap();
    assert!(matches!(
        app.apply_asset_to_project("template", "ws").await,
        Err(AppError::NotFound(_))
    ));
    assert_eq!(fs::read(&target).unwrap(), original);
    fs::write(&source, br#"{"version":1}"#).unwrap();
    assert!(matches!(
        app.apply_asset_to_project("template", "ws").await,
        Err(AppError::InvalidArgument(_))
    ));
    assert_eq!(fs::read(&target).unwrap(), original);
    let mut supplied = original;
    supplied.push(b'\n');
    fs::write(&source, &supplied).unwrap();
    app.apply_asset_to_project("template", "ws").await.unwrap();
    assert_eq!(fs::read(target).unwrap(), supplied);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(data).unwrap();
}

#[tokio::test]
async fn phase2_apply_copies_binary_content_and_rejects_linked_directories_and_targets() {
    use std::fs;
    let root = temp_dir("asset-links");
    let data = temp_dir("asset-source");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    register_workspace_and_thread(&app, "ws", "thread", &root);
    fs::create_dir_all(data.join("assets")).unwrap();
    fs::write(data.join("assets/voice.wav"), [0, 128, 255]).unwrap();
    let mut request = voice_asset("audio", "Audio");
    request.source_rel_path = Some("voice.wav".into());
    let asset = app.upsert_global_asset(request).await.unwrap();
    let applied = app.apply_asset_to_project(&asset.id, "ws").await.unwrap();
    let target = root.join(applied.target_rel_path);
    assert_eq!(fs::read(&target).unwrap(), [0, 128, 255]);
    let parent = target.parent().unwrap();
    let other = root.join("another-directory");
    fs::create_dir(&other).unwrap();

    // A link pointing inside the same workspace must also be rejected.
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as link;
    fs::remove_file(&target).unwrap();
    let linked = link(&other, &target);
    #[cfg(windows)]
    if linked
        .as_ref()
        .is_err_and(|e| matches!(e.raw_os_error(), Some(5 | 1314)))
    {
        // Restricted tokens can inspect a real junction and exercise the rename lock.
        let users = PathBuf::from(std::env::var_os("PUBLIC").unwrap());
        let junction = users.parent().unwrap().join("All Users");
        assert!(os_core::path_guard::is_reparse_or_symlink(
            &fs::symlink_metadata(&junction).unwrap()
        ));
        assert!(crate::assets::pin_asset_directory(&junction).is_err());
        let pin = crate::assets::pin_asset_directory(parent).unwrap();
        assert!(fs::rename(parent, root.join("moved")).is_err());
        drop(pin);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(data).unwrap();
        return;
    }
    linked.unwrap();
    assert!(app.apply_asset_to_project(&asset.id, "ws").await.is_err());
    #[cfg(unix)]
    fs::remove_file(&target).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&target).unwrap();
    fs::remove_dir(parent).unwrap();
    link(&other, parent).unwrap();
    assert!(app.apply_asset_to_project(&asset.id, "ws").await.is_err());
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(data).unwrap();
}

#[tokio::test]
async fn phase2_include_trashed_lists_active_and_trashed() {
    let app = MeridianApp::in_memory().unwrap();
    let a = app
        .upsert_global_asset(voice_asset("active", "A"))
        .await
        .unwrap();
    let b = app
        .upsert_global_asset(voice_asset("trashed", "B"))
        .await
        .unwrap();
    app.trash_global_asset(&b.id, None).await.unwrap();
    let visible = app.list_global_assets(None).await.unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, a.id);
    let all = app
        .list_global_assets(Some(crate::dto::ListGlobalAssetsQuery {
            include_trashed: Some(true),
            ..Default::default()
        }))
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|row| row.id == a.id && !row.trashed));
    assert!(all.iter().any(|row| row.id == b.id && row.trashed));
}
