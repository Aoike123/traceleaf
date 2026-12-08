use super::*;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct TempDir(PathBuf);

impl TempDir {
    pub(super) fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "meridian-studio-video-{prefix}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            if !dir.exists() {
                fs::create_dir_all(&dir).expect("create temp dir");
                return Self(dir);
            }
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn nodetypes_builtin_registry_and_resolution() {
    let reg = builtin_registry();
    for id in [
        "md",
        "text",
        "voice",
        "composition",
        "image",
        "video",
        "audio",
        "subtitle",
        "csv",
        "html",
        "file",
    ] {
        assert!(reg.contains_key(id), "missing builtin node type {id}");
    }

    let voice = resolve_builtin_type("audio/narration.voice.json", None);
    assert_eq!(voice.id, "voice");
    assert!(voice.editable);
    assert_eq!(voice.category, "声音");
    assert_eq!(media_of(Some(&voice)), "audio");

    let comp = resolve_builtin_type("shots/main.comp.json", None);
    assert_eq!(comp.id, "composition");
    assert!(!comp.editable);
    assert_eq!(comp.category, "创作");

    let comp2 = resolve_builtin_type("main.composition.json", None);
    assert_eq!(comp2.id, "composition");

    let md = resolve_builtin_type("script/intro.MD", None);
    assert_eq!(md.id, "md");
    assert!(md.editable);
    assert_eq!(md.category, "文档");

    let fallback = resolve_builtin_type("bin/archive.xyz", None);
    assert_eq!(fallback.id, "file");
    assert!(!fallback.editable);

    let pinned = resolve_builtin_type("bin/archive.xyz", Some("text"));
    assert_eq!(pinned.id, "text");

    let all_for_voice = types_for(&builtin_node_types(), "a.voice.json");
    assert_eq!(all_for_voice[0].id, "voice");
    assert!(all_for_voice.iter().any(|t| t.id == "text"));
    assert!(all_for_voice.iter().any(|t| t.id == "file"));
}

#[test]
fn nodepacks_loads_disk_packs_and_detects_conflicts() {
    let dir = TempDir::new("packs");
    let pack_a = dir.path().join("media-pack");
    fs::create_dir_all(&pack_a).unwrap();
    fs::write(
        pack_a.join("pack.json"),
        r#"{"label":"媒体","version":"1.0.0","apiVersion":1,"riskTier":"core","vw":{"summary":"媒体类型"}}"#,
    )
    .unwrap();
    fs::write(
        pack_a.join("custom.json"),
        r#"{"id":"storyboard","label":"分镜","category":"创作/分镜","match":["*.sb.json"],"view":"text","editable":true}"#,
    )
    .unwrap();

    let pack_bad = dir.path().join("bad-pack");
    fs::create_dir_all(&pack_bad).unwrap();
    fs::write(pack_bad.join("pack.json"), r#"{"apiVersion":2}"#).unwrap();

    let loaded = load_node_packs(dir.path(), &[]);
    assert!(loaded.types.contains_key("storyboard"));
    let sb = &loaded.types["storyboard"];
    assert_eq!(sb.category, "创作/分镜");
    assert!(sb.editable);

    let bad = loaded.packs.iter().find(|p| p.name == "bad-pack").unwrap();
    assert!(!bad.compatible);
    assert!(!bad.errors.is_empty());

    let disabled = HashSet::from(["media-pack".to_string()]);
    let filtered = filter_types(&loaded.types, &disabled);
    assert!(!filtered.contains_key("storyboard"));
}

#[test]
fn lineage_dag_cycles_stale_ripple_and_issues() {
    let mut graph = LineageGraph::new();
    graph.add_node(LineageNode::new("n_script", "script.md"));
    graph.add_node(LineageNode::new("n_voice", "narration.voice.json"));
    graph.add_node(LineageNode::new("n_comp", "main.comp.json"));
    graph.add_node(LineageNode::new("n_out_v1", "out/v1.mp4"));
    graph.add_node(LineageNode::new("n_out_v2", "out/v2.mp4"));

    graph
        .add_edge(LineageEdge {
            id: "e1".into(),
            from: "n_script".into(),
            to: "n_voice".into(),
            kind: EdgeKind::Derive,
            note: None,
            provenance: Some(EdgeProvenance::Manual),
            export_id: None,
        })
        .unwrap();
    graph
        .add_edge(LineageEdge {
            id: "e2".into(),
            from: "n_voice".into(),
            to: "n_comp".into(),
            kind: EdgeKind::Depend,
            note: None,
            provenance: Some(EdgeProvenance::Manual),
            export_id: None,
        })
        .unwrap();
    graph
        .add_edge(LineageEdge {
            id: "e3".into(),
            from: "n_comp".into(),
            to: "n_out_v1".into(),
            kind: EdgeKind::Derive,
            note: None,
            provenance: Some(EdgeProvenance::Export),
            export_id: Some("exp1".into()),
        })
        .unwrap();
    graph
        .add_edge(LineageEdge {
            id: "e4".into(),
            from: "n_out_v1".into(),
            to: "n_out_v2".into(),
            kind: EdgeKind::Supersede,
            note: None,
            provenance: Some(EdgeProvenance::Export),
            export_id: Some("exp2".into()),
        })
        .unwrap();

    // Reject cycle
    let cycle_err = graph.add_edge(LineageEdge {
        id: "e_cycle".into(),
        from: "n_comp".into(),
        to: "n_script".into(),
        kind: EdgeKind::Reference,
        note: None,
        provenance: None,
        export_id: None,
    });
    assert!(matches!(cycle_err, Err(LineageError::CycleDetected { .. })));
    assert!(graph.detect_cycles().is_empty());

    let view = graph.lineage_of("n_out_v1");
    assert_eq!(view.latest, "n_out_v2");
    assert_eq!(view.upstream.len(), 3);

    let ripple = compute_stale_ripple(&graph, &["n_script".to_string()]);
    let stale_ids: Vec<&str> = ripple
        .stale_nodes
        .iter()
        .map(|s| s.node_id.as_str())
        .collect();
    assert_eq!(stale_ids, vec!["n_voice", "n_comp", "n_out_v1"]);
    assert_eq!(ripple.affected_edges, vec!["e1", "e2", "e3"]);

    let summary = summarize_issues(vec![], &HashSet::new(), None, Some(&graph));
    assert_eq!(summary.total, 0);

    let freshness = compute_export_freshness(&ExportHashSnapshot {
        recorded_doc_hash: Some("aaa".into()),
        current_doc_hash: Some("bbb".into()),
        source_exists: Some(true),
        product_exists: Some(true),
        ..Default::default()
    });
    assert_eq!(freshness.status, ExportFreshnessStatus::Stale);
    assert!(freshness.doc_changed);
}

#[test]
fn long_lineage_walks_and_back_edges_use_bounded_stack_space() {
    fn edge(from: usize, to: usize) -> LineageEdge {
        LineageEdge {
            id: format!("e{from}-{to}"),
            from: from.to_string(),
            to: to.to_string(),
            kind: EdgeKind::Depend,
            note: None,
            provenance: None,
            export_id: None,
        }
    }
    let n = 8192;
    let mut graph = LineageGraph::from_nodes_and_edges(
        (0..n).map(|i| LineageNode::new(i.to_string(), "shot")),
        (1..n).map(|i| edge(i - 1, i)),
    );
    assert!(graph.detect_cycles().is_empty());
    assert_eq!(graph.downstream("0", n).len(), n - 1);
    assert_eq!(
        compute_stale_ripple(&graph, &["0".into()])
            .affected_edges
            .len(),
        n - 1
    );
    graph.edges.push(edge(n - 1, n - 2));
    assert_eq!(
        graph.detect_cycles(),
        [vec![
            (n - 2).to_string(),
            (n - 1).to_string(),
            (n - 2).to_string()
        ]]
    );
}

#[test]
fn annotations_groups_refs_and_plan_normalization() {
    let anchor = clean_anchor(AnnotationAnchor::Region {
        x: 0.1,
        y: 0.2,
        w: 0.95,
        h: 0.5,
    })
    .unwrap();
    match anchor {
        AnnotationAnchor::Region { w, .. } => assert!((w - 0.9).abs() < 1e-6),
        _ => panic!("expected region"),
    }

    let mut annotations = Vec::new();
    let exists = |id: &str| id == "n1";
    let err = apply_annotation_patch(
        &mut annotations,
        &[NewAnnotationSpec {
            targets: vec![AnnotationTarget {
                id: "n1".into(),
                anchor: None,
            }],
            text: "agent shouldn't create".into(),
        }],
        &[],
        "agent",
        "2026-01-01T00:00:00Z",
        exists,
    );
    assert!(matches!(err, Err(AnnotationError::Forbidden(_))));

    let created = apply_annotation_patch(
        &mut annotations,
        &[NewAnnotationSpec {
            targets: vec![AnnotationTarget {
                id: "n1".into(),
                anchor: Some(AnnotationAnchor::Text {
                    quote: "开场台词".into(),
                    prefix: None,
                    suffix: None,
                }),
            }],
            text: "这里再精简一点".into(),
        }],
        &[],
        "human",
        "2026-01-01T00:00:00Z",
        exists,
    )
    .unwrap();
    assert_eq!(created.len(), 1);

    let mut grp = ProjectGroup::new("g1", "镜头组1", vec!["n1".into()], "human", 10);
    assert!(
        grp.transition(GroupState::Queued, "human", None, 20)
            .is_ok()
    );
    assert!(
        grp.transition(GroupState::Running, "agent", None, 30)
            .is_ok()
    );
    assert!(
        grp.transition(GroupState::Passed, "human", None, 40)
            .is_err()
    );

    let nodes = vec![
        LineageNode {
            role: Some("reference".into()),
            ..LineageNode::new("n_ref", "bgm.mp3")
        },
        LineageNode {
            role: Some("product".into()),
            ..LineageNode::new("n_prod", "final.comp.json")
        },
    ];
    let edges = vec![LineageEdge {
        id: "e_ref".into(),
        from: "n_ref".into(),
        to: "n_prod".into(),
        kind: EdgeKind::Reference,
        note: None,
        provenance: Some(EdgeProvenance::RefApply),
        export_id: None,
    }];
    let refs = extract_refs(&nodes, &edges, &[], &builtin_node_types());
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].category, RefCategory::Sound);
    assert_eq!(refs[0].status, RefStatus::Candidate);
    assert_eq!(refs[0].evidence, vec!["e_ref"]);

    let plan_json = serde_json::json!({
        "title": "  片头制作  ",
        "source": "video-director",
        "steps": [
            { "id": "s1", "title": "写旁白", "status": "done", "children": [
                { "id": "s1", "title": "校对字幕", "status": "unknown_status" }
            ]},
            { "id": "s1", "title": "合成导出", "status": "running" }
        ]
    });
    let plan = normalize_plan(&plan_json, Some(100));
    assert_eq!(plan.title, "片头制作");
    assert_eq!(plan.steps.len(), 2);
    assert_ne!(plan.steps[0].id, plan.steps[1].id);
    assert_eq!(plan.steps[0].children[0].status, PlanStatus::Pending);
    assert_eq!(flatten_steps(&plan.steps).len(), 3);

    let shots = normalize_shots(&[
        ShotSpec {
            id: String::new(),
            label: Some("  Shot B ".into()),
            duration_sec: 0.0,
            fps: 0,
            order: 2,
            asset: None,
            prompt: None,
            notes: None,
        },
        ShotSpec {
            id: "shot_a".into(),
            label: Some("Shot A".into()),
            duration_sec: 3.12345,
            fps: 60,
            order: 1,
            asset: None,
            prompt: None,
            notes: None,
        },
    ]);
    assert_eq!(shots[0].id, "shot_a");
    assert_eq!(shots[0].order, 0);
    assert!((shots[0].duration_sec - 3.123).abs() < 1e-6);
    assert_eq!(shots[1].id, "shot_002");
    assert_eq!(shots[1].fps, 30);
    assert!((shots[1].duration_sec - 5.0).abs() < 1e-6);
}

#[test]
fn store_target_locks_and_atomic_io() {
    let dir = TempDir::new("store");
    let file = dir.path().join("state/counter.json");
    let locks = TargetLockMap::new();

    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..25 {
                    locked_update_json(
                        &locks,
                        &file,
                        || 0u64,
                        |count| {
                            *count += 1;
                            Ok(())
                        },
                    )
                    .unwrap();
                }
            });
        }
    });

    let final_count: u64 = read_json(&file).unwrap();
    assert_eq!(final_count, 200);

    let v_file = dir.path().join("state/doc.json");
    let d1 = write_versioned_json(&locks, &v_file, Some(0), "v1".to_string()).unwrap();
    assert_eq!(d1.rev, 1);
    let conflict = write_versioned_json(&locks, &v_file, Some(0), "stale".to_string());
    assert!(matches!(
        conflict,
        Err(StoreError::RevisionConflict {
            expected: 0,
            actual: 1
        })
    ));
    let loaded: VersionedDoc<String> = read_versioned_json(&locks, &v_file).unwrap();
    assert_eq!(loaded.data, "v1");
}

#[test]
fn store_mixed_separator_stress_across_threads() {
    let dir = TempDir::new("store-mixed-sep");
    let locks = TargetLockMap::new();
    let slash_path = dir.path().join("state/counter.json");
    let backslash_path = dir.path().join("state\\counter.json");

    std::thread::scope(|s| {
        for tid in 0..8usize {
            let p_slash = &slash_path;
            let p_back = &backslash_path;
            let locks = &locks;
            s.spawn(move || {
                for iter in 0..100usize {
                    let target = if (tid + iter).is_multiple_of(2) {
                        p_slash
                    } else {
                        p_back
                    };
                    locked_update_json(
                        locks,
                        target,
                        || 0u64,
                        |count| {
                            *count += 1;
                            Ok(())
                        },
                    )
                    .unwrap();
                }
            });
        }
    });

    let final_count: u64 = read_json(&slash_path).unwrap();
    assert_eq!(final_count, 800);
}

#[test]
fn store_cross_process_lock_child_worker() {
    let Ok(target_str) = std::env::var("MERIDIAN_LOCK_CHILD_TARGET") else {
        return;
    };
    let iters: usize = std::env::var("MERIDIAN_LOCK_CHILD_ITERS")
        .expect("MERIDIAN_LOCK_CHILD_ITERS must be set for child worker")
        .parse()
        .expect("MERIDIAN_LOCK_CHILD_ITERS must be a valid usize");
    let target = PathBuf::from(target_str);
    let locks = TargetLockMap::new();
    for _ in 0..iters {
        locked_update_json(
            &locks,
            &target,
            || 0u64,
            |count| {
                *count += 1;
                Ok(())
            },
        )
        .unwrap();
    }
}

#[test]
fn store_cross_process_exclusion_across_spawned_processes() {
    let dir = TempDir::new("store-cross-proc");
    let target_slash = dir.path().join("state/counter.json");
    let target_backslash = dir.path().join("state\\counter.json");
    let exe = std::env::current_exe().expect("locate current test binary");

    let mut children = Vec::new();
    for target in [&target_slash, &target_backslash] {
        let child = std::process::Command::new(&exe)
            .arg("--exact")
            .arg("project::tests::store_cross_process_lock_child_worker")
            .arg("--nocapture")
            .env("MERIDIAN_LOCK_CHILD_TARGET", target)
            .env("MERIDIAN_LOCK_CHILD_ITERS", "100")
            .spawn()
            .expect("spawn child worker process");
        children.push(child);
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    for mut child in children {
        loop {
            if let Some(status) = child.try_wait().expect("poll child status") {
                assert!(status.success(), "child worker exited with {status}");
                break;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("timed out waiting for cross-process lock child worker");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    let final_count: u64 = read_json(&target_slash).unwrap();
    assert_eq!(final_count, 200);
}

#[test]
fn trash_store_enforces_external_data_dir_and_lifecycle() {
    let root = TempDir::new("trash");
    let project_root = root.path().join("my-video-project");
    let external_data = root.path().join("meridian-data");
    fs::create_dir_all(project_root.join("assets")).unwrap();
    fs::create_dir_all(&external_data).unwrap();

    // Gate #4: reject data_dir inside project_root
    assert!(matches!(
        ManagedTrashStore::new(project_root.join(".meridian"), "ws_1", &project_root),
        Err(TrashError::ExternalDataDirRequired(_))
    ));
    assert!(matches!(
        ManagedTrashStore::new(project_root.join(".vw"), "ws_1", &project_root),
        Err(TrashError::ExternalDataDirRequired(_))
    ));
    assert!(matches!(
        ManagedTrashStore::new(project_root.join("trash"), "ws_1", &project_root),
        Err(TrashError::ExternalDataDirRequired(_))
    ));

    let store = ManagedTrashStore::new(&external_data, "ws_test01", &project_root).unwrap();

    // Gate #4: reject .meridian / .vw segments inside project_root
    assert!(matches!(
        store.soft_delete(".vw/canvas.json", "human"),
        Err(TrashError::ForbiddenSegment(_))
    ));
    assert!(matches!(
        store.soft_delete("sub/.meridian/secret.json", "human"),
        Err(TrashError::ForbiddenSegment(_))
    ));

    // Soft-delete -> list -> cursor -> restore -> conflict -> purge
    let clip = project_root.join("assets/clip1.txt");
    fs::write(&clip, b"hello clip").unwrap();
    let entry = store.soft_delete("assets/clip1.txt", "human").unwrap();
    assert!(!clip.exists());
    assert!(store.trash_meta_path().exists());
    assert_eq!(store.list().unwrap().len(), 1);

    let cursor = store.read_deletion_cursor().unwrap();
    assert_eq!(cursor.deletion_epoch, 1);
    assert_eq!(cursor.deleted_paths, vec!["assets/clip1.txt"]);

    let since_0 = store.read_deletion_cursor_since(0).unwrap();
    assert_eq!(since_0.deleted_paths, vec!["assets/clip1.txt"]);

    let restored = store.restore(&entry.id).unwrap();
    assert_eq!(restored.relative_path, "assets/clip1.txt");
    assert_eq!(fs::read(&clip).unwrap(), b"hello clip");
    assert!(store.list().unwrap().is_empty());

    let entry2 = store.soft_delete("assets/clip1.txt", "human").unwrap();
    fs::write(&clip, b"replacement").unwrap();
    assert!(matches!(
        store.restore(&entry2.id),
        Err(TrashError::Conflict(_))
    ));
    assert_eq!(store.purge(Some(&entry2.id)).unwrap(), 1);
    assert!(store.list().unwrap().is_empty());
}

#[test]
fn trace_recorder_scrubs_secrets_and_formats_events() {
    let mut rec = TraceRecorder::with_literals(vec!["super-secret-value".into()]);
    let ev = rec.record_with_metadata(
        TraceEventKind::ToolCall,
        "s1",
        "calling provider with sk-AbCdEf1234567890 and Bearer tok_xyz_99",
        Some(r#"{"access_token":"secret_oauth_token"} literal=super-secret-value"#),
        BTreeMap::from([(
            "header".into(),
            serde_json::json!("Bearer header_secret_123"),
        )]),
    );
    assert!(!ev.message.contains("sk-AbCdEf1234567890"));
    assert!(!ev.message.contains("tok_xyz_99"));
    let detail = ev.detail.as_deref().unwrap();
    assert!(!detail.contains("secret_oauth_token"));
    assert!(!detail.contains("super-secret-value"));
    assert!(
        !ev.metadata["header"]
            .as_str()
            .unwrap()
            .contains("header_secret_123")
    );

    let text = rec.format_text();
    assert!(text.contains("[#0001 tool_call] (s1)"));
    assert!(text.contains("****"));
}

#[test]
fn colliding_plan_defaults_follow_the_highest_seen_suffix() {
    let plan = normalize_plan(
        &serde_json::json!({"steps": [
            {"id":"s003", "title":"first", "children":[
                {"id":"s003.2","title":"claim next default"},
                {"id":"s003.2","title":"collision"}
            ]},
            {"id":"s3","title":"claim third default"},
            {"id":"s3","title":"collision"}
        ]}),
        None,
    );
    assert_eq!(plan.steps[0].children[1].id, "s003.3");
    assert_eq!(plan.steps[2].id, "s4");
}

#[test]
fn trash_restore_moves_payload_before_removing_index_and_recovers_on_reopen() {
    // 1. Mid-restore failure after payload move+fsync but before trash-meta.json removal:
    //    payload is already durable at destination, trash-meta.json still retains entry until
    //    crash recovery completes cleanly on reopen.
    {
        let root = TempDir::new("trash-restore-crash");
        let project_root = root.path().join("project");
        let data_dir = root.path().join("data");
        fs::create_dir_all(project_root.join("assets")).unwrap();
        let store = ManagedTrashStore::new(&data_dir, "ws_restore", &project_root).unwrap();

        let clip = project_root.join("assets/take1.txt");
        let bytes = b"durable restored payload";
        fs::write(&clip, bytes).unwrap();
        let entry = store.soft_delete("assets/take1.txt", "human").unwrap();
        assert!(!clip.exists());

        let err = store
            .restore_with_overwrite_using(&entry.id, false, |dest| {
                // Payload MUST already be moved and readable at `dest` BEFORE index removal.
                assert_eq!(fs::read(dest).unwrap(), bytes);
                let ledger: TrashLedger = read_json(&store.trash_meta_path()).unwrap();
                assert!(
                    ledger.items.iter().any(|item| item.id == entry.id),
                    "trash index entry must not be removed before payload move completes"
                );
                Err(TrashError::Io(std::io::Error::other(
                    "simulated crash before index removal",
                )))
            })
            .unwrap_err();
        assert!(err.to_string().contains("simulated crash"));
        assert_eq!(fs::read(&clip).unwrap(), bytes);
        assert!(store.journal_path().exists());

        // Reopen reconciles `Restored` journal: removes entry from trash-meta.json and cleans journal.
        let reopened = ManagedTrashStore::new(&data_dir, "ws_restore", &project_root).unwrap();
        assert!(!reopened.journal_path().exists());
        assert!(reopened.list().unwrap().is_empty());
        assert_eq!(fs::read(&clip).unwrap(), bytes);
    }

    // 2. Partial cross-volume restore crash (`PendingRestore` with payload in restore staging):
    //    reopening completes the partial move to destination and removes the index entry.
    {
        let root = TempDir::new("trash-restore-partial");
        let project_root = root.path().join("project");
        let data_dir = root.path().join("data");
        fs::create_dir_all(project_root.join("assets")).unwrap();
        let store = ManagedTrashStore::new(&data_dir, "ws_partial", &project_root).unwrap();

        let clip = project_root.join("assets/take2.txt");
        let bytes = b"cross-volume restore payload";
        fs::write(&clip, bytes).unwrap();
        let entry = store.soft_delete("assets/take2.txt", "human").unwrap();

        let stage_dir = store
            .state_dir()
            .join(format!(".trash-restore-stage-{}.tmp", entry.id));
        fs::create_dir_all(&stage_dir).unwrap();
        let staged_payload = stage_dir.join("original");
        fs::rename(store.payload_dir().join(&entry.id), &staged_payload).unwrap();

        atomic_write_json(
            &store.journal_path(),
            &TrashJournal {
                version: 1,
                workspace_id: "ws_partial".into(),
                state: TrashJournalState::PendingRestore,
                entry: entry.clone(),
                source_staging_path: Some(staged_payload.clone()),
                target_payload_path: Some(store.payload_dir().join(&entry.id)),
                source_identity: Some(trash::TrashSourceIdentity {
                    is_dir: false,
                    size_bytes: bytes.len() as u64,
                    sha256: Some(crate::tools::hash::sha256_hex(bytes)),
                    volume_serial: None,
                    file_index: None,
                }),
            },
        )
        .unwrap();

        let reopened = ManagedTrashStore::new(&data_dir, "ws_partial", &project_root).unwrap();
        assert!(!reopened.journal_path().exists());
        assert!(!staged_payload.exists());
        assert!(reopened.list().unwrap().is_empty());
        assert_eq!(fs::read(&clip).unwrap(), bytes);
    }

    // 3. Failed restore before move (occupied destination without overwrite) keeps index & payload.
    {
        let root = TempDir::new("trash-restore-fail");
        let project_root = root.path().join("project");
        let data_dir = root.path().join("data");
        fs::create_dir_all(project_root.join("assets")).unwrap();
        let store = ManagedTrashStore::new(&data_dir, "ws_fail", &project_root).unwrap();

        let clip = project_root.join("assets/take3.txt");
        fs::write(&clip, b"trashed").unwrap();
        let entry = store.soft_delete("assets/take3.txt", "human").unwrap();
        fs::write(&clip, b"occupant").unwrap();

        assert!(matches!(
            store.restore(&entry.id),
            Err(TrashError::Conflict(_))
        ));
        assert_eq!(store.list().unwrap(), vec![entry.clone()]);
        assert!(store.payload_dir().join(&entry.id).exists());
        assert!(!store.journal_path().exists());
    }
}
