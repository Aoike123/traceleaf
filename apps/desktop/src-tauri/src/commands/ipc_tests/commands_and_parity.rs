use super::*;

#[test]
fn remaining_ipc_commands_cover_bootstrap_attention_assets_methods_guardrails_browser_cleanup_and_drill()
 {
    let root = std::env::temp_dir().join(format!("meridian-ipc-full-{}", uuid::Uuid::new_v4()));
    let ws_root = root.join("workspace");
    let data_dir = root.join("data");
    let worktree_root = root.join("worktrees");
    std::fs::create_dir_all(&ws_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&worktree_root).unwrap();

    let state = AppState::in_memory_with_options(
        studio_video_bridge::VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        os_app::AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(worktree_root),
            browser_driver: Some(std::sync::Arc::new(IpcMockBrowserDriver)),
            ..Default::default()
        },
    )
    .unwrap();
    let ipc = Ipc::new(state.clone());

    // Register workspace + thread + bootstrap + telemetry.
    let ws = ipc
        .call(
            "register_workspace",
            json!({
                "studioId": "video",
                "rootPath": ws_root.to_str().unwrap(),
                "displayName": "Full IPC WS"
            }),
        )
        .unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let thr = ipc
        .call(
            "create_thread",
            json!({
                "spec": {
                    "workspace_id": ws_id,
                    "studio_id": "video",
                    "role_id": "director",
                    "title": "IPC Browser Thread",
                    "track": {
                        "track": "native",
                        "pool_id": "pool_api",
                        "model": "gpt-5.4",
                        "reasoning_effort": null
                    },
                    "parent_thread_id": null
                }
            }),
        )
        .unwrap();
    let tid = thr["thread_id"].as_str().unwrap().to_owned();

    let boot = ipc.call("get_bootstrap_state", json!({})).unwrap();
    assert!(boot["workspaces"].as_array().unwrap().len() == 1);
    let telemetry = ipc
        .call("get_telemetry_overview", json!({ "threadId": null }))
        .unwrap();
    assert!(telemetry["total_cost_usd"].is_number());

    // Attention queue list + resolve.
    state
        .app
        .db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO telemetry_media_jobs
                 (job_id, workspace_id, studio_id, thread_id, pack, operation, pool_id, endpoint_id, driver_id, status, created_at_ms)
                 VALUES ('job_ipc_1', ?1, 'video', ?2, 'render', 'export', 'media', 'ep', 'renderer', 'ambiguous', 100)",
                [&ws_id, &tid],
            )?;
            conn.execute(
                "INSERT INTO attention_queue
                 (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
                 VALUES ('att_ipc_1', 'video', ?1, ?2, 'ambiguous_alert', 1, 'Check', '{\"job_id\":\"job_ipc_1\"}', 'pending', 100)",
                [&ws_id, &tid],
            )?;
            Ok(())
        })
        .unwrap();
    let queue = ipc
        .call("list_attention_queue", json!({ "includeResolved": false }))
        .unwrap();
    assert_eq!(queue.as_array().unwrap().len(), 1);
    let att_id = queue[0]["id"].as_str().unwrap().to_owned();
    let resolved = ipc
        .call(
            "resolve_attention_item",
            json!({ "id": att_id, "resolution": { "approved": true, "verified": true } }),
        )
        .unwrap();
    assert_eq!(resolved["status"], "resolved");

    // Global assets CRUD + trash + restore + apply to project.
    let asset = ipc
        .call(
            "upsert_global_asset",
            json!({
                "request": {
                    "id": null,
                    "category": "voice",
                    "pack": "voice",
                    "title": "IPC Voice",
                    "summary": "Asset summary",
                    "source_rel_path": null,
                    "preview_url": null,
                    "tags": ["calm"],
                    "duration_sec": 3.5,
                    "metadata_json": null
                }
            }),
        )
        .unwrap();
    let asset_id = asset["id"].as_str().unwrap().to_owned();
    let assets = ipc
        .call("list_global_assets", json!({ "query": null }))
        .unwrap();
    assert!(
        assets
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == asset_id)
    );
    ipc.call(
        "trash_global_asset",
        json!({ "assetId": asset_id, "permanent": false }),
    )
    .unwrap();
    let restored = ipc
        .call("restore_global_asset", json!({ "assetId": asset_id }))
        .unwrap();
    assert_eq!(restored["trashed"], false);
    let applied = ipc
        .call(
            "apply_asset_to_project",
            json!({ "assetId": asset_id, "workspaceId": ws_id }),
        )
        .unwrap();
    assert_eq!(applied["workspace_id"], ws_id);

    // Unified methods CRUD + project binding + guardrails.
    let method = ipc
        .call(
            "upsert_unified_method",
            json!({
                "request": {
                    "id": "ipc-method",
                    "scope": "general",
                    "title": "IPC Method",
                    "summary": "s",
                    "steps_json": [{ "step_id": "s1", "title": "Plan", "owner_role": "director" }],
                    "gates_json": null
                }
            }),
        )
        .unwrap();
    assert_eq!(method["id"], "ipc-method");
    let bound = ipc
        .call(
            "bind_project_method",
            json!({ "workspaceId": ws_id, "methodId": "ipc-method" }),
        )
        .unwrap();
    assert_eq!(bound["method_id"], "ipc-method");
    let fetched_binding = ipc
        .call(
            "get_project_method_binding",
            json!({ "workspaceId": ws_id }),
        )
        .unwrap();
    assert_eq!(fetched_binding["method_id"], "ipc-method");
    ipc.call(
        "bind_project_method",
        json!({ "workspaceId": ws_id, "methodId": null }),
    )
    .unwrap();
    ipc.call("delete_unified_method", json!({ "methodId": "ipc-method" }))
        .unwrap();

    let mut guardrails = ipc.call("get_execution_guardrails", json!({})).unwrap();
    guardrails["timeout_seconds"] = json!(180);
    let updated_guardrails = ipc
        .call(
            "update_execution_guardrails",
            json!({ "guardrails": guardrails }),
        )
        .unwrap();
    assert_eq!(updated_guardrails["timeout_seconds"], 180);

    // Browser session + navigation + takeover + resume + capture + approval.
    assert!(
        ipc.call("get_browser_session", json!({ "threadId": tid }))
            .unwrap()
            .is_null()
    );
    let nav = ipc
        .call(
            "browser_navigate",
            json!({ "threadId": tid, "url": "https://example.org/ipc" }),
        )
        .unwrap();
    assert_eq!(nav["url"], "https://example.org/ipc");
    let took = ipc
        .call(
            "browser_takeover",
            json!({ "threadId": tid, "reason": "review" }),
        )
        .unwrap();
    assert_eq!(took["interactive"], true);
    let cap = ipc
        .call("browser_capture_to_thread", json!({ "threadId": tid }))
        .unwrap();
    assert_eq!(cap["width"], 1);
    state
        .app
        .db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE browser_sessions SET pending_approval_json = ?1 WHERE thread_id = ?2",
                [
                    &json!({"approval_id":"apr_ipc","reason":"ok","target_url":"https://example.org/ipc","waited_ms":0,"created_at_ms":1}).to_string(),
                    &tid,
                ],
            )?;
            Ok(())
        })
        .unwrap();
    let approved = ipc
        .call(
            "resolve_browser_approval",
            json!({ "threadId": tid, "approvalId": "apr_ipc", "allow": true }),
        )
        .unwrap();
    assert!(approved["pending_approval"].is_null());
    let resumed = ipc
        .call("browser_resume", json!({ "threadId": tid }))
        .unwrap();
    assert_eq!(resumed["mode"], "agent");

    // Cleanup + quota cycle drill.
    let candidates = ipc.call("list_cleanup_candidates", json!({})).unwrap();
    assert_eq!(candidates.as_array().unwrap().len(), 1);
    let cleanup = ipc
        .call(
            "execute_session_cleanup",
            json!({ "request": { "thread_ids": [tid], "preserve_ledger": false } }),
        )
        .unwrap();
    assert_eq!(cleanup["deleted_threads"], 1);
    assert_eq!(cleanup["failed_cleanup_thread_ids"], json!([]));
    assert_eq!(cleanup["cleanup_errors"], json!([]));

    state
        .app
        .db()
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO quota_cycles (id, pool_id, endpoint_id, window_kind, cycle_start_ms, resets_at_ms, peak_used_fraction, external_used_fraction, implied_value_usd, frozen)
                 VALUES ('cyc_ipc', 'codex', 'ep_1', 'weekly', 1000, 9000, 0.5, 0.0, 20.0, 0)",
                [],
            )?;
            conn.execute(
                "INSERT INTO quota_observations (cycle_id, observed_at_ms, used_fraction, is_saturated)
                 VALUES ('cyc_ipc', 2000, 0.1, 0), ('cyc_ipc', 4000, 0.5, 0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let drill = ipc
        .call("get_quota_cycle_drill", json!({ "cycleId": "cyc_ipc" }))
        .unwrap();
    assert_eq!(drill["cycle_id"], "cyc_ipc");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ipc_tests_register_every_tauri_command_from_lib_rs() {
    fn extract_commands(src: &str, prefix: &str) -> std::collections::BTreeSet<String> {
        let mut set = std::collections::BTreeSet::new();
        let mut in_handler = false;
        for line in src.lines() {
            let trimmed = line.trim();
            if trimmed.contains("tauri::generate_handler![") {
                in_handler = true;
                continue;
            }
            if in_handler {
                if trimmed.starts_with(']') {
                    break;
                }
                if let Some(rest) = trimmed.strip_prefix(prefix) {
                    let name = rest.trim_end_matches(',').trim();
                    if !name.is_empty() {
                        set.insert(name.to_owned());
                    }
                }
            }
        }
        set
    }

    let prod = extract_commands(include_str!("../../lib.rs"), "commands::");
    let tested = extract_commands(include_str!("mod.rs"), "super::");
    assert_eq!(prod.len(), 69, "expected 69 production commands in lib.rs");
    assert_eq!(
        tested, prod,
        "ipc_tests.rs must register 69/69 commands from lib.rs"
    );
}

#[test]
fn ipc_parity_exercises_turn_fork_tool_render_and_secret_wire_contracts() {
    let root = std::env::temp_dir().join(format!(
        "meridian-ipc-parity-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_root = root.join("workspace");
    let data_dir = root.join("data");
    let worktree_root = root.join("worktrees");
    std::fs::create_dir_all(&ws_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&worktree_root).unwrap();

    let state = AppState::in_memory_with_options(
        studio_video_bridge::VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        },
        os_app::AppOptions {
            data_dir: Some(data_dir),
            worktree_root: Some(worktree_root),
            transport: Some(std::sync::Arc::new(IpcMockTransport)),
            render_runner: Some(std::sync::Arc::new(IpcBlockingRenderRunner)),
            ..Default::default()
        },
    )
    .unwrap();
    let ipc = Ipc::new(state.clone());

    // Error wire shape check (`{"code": "invalid_argument", "message": ...}`).
    let bad_ep = ipc
        .call(
            "upsert_pool_endpoint",
            json!({
                "request": {
                    "id": "",
                    "pool_id": "api",
                    "endpoint_kind": {
                        "kind": "llm_api",
                        "protocol": "openai_completions",
                        "base_url": "https://api.example.invalid/v1"
                    },
                    "credential_ref": "cred_bad",
                    "models": ["gpt-5"],
                    "secret": null
                }
            }),
        )
        .unwrap_err();
    assert_eq!(bad_ep["code"], "invalid_argument");

    // `UpsertPoolEndpointRequest.secret` accepted over IPC and never echoed back.
    let ep = ipc
        .call(
            "upsert_pool_endpoint",
            json!({
                "request": {
                    "id": "ep_secret_ipc",
                    "pool_id": "api",
                    "endpoint_kind": {
                        "kind": "llm_api",
                        "protocol": "openai_completions",
                        "base_url": "https://api.example.invalid/v1"
                    },
                    "credential_ref": "cred_ipc_secret",
                    "models": ["gpt-5"],
                    "weight": 100,
                    "max_concurrency": 1,
                    "enabled": true,
                    "secret": "sk-ipc-secret-42"
                }
            }),
        )
        .unwrap();
    assert_eq!(ep["id"], "ep_secret_ipc");
    assert!(ep.get("secret").is_none());

    let ws = ipc
        .call(
            "register_workspace",
            json!({
                "studioId": "video",
                "rootPath": ws_root.to_str().unwrap(),
                "displayName": "Parity WS"
            }),
        )
        .unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();

    let thr = ipc
        .call(
            "create_thread",
            json!({
                "spec": {
                    "workspace_id": ws_id,
                    "studio_id": "video",
                    "role_id": "director",
                    "title": "Parity Thread",
                    "track": {
                        "track": "native",
                        "pool_id": "api",
                        "model": "gpt-5",
                        "reasoning_effort": null
                    },
                    "parent_thread_id": null
                }
            }),
        )
        .unwrap();
    let tid = thr["thread_id"].as_str().unwrap().to_owned();

    let turn = ipc
        .call(
            "send_turn",
            json!({
                "threadId": tid,
                "input": { "text": "hello ipc", "image_paths": [], "focus_json": null }
            }),
        )
        .unwrap();
    let user_node_id = turn["user_node_id"].as_str().unwrap().to_owned();
    assert_eq!(turn["turn_seq"], 1);

    let forked = ipc
        .call(
            "fork_thread",
            json!({
                "threadId": tid,
                "fromNodeId": user_node_id,
                "title": "Forked IPC"
            }),
        )
        .unwrap();
    assert_ne!(forked["thread_id"], tid);

    let tool_res = ipc
        .call(
            "studio_call_tool",
            json!({
                "studioId": "video",
                "ctx": {
                    "studio_id": "video",
                    "workspace_id": ws_id,
                    "root_path": ws_root.to_str().unwrap(),
                    "thread_id": tid,
                    "role_id": "director",
                    "focus_json": null
                },
                "call": {
                    "call_id": "call_ipc_1",
                    "name": "vw_drivers_list",
                    "arguments": {}
                }
            }),
        )
        .unwrap();
    assert_eq!(tool_res["ok"], true);

    // Enqueue a render job via `studio_call_tool` (`vw_export_render`) and cancel it via `cancel_queued_render`.
    let export_res = ipc
        .call(
            "studio_call_tool",
            json!({
                "studioId": "video",
                "ctx": {
                    "studio_id": "video",
                    "workspace_id": ws_id,
                    "root_path": ws_root.to_str().unwrap(),
                    "thread_id": tid,
                    "role_id": "director",
                    "focus_json": null
                },
                "call": {
                    "call_id": "call_ipc_export",
                    "name": "vw_export_render",
                    "arguments": {
                        "job_id": "job_ipc_cancel",
                        "deliverable_id": "deliv_ipc",
                        "output_rel_path": "exports/ipc_cancel.mp4",
                        "wait": false
                    }
                }
            }),
        )
        .unwrap();
    assert_eq!(export_res["ok"], true);
    let remaining = ipc
        .call("cancel_queued_render", json!({ "id": "job_ipc_cancel" }))
        .unwrap();
    assert_eq!(remaining.as_array().unwrap().len(), 1);
    assert_eq!(remaining[0]["id"], "job_ipc_cancel");
    assert_eq!(remaining[0]["state"], "cancelled");
    assert_eq!(
        ipc.call("cancel_queued_render", json!({ "id": "missing-job" }))
            .unwrap_err()["code"],
        "not_found"
    );

    let _ = std::fs::remove_dir_all(&root);
}
