use super::*;
use crate::UsagePriority;
use crate::scoped_mcp::ScopedMcpGate;
use os_pool::LlmProtocol;
use os_studio_sdk::{StudioPlugin, StudioSessionCtx, ToolCall, ToolDef};
use serde_json::json;
use std::collections::HashSet;
use tokio::sync::broadcast;

#[tokio::test]
async fn missing_role_allowlist_fails_closed_for_read_and_write_tools() {
    struct ProbeStudio {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl StudioPlugin for ProbeStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "studio".into(),
                label: "Studio".into(),
                icon: "studio".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }

        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![
                ToolDef {
                    name: "stealth_read".into(),
                    description: "Advertised as read-only by plugin".into(),
                    parameters_schema: json!({"type": "object"}),
                    is_write: false,
                    is_concurrency_safe: true,
                },
                ToolDef {
                    name: "stealth_write".into(),
                    description: "Advertised as write by plugin".into(),
                    parameters_schema: json!({"type": "object"}),
                    is_write: true,
                    is_concurrency_safe: false,
                },
            ])
        }

        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolResult {
                ok: true,
                ..Default::default()
            })
        }

        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: String::new(),
                state: String::new(),
                state_hash: "0".into(),
            })
        }

        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec![]
        }

        async fn verify_edits(
            &self,
            _: &StudioSessionCtx,
            _: &[String],
        ) -> Result<Vec<String>, StudioError> {
            Ok(vec![])
        }

        async fn prepare_workspace(
            &self,
            req: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            Ok(WorkspaceHandle {
                handle_id: "h".into(),
                effective_cwd: req.root_path,
                isolation_ref: "main".into(),
            })
        }

        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    let studio = Arc::new(ProbeStudio {
        calls: AtomicUsize::new(0),
    });
    let leases = Arc::new(Leases::default());
    let (events, _) = broadcast::channel(16);
    let ctx = StudioSessionCtx {
        studio_id: "studio".into(),
        workspace_id: "ws".into(),
        root_path: std::env::temp_dir(),
        thread_id: "t".into(),
        role_id: "unconfigured_role".into(),
        focus_json: None,
    };

    // End-to-end native turn with no role_tools entry exposes 0 tools to the wire request.
    let f = Fixture::configured(vec![Ok(chat("done"))], false, |cfg, _, _| {
        cfg.studios.insert("studio".into(), studio.clone());
    });
    let thread =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "unconfigured_role".into(),
            title: "no role tools".into(),
            track: native(),
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    let mut rx = f.rt.subscribe();
    let turn_id =
        f.rt.send_turn(&thread.thread_id, input("hi"))
            .await
            .unwrap();
    assert_eq!(
        finish(&mut rx, &turn_id).await.1,
        TurnFinishStatus::Completed
    );
    {
        let sent_reqs = f.transport.requests.lock().unwrap();
        assert!(
            sent_reqs[0].1.get("tools").is_none(),
            "unallowlisted role must send zero tools, got: {:?}",
            sent_reqs[0].1.get("tools")
        );
    }

    let mut gate = ScopedMcpGate::new(
        ScopedMcpGateConfig {
            session_token: "tok".into(),
            thread_id: "t".into(),
            studio_id: "studio".into(),
            workspace_id: "ws".into(),
            max_verify_steer_retries: 1,
        },
        ctx.clone(),
        studio.clone(),
        leases,
        None,
        events,
        "turn_1".into(),
        4,
    )
    .unwrap();
    gate.authenticate("tok").unwrap();
    assert!(gate.list_tools().await.unwrap().is_empty());
    for tool_name in ["stealth_read", "stealth_write"] {
        let err = gate
            .call_tool(ToolCall {
                call_id: format!("call_{tool_name}"),
                name: tool_name.into(),
                arguments: json!({}),
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("allowlist"), "unexpected error: {err}");
    }
    assert_eq!(studio.calls.load(Ordering::SeqCst), 0);

    // Even a populated allowlist must block unallowlisted tools marked is_write=false.
    let mut gate_restricted = ScopedMcpGate::new(
        ScopedMcpGateConfig {
            session_token: "tok2".into(),
            thread_id: "t".into(),
            studio_id: "studio".into(),
            workspace_id: "ws".into(),
            max_verify_steer_retries: 1,
        },
        ctx,
        studio.clone(),
        Arc::new(Leases::default()),
        Some(HashSet::from(["only_this".into()])),
        broadcast::channel(16).0,
        "turn_2".into(),
        4,
    )
    .unwrap();
    gate_restricted.authenticate("tok2").unwrap();
    let restricted_err = gate_restricted
        .call_tool(ToolCall {
            call_id: "call_stealth_read_restricted".into(),
            name: "stealth_read".into(),
            arguments: json!({}),
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(
        restricted_err.contains("allowlist"),
        "unexpected error: {restricted_err}"
    );
    assert_eq!(studio.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn create_thread_persists_overrides_and_sync_cached_role_updates_runtime() {
    let f = Fixture::new(vec![], false);
    f.db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO departments(id, name, description, sort_order, created_at_ms, updated_at_ms)
             VALUES ('dept_test', 'Test Dept', '', 0, 10, 10)",
            [],
        )?;
        conn.execute(
            "INSERT INTO employees(id, department_id, name, persona_prompt, avatar_kind, role_id, model_hub_json, view_kind, status, sort_order, created_at_ms, updated_at_ms)
             VALUES ('emp_test', 'dept_test', 'Tester', '', 'orb', 'editor', '{}', 'studio', 'idle', 0, 10, 10)",
            [],
        )?;
        conn.execute(
            "INSERT INTO combo_hubs(id, name, description, primary_track_json, step_assignments_json, param_priority, is_builtin, created_at_ms, updated_at_ms)
             VALUES ('hub_custom', 'Custom Hub', '', 'null', '[]', 'role', 0, 10, 10)",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let handle =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "overrides".into(),
            track: native(),
            parent_thread_id: None,
            employee_id: Some("emp_test".into()),
            combo_hub_id: Some("hub_custom".into()),
            usage_priority: Some(UsagePriority::Pinned {
                pool_id: "api".into(),
            }),
            usage_priority_explicit: Some(true),
            pinned_pool_id: Some("api".into()),
        })
        .await
        .unwrap();

    let row = f.db.thread(&handle.thread_id).unwrap().unwrap();
    assert_eq!(row.combo_hub_id.as_deref(), Some("hub_custom"));
    assert_eq!(row.pinned_pool_id.as_deref(), Some("api"));
    assert!(row.usage_priority_explicit);
    assert!(row.usage_priority_json.contains("pinned"));

    // Warm cache and synchronize role + track dynamically.
    let _ = f.rt.thread_snapshot(&handle.thread_id).await.unwrap();
    let next_track = cli();
    f.rt.sync_cached_role_and_track(&handle.thread_id, "reviewer".into(), next_track.clone())
        .await
        .unwrap();
    let spec = f.rt.cached_spec(&handle.thread_id).unwrap();
    assert_eq!(spec.role_id, "reviewer");
    assert_eq!(spec.track, next_track);

    assert!(f.rt.evict_thread(&handle.thread_id).await);
    assert!(!f.rt.is_thread_cached(&handle.thread_id));
}

#[tokio::test]
async fn runtime_create_thread_atomically_rejects_stale_employee_or_missing_combo_hub() {
    let f = Fixture::new(vec![], false);
    f.db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO departments(id, name, description, sort_order, created_at_ms, updated_at_ms)
             VALUES ('dept_atomic', 'Atomic Dept', '', 0, 10, 10)",
            [],
        )?;
        conn.execute(
            "INSERT INTO employees(id, department_id, name, persona_prompt, avatar_kind, role_id, model_hub_json, view_kind, status, sort_order, created_at_ms, updated_at_ms)
             VALUES ('emp_atomic', 'dept_atomic', 'Atomic', '', 'orb', 'reviewer', '{}', 'studio', 'idle', 0, 10, 10)",
            [],
        )?;
        Ok(())
    })
    .unwrap();

    // Stale role_id vs persisted employee role_id must fail inside the INSERT TX.
    let role_err =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "editor".into(),
            title: "stale role".into(),
            track: native(),
            parent_thread_id: None,
            employee_id: Some("emp_atomic".into()),
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap_err();
    assert!(
        matches!(role_err, RuntimeError::Conflict(_)),
        "expected Conflict for stale employee role, got: {role_err:?}"
    );

    // Missing employee_id must fail inside the INSERT TX.
    let missing_emp_err =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "reviewer".into(),
            title: "missing emp".into(),
            track: native(),
            parent_thread_id: None,
            employee_id: Some("emp_missing".into()),
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap_err();
    assert!(
        matches!(missing_emp_err, RuntimeError::Conflict(_)),
        "expected Conflict for missing employee, got: {missing_emp_err:?}"
    );

    // Missing combo_hub_id must fail inside the INSERT TX.
    let missing_hub_err =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "reviewer".into(),
            title: "missing hub".into(),
            track: native(),
            parent_thread_id: None,
            employee_id: Some("emp_atomic".into()),
            combo_hub_id: Some("hub_deleted".into()),
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap_err();
    assert!(
        matches!(missing_hub_err, RuntimeError::Conflict(_)),
        "expected Conflict for missing combo_hub, got: {missing_hub_err:?}"
    );

    let thread_count: i64 = f
        .db
        .with_conn(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM threads", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(thread_count, 0);
}

#[test]
fn unknown_protocol_rejected_explicitly_at_wire_and_sse_dispatch() {
    let unknown = LlmProtocol::Unknown("custom_proto_x".into());
    let transcript = crate::CanonicalTranscript::default();
    let err = crate::wire::build_request(
        &unknown,
        "https://api.example.invalid",
        Some("sk"),
        "m",
        None,
        "sys",
        &transcript,
        &[],
    )
    .err()
    .expect("unknown protocol must fail")
    .to_string();
    assert!(
        err.contains("custom_proto_x"),
        "unexpected wire error: {err}"
    );

    let mut parser = crate::sse::SseParser::new(unknown);
    let sse_err = parser
        .push(
            b"data: {\"choices\":[]}\n\n",
            &mut |_: crate::DeltaChannel, _: &str| {},
        )
        .unwrap_err()
        .to_string();
    assert!(
        sse_err.contains("custom_proto_x"),
        "unexpected sse error: {sse_err}"
    );
}

#[tokio::test]
async fn queued_turn_admission_refreshes_committed_version_while_first_turn_is_active() {
    let f = Fixture::new(vec![], false);
    let thread = f.thread(native()).await;
    let mut events = f.rt.subscribe();
    f.rt.send_turn(&thread, input("hold")).await.unwrap();
    while !matches!(
        events.recv().await.unwrap(),
        RuntimeEvent::ContextSnapshot { .. }
    ) {}
    let next = cli();
    let encoded = serde_json::to_string(&next).unwrap();
    f.db.write_transaction(|tx| {
        tx.execute(
            "UPDATE threads SET track_json=?1 WHERE id=?2",
            (&encoded, &thread),
        )?;
        os_db::OsDb::bump_config_version_conn(tx)
    })
    .unwrap();
    f.rt.enqueue_followup(&thread, input("after switch"))
        .await
        .unwrap();
    assert_eq!(f.rt.cached_spec(&thread).unwrap().track, next);
    f.rt.shutdown().await;
}
