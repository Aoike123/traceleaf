use super::*;

#[tokio::test]
async fn compiled_schema_vectors_enforce_identical_validation_across_native_mcp_and_ipc() {
    // 1) Shared invalid regex schema vectors must fail compilation and listing across all entrypoints.
    for bad_schema in [
        json!({"type":"object","properties":{"x":{"type":"string","pattern":"\\bword\\b"}}}),
        json!({"type":"object","properties":{"x":{"type":"string","pattern":"(a)\\1"}}}),
        json!({"type":"object","properties":{"x":{"type":"string","pattern":"\\x41"}}}),
    ] {
        assert!(CompiledToolSchema::compile(&bad_schema).is_err());
    }

    // 2) Valid compiled schema enforced identically on Native READ+WRITE, Scoped MCP, and IPC studio_call_tool.
    let base = ext_temp_dir("schema-vectors");
    let ws_root = base.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let writes = Arc::new(Mutex::new(Vec::new()));
    let studio = Arc::new(ResearchStudio {
        writes: writes.clone(),
    });

    let mut role_tools = HashMap::new();
    role_tools.insert(
        ("research".into(), "analyst".into()),
        ["research_fetch".into(), "research_save_note".into()]
            .into_iter()
            .collect(),
    );

    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(base.join("data")),
            extra_studios: vec![studio.clone()],
            extra_role_tools: role_tools,
            ..Default::default()
        },
    )
    .unwrap();
    let ws = app
        .register_workspace("research", ws_root.to_str().unwrap(), None)
        .await
        .unwrap();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws.id.clone(),
            studio_id: "research".into(),
            role_id: "analyst".into(),
            title: "schema".into(),
            track: ExecutionTrack::Native {
                pool_id: "p1".into(),
                model: "m1".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    let ctx = StudioSessionCtx {
        studio_id: "research".into(),
        workspace_id: ws.id.clone(),
        root_path: ws_root.clone(),
        thread_id: thr.thread_id.clone(),
        role_id: "analyst".into(),
        focus_json: None,
    };

    let bad_read = ToolCall {
        call_id: "bad-r".into(),
        name: "research_fetch".into(),
        arguments: json!({"topic": "INVALID!"}),
    };
    let bad_write = ToolCall {
        call_id: "bad-w".into(),
        name: "research_save_note".into(),
        arguments: json!({"note": "ok", "extra": 1}),
    };

    // IPC rejects invalid READ and WRITE arguments with Validation.
    assert!(matches!(
        app.studio_call_tool("research", ctx.clone(), bad_read.clone())
            .await,
        Err(AppError::InvalidArgument(_))
    ));
    assert!(matches!(
        app.studio_call_tool("research", ctx.clone(), bad_write.clone())
            .await,
        Err(AppError::InvalidArgument(_))
    ));

    // Scoped MCP gate rejects identical READ and WRITE payloads with InvalidArgument.
    let mut gate = ScopedMcpGate::new(
        ScopedMcpGateConfig {
            session_token: "tok-s".into(),
            thread_id: ctx.thread_id.clone(),
            studio_id: "research".into(),
            workspace_id: ws.id.clone(),
            max_verify_steer_retries: 1,
        },
        ctx.clone(),
        studio.clone(),
        app.studio_leases.clone(),
        Some(
            ["research_fetch".into(), "research_save_note".into()]
                .into_iter()
                .collect(),
        ),
        broadcast::channel(8).0,
        "turn-schema".into(),
        4,
    )
    .unwrap();
    gate.authenticate("tok-s").unwrap();
    assert!(matches!(
        gate.call_tool(bad_read).await,
        Err(RuntimeError::InvalidArgument(_))
    ));
    assert!(matches!(
        gate.call_tool(bad_write).await,
        Err(RuntimeError::InvalidArgument(_))
    ));
    let _ = gate.release().await;

    // Native loop validates READ calls via compiled schema before dispatching to studio.
    let native_bad_read_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"nr1\",\"function\":{\"name\":\"research_fetch\",\"arguments\":\"{\\\"topic\\\":\\\"BAD\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_owned();
    let native_done_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_owned();
    let pool_dir = base.join("native-db");
    std::fs::create_dir_all(&pool_dir).unwrap();
    let app_native = MeridianApp::open_at(
        pool_dir.join("m.sqlite"),
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(base.join("data2")),
            extra_studios: vec![Arc::new(ResearchStudio {
                writes: Arc::new(Mutex::new(Vec::new())),
            })],
            extra_role_tools: [(
                ("research".into(), "analyst".into()),
                ["research_fetch".into(), "research_save_note".into()]
                    .into_iter()
                    .collect(),
            )]
            .into_iter()
            .collect(),
            transport: Some(Arc::new(QueueTransport(Mutex::new(VecDeque::from([
                native_bad_read_sse,
                native_done_sse,
            ]))))),
            ..Default::default()
        },
    )
    .unwrap();
    let ws2 = app_native
        .register_workspace("research", ws_root.to_str().unwrap(), None)
        .await
        .unwrap();
    app_native
        .upsert_pool_endpoint(UpsertPoolEndpointRequest {
            id: "ep_n".into(),
            pool_id: "pool_n".into(),
            endpoint_kind: EndpointKind::LlmApi {
                protocol: LlmProtocol::OpenaiCompletions,
                base_url: "https://native-schema.example.invalid/v1".into(),
            },
            credential_ref: "cred_n".into(),
            models: vec!["gpt-5.4".into()],
            weight: Some(100),
            max_concurrency: Some(2),
            enabled: Some(true),
            secret: Some("sk-n".into()),
        })
        .await
        .unwrap();
    let thr2 = app_native
        .create_thread(CreateThreadSpec {
            workspace_id: ws2.id,
            studio_id: "research".into(),
            role_id: "analyst".into(),
            title: "native-read-schema".into(),
            track: ExecutionTrack::Native {
                pool_id: "pool_n".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    let mut rx2 = app_native.runtime().subscribe();
    let t2 = app_native
        .send_turn(
            &thr2.thread_id,
            TurnInput {
                text: "fetch invalid".into(),
                image_paths: vec![],
                focus_json: None,
            },
        )
        .await
        .unwrap();
    let mut saw_rejected_read = false;
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while let Ok(ev) = rx2.recv().await {
            if let RuntimeEvent::ToolCallFinished { ok, tool, .. } = &ev
                && tool == "research_fetch"
                && !*ok
            {
                saw_rejected_read = true;
            }
            if let RuntimeEvent::TurnCompleted { turn_id, .. } = ev
                && turn_id == t2.turn_id
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        saw_rejected_read,
        "native READ call must fail schema validation before studio execution"
    );

    let _ = app.shutdown().await;
    let _ = app_native.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn runtime_sqlite_busy_preserves_transient_category_and_source_without_string_matching() {
    let raw = os_db::rusqlite::Error::SqliteFailure(
        os_db::rusqlite::ffi::Error::new(os_db::rusqlite::ffi::SQLITE_BUSY),
        Some("opaque driver message without text hint".into()),
    );
    let rt_err = RuntimeError::Database(os_db::DbError::Sqlite(raw));
    let app_err = AppError::from(rt_err);
    assert_eq!(app_err.category(), ErrorCategory::TransientDatabase);
    assert!(app_err.is_retryable());
    assert!(
        std::error::Error::source(&app_err).is_some(),
        "AppError must preserve #[source] across os_runtime -> os_app"
    );
    let wire = serde_json::to_value(&app_err).unwrap();
    assert_eq!(wire["code"], "database");
    assert!(wire["message"].is_string());
}

#[test]
fn docs_architecture_mermaid_dag_matches_workspace_cargo_manifests() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let workspace_toml = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let mut member_paths = Vec::new();
    let mut in_members = false;
    for line in workspace_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("members") {
            in_members = true;
            continue;
        }
        if in_members {
            if trimmed.starts_with(']') {
                break;
            }
            let cleaned = trimmed.trim_matches(|c| matches!(c, '"' | ',' | ' '));
            if !cleaned.is_empty() {
                member_paths.push(cleaned.to_owned());
            }
        }
    }
    assert_eq!(member_paths.len(), 14, "expected 14 workspace crates");

    let mut pkg_by_dir = HashMap::new();
    let mut pkg_names = BTreeSet::new();
    let mut manifest_texts = HashMap::new();
    for rel in &member_paths {
        let text = std::fs::read_to_string(root.join(rel).join("Cargo.toml")).unwrap();
        let pkg_name = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("name = "))
            .unwrap()
            .trim_matches('"')
            .to_owned();
        pkg_by_dir.insert(rel.clone(), pkg_name.clone());
        pkg_names.insert(pkg_name.clone());
        manifest_texts.insert(pkg_name, text);
    }

    // Parse only `[dependencies]` (not `[dev-dependencies]`) intra-workspace edges.
    let mut actual_edges: BTreeSet<(String, String)> = BTreeSet::new();
    for (pkg, text) in &manifest_texts {
        let mut in_deps = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_deps = trimmed == "[dependencies]"
                    || trimmed == "[target.'cfg(not(mobile))'.dependencies]";
                continue;
            }
            if !in_deps || trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((dep, _)) = trimmed.split_once('=') {
                let dep_name = dep.trim();
                if pkg_names.contains(dep_name) {
                    actual_edges.insert((dep_name.to_owned(), pkg.clone()));
                }
            }
        }
    }

    // Verify acyclicity via Kahn's topological sort.
    let mut indegree: HashMap<String, usize> = pkg_names.iter().map(|n| (n.clone(), 0)).collect();
    for (_, to) in &actual_edges {
        *indegree.get_mut(to).unwrap() += 1;
    }
    let mut q: VecDeque<String> = indegree
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(k, _)| k.clone())
        .collect();
    let mut visited = 0usize;
    while let Some(node) = q.pop_front() {
        visited += 1;
        for (from, to) in &actual_edges {
            if from == &node {
                let d = indegree.get_mut(to).unwrap();
                *d -= 1;
                if *d == 0 {
                    q.push_back(to.clone());
                }
            }
        }
    }
    assert_eq!(visited, pkg_names.len(), "workspace Cargo DAG has a cycle");

    // Parse Mermaid flowchart in docs/architecture.md and assert exact crate/edge parity.
    let arch = std::fs::read_to_string(root.join("docs/architecture.md")).unwrap();
    let mut alias_to_pkg = HashMap::new();
    let mut doc_edges: BTreeSet<(String, String)> = BTreeSet::new();
    let mut in_first_mermaid = false;
    for line in arch.lines() {
        let trimmed = line.trim();
        if trimmed == "```mermaid" {
            in_first_mermaid = true;
            continue;
        }
        if in_first_mermaid && trimmed == "```" {
            break;
        }
        if !in_first_mermaid {
            continue;
        }
        if let Some((alias, rest)) = trimmed.split_once("[\"") {
            let label = rest
                .split('<')
                .next()
                .unwrap_or(rest)
                .trim_matches('"')
                .trim();
            let crate_name = if label == "apps/desktop" || label.starts_with("apps/desktop") {
                "meridian-desktop"
            } else {
                label
            };
            if pkg_names.contains(crate_name) {
                alias_to_pkg.insert(alias.trim().to_owned(), crate_name.to_owned());
            }
        } else if let Some((lhs, rhs)) = trimmed.split_once("-->") {
            let from_pkg = alias_to_pkg.get(lhs.trim()).expect("known source alias");
            let to_pkg = alias_to_pkg.get(rhs.trim()).expect("known target alias");
            doc_edges.insert((from_pkg.clone(), to_pkg.clone()));
        }
    }
    assert_eq!(
        alias_to_pkg.len(),
        14,
        "docs/architecture.md must list all 14 workspace crates distinctly"
    );
    assert_eq!(
        doc_edges, actual_edges,
        "docs/architecture.md DAG edges diverged from Cargo.toml"
    );
}
