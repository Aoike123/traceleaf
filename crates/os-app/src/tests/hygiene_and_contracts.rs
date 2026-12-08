use super::*;

#[test]
fn workspace_dag_and_symlink_hygiene_gate() {
    fn parse_cargo_deps(manifest: &str) -> Vec<String> {
        let mut deps = Vec::new();
        let mut in_dep_section = false;
        for raw_line in manifest.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let sec = &line[1..line.len() - 1];
                in_dep_section = sec == "dependencies"
                    || sec == "dev-dependencies"
                    || sec == "build-dependencies"
                    || sec.ends_with(".dependencies")
                    || sec.ends_with(".dev-dependencies")
                    || sec.ends_with(".build-dependencies");
                continue;
            }
            if !in_dep_section {
                continue;
            }
            if let Some((lhs, _)) = line.split_once('=') {
                let name = lhs.trim().trim_matches('"').trim_matches('\'');
                if !name.is_empty() {
                    deps.push(name.to_owned());
                }
            }
        }
        deps
    }

    fn visit_dir(dir: &std::path::Path, out_files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if name_s == "target" || name_s == "node_modules" || name_s == ".git" {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).unwrap();
            assert!(
                !meta.file_type().is_symlink(),
                "forbidden symlink detected: {}",
                path.display()
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                assert_eq!(
                    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT,
                    0,
                    "forbidden Windows reparse point/junction detected: {}",
                    path.display()
                );
            }
            if meta.is_dir() {
                visit_dir(&path, out_files);
            } else {
                out_files.push(path);
            }
        }
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();

    // 1. Check os-* crates never depend on studio-* or os-app (normal, dev, or build deps).
    for entry in std::fs::read_dir(repo_root.join("crates")).unwrap() {
        let crate_dir = entry.unwrap().path();
        let crate_name = crate_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        if !crate_name.starts_with("os-") || crate_name == "os-app" {
            continue;
        }
        let cargo_toml = std::fs::read_to_string(crate_dir.join("Cargo.toml")).unwrap();
        for dep in parse_cargo_deps(&cargo_toml) {
            assert!(
                !dep.starts_with("studio-") && dep != "os-app",
                "DAG violation: `{crate_name}` depends on `{dep}`"
            );
        }
    }

    // 2. Scan crates/ and apps/desktop/src-tauri/ for symlinks, junctions, and forbidden prod tokens.
    let mut files = Vec::new();
    visit_dir(&repo_root.join("crates"), &mut files);
    visit_dir(&repo_root.join("apps/desktop/src-tauri"), &mut files);

    let forbidden_tokens = [
        "/vw-api/",
        "@deepseek-ai/cordis",
        ".meridian-data",
        "~/.meridian/homes/",
    ];
    for file in files {
        let rel = file.strip_prefix(&repo_root).unwrap();
        let rel_s = rel.to_string_lossy().replace('\\', "/");
        if !rel_s.ends_with(".rs") {
            continue;
        }
        let is_test_file = rel_s.ends_with("/tests.rs")
            || rel_s.contains("/tests/")
            || rel_s.ends_with("_tests.rs");
        if is_test_file {
            continue;
        }
        let content = std::fs::read_to_string(&file).unwrap();
        let prod_slice = content.split("#[cfg(test)]").next().unwrap_or(&content);
        for token in forbidden_tokens {
            assert!(
                !prod_slice.contains(token),
                "forbidden token `{token}` found in production file `{rel_s}`"
            );
        }
    }
}

#[tokio::test]
async fn corrupt_json_in_catalog_assets_browser_and_attention_surfaces_database_error() {
    let app = MeridianApp::in_memory().unwrap();
    let root = temp_dir("corrupt-json");
    app.register_workspace("video", root.to_str().unwrap(), None)
        .await
        .unwrap();
    let ws_id = app.get_bootstrap_state().await.unwrap().workspaces[0]
        .id
        .clone();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws_id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Corrupt JSON check".into(),
            employee_id: None,
            parent_thread_id: None,
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // 1. pool_endpoints.config_json
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO pool_endpoints
                 (id, pool_id, kind, protocol, base_url, credential_ref, config_json, weight, max_concurrency, enabled, created_at_ms, updated_at_ms)
                 VALUES ('ep_bad', 'api', 'llm_api', 'openai_completions', 'https://x.invalid', '', '{corrupt', 10, 1, 1, 1, 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let list_err = app.list_pool_endpoints().await.unwrap_err();
    assert!(
        list_err.is_database(),
        "corrupt pool_endpoints.config_json must return database error, got {list_err:?}"
    );
    app.db()
        .write_async(|tx| {
            tx.execute("DELETE FROM pool_endpoints WHERE id = 'ep_bad'", [])?;
            Ok(())
        })
        .await
        .unwrap();

    // 2. role_routes.primary_track_json & fallback_chain_json
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO role_routes (role_id, studio_id, primary_track_json, fallback_chain_json, updated_at_ms)
                 VALUES ('director', 'video', '{corrupt', '[]', 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let rr_err1 = app.list_role_routes().await.unwrap_err();
    assert!(
        rr_err1.is_database(),
        "corrupt role_routes.primary_track_json must return database error, got {rr_err1:?}"
    );
    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE role_routes SET primary_track_json = '\"api\"', fallback_chain_json = '{corrupt'
                 WHERE role_id = 'director' AND studio_id = 'video'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let rr_err2 = app.list_role_routes().await.unwrap_err();
    assert!(
        rr_err2.is_database(),
        "corrupt role_routes.fallback_chain_json must return database error, got {rr_err2:?}"
    );

    // 3. global_assets.tags_json & metadata_json
    app.db()
        .write_async(|tx| {
            tx.execute(
                "INSERT INTO global_assets
                 (id, category, pack, title, summary, tags_json, metadata_json, trashed, created_at_ms, updated_at_ms)
                 VALUES ('asset_bad', 'voice', 'voice', 'Bad', '', '{corrupt', '{}', 0, 1, 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let ga_err1 = app.list_global_assets(None).await.unwrap_err();
    assert!(
        ga_err1.is_database(),
        "corrupt global_assets.tags_json must return database error, got {ga_err1:?}"
    );
    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE global_assets SET tags_json = '[]', metadata_json = '{corrupt' WHERE id = 'asset_bad'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let ga_err2 = app.list_global_assets(None).await.unwrap_err();
    assert!(
        ga_err2.is_database(),
        "corrupt global_assets.metadata_json must return database error, got {ga_err2:?}"
    );

    // 4. browser_sessions cursor_json & pending_approval_json
    let tid = thr.thread_id.clone();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO browser_sessions
                 (session_id, thread_id, mode, url, title, loading, visible, interactive, cursor_json, frame_width, frame_height, updated_at_ms)
                 VALUES ('bs_bad', ?1, 'agent', 'https://example.org', 't', 0, 1, 0, '{corrupt', 1280, 800, 1)",
                [&tid],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let bs_err1 = app.get_browser_session(&thr.thread_id).await.unwrap_err();
    assert!(
        bs_err1.is_database(),
        "corrupt browser_sessions.cursor_json must return database error, got {bs_err1:?}"
    );
    let tid = thr.thread_id.clone();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "UPDATE browser_sessions SET cursor_json = NULL, pending_approval_json = '{corrupt' WHERE thread_id = ?1",
                [&tid],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let bs_err2 = app.get_browser_session(&thr.thread_id).await.unwrap_err();
    assert!(
        bs_err2.is_database(),
        "corrupt browser_sessions.pending_approval_json must return database error, got {bs_err2:?}"
    );

    // 5. attention_queue.payload_json & outbox
    let tid = thr.thread_id.clone();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO attention_queue
                 (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
                 VALUES ('att_bad', 'video', ?1, ?2, 'approval', 1, 'bad', '{corrupt', 'pending', 1)",
                [&ws_id, &tid],
            )?;
            tx.execute(
                "INSERT INTO attention_outbox (attention_id, created_at_ms) VALUES ('att_bad', 1)",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let aq_err = app.list_attention_queue(None).await.unwrap_err();
    assert!(
        aq_err.is_database(),
        "corrupt attention_queue.payload_json must return database error, got {aq_err:?}"
    );
    let ao_err = app.take_attention_updates().await.unwrap_err();
    assert!(
        ao_err.is_database(),
        "corrupt attention_outbox payload_json must return database error, got {ao_err:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn background_error_store_bounds_entries_without_printing() {
    let app = MeridianApp::in_memory().unwrap();
    for idx in 0..70 {
        app.record_background_error("test", format!("err-{idx}"));
    }
    let recorded = app.background_errors();
    assert_eq!(recorded.len(), 64);
    assert_eq!(recorded.first().unwrap().message(), "err-6");
    assert_eq!(recorded.last().unwrap().message(), "err-69");
    assert_eq!(recorded.last().unwrap().source(), "test");
}
