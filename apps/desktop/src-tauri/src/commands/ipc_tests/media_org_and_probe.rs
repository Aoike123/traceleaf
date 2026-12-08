use super::*;

#[tokio::test]
async fn ipc_54_through_69_org_combo_hub_track_and_media_jobs_roundtrip() {
    let state = AppState::in_memory().unwrap();
    let ipc = Ipc::new(state.clone());

    let boot = ipc.call("get_bootstrap_state", json!({})).unwrap();
    assert!(!boot["departments"].as_array().unwrap().is_empty());
    assert!(!boot["employees"].as_array().unwrap().is_empty());
    assert!(!boot["combo_hubs"].as_array().unwrap().is_empty());

    let dept = ipc
        .call(
            "upsert_department",
            json!({ "request": { "name": "IPC Dept", "description": "test" } }),
        )
        .unwrap();
    let dept_id = dept["id"].as_str().unwrap().to_string();

    let hub = ipc
        .call(
            "upsert_combo_hub",
            json!({
                "request": {
                    "name": "IPC Custom Hub",
                    "description": "adaptive hub",
                    "primary_track": {
                        "track": "adaptive",
                        "pool_chain": ["api"],
                        "model": "gpt-5.4"
                    },
                    "param_priority": "role"
                }
            }),
        )
        .unwrap();
    let hub_id = hub["id"].as_str().unwrap().to_string();

    let emp = ipc
        .call(
            "upsert_employee",
            json!({
                "request": {
                    "department_id": dept_id,
                    "name": "IPC Bot",
                    "role_id": "ipc_custom_role",
                    "combo_hub_id": hub_id,
                    "view_kind": "code"
                }
            }),
        )
        .unwrap();
    let emp_id = emp["id"].as_str().unwrap().to_string();

    let linked = ipc
        .call(
            "link_method_combo_hub",
            json!({
                "methodId": VIDEO,
                "comboHubId": hub_id,
                "isRecommended": true,
                "sortOrder": 1
            }),
        )
        .unwrap();
    assert!(
        linked
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["method_id"] == VIDEO && b["combo_hub_id"] == hub_id)
    );

    let updated_emp = ipc
        .call(
            "set_employee_method_hub",
            json!({
                "employeeId": emp_id,
                "methodId": VIDEO,
                "comboHubId": hub_id
            }),
        )
        .unwrap();
    assert_eq!(updated_emp["method_id"], VIDEO);

    let root = std::env::temp_dir().join(format!("meridian-ipc-54-69-{}", uuid::Uuid::new_v4()));
    let ws_root = root.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let ws_id = ipc
        .call(
            "register_workspace",
            json!({ "studioId": "code", "rootPath": ws_root.to_str().unwrap() }),
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let tid = ipc
        .call(
            "create_thread",
            json!({
                "spec": {
                    "workspace_id": ws_id,
                    "studio_id": "code",
                    "role_id": "ipc_custom_role",
                    "employee_id": emp_id,
                    "title": "Hot switch",
                    "track": {
                        "track": "native",
                        "pool_id": "api",
                        "model": "gpt-5.4"
                    }
                }
            }),
        )
        .unwrap()["thread_id"]
        .as_str()
        .unwrap()
        .to_string();

    let switched = ipc
        .call(
            "switch_thread_combo_hub",
            json!({
                "threadId": tid,
                "comboHubId": hub_id,
                "persistForEmployeeId": emp_id,
                "usagePriority": { "mode": "pinned", "pool_id": "api" },
                "pinnedPoolId": "api"
            }),
        )
        .unwrap();
    assert_eq!(switched["combo_hub_id"], hub_id);
    // Pinned("api") strictly dominates hub.primary_track ("adaptive").
    assert_eq!(switched["track"]["track"], "native");
    assert_eq!(switched["track"]["pool_id"], "api");

    // Switching explicitly to Matrix resolves the hub's adaptive primary_track.
    let switched_matrix = ipc
        .call(
            "switch_thread_combo_hub",
            json!({
                "threadId": tid,
                "comboHubId": hub_id,
                "persistForEmployeeId": emp_id,
                "usagePriority": { "mode": "matrix" }
            }),
        )
        .unwrap();
    assert_eq!(switched_matrix["track"]["track"], "adaptive");

    let switched_track = ipc
        .call(
            "switch_track",
            json!({
                "threadId": tid,
                "track": { "track": "native", "pool_id": "api", "model": "gpt-5.4" }
            }),
        )
        .unwrap();
    assert_eq!(switched_track["track"]["track"], "native");

    // Verify CreateThreadSpec override fields and switch_track unpinPool IPC handling.
    let overridden_tid = ipc
        .call(
            "create_thread",
            json!({
                "spec": {
                    "workspace_id": ws_id,
                    "studio_id": "code",
                    "role_id": "ipc_custom_role",
                    "title": "Pinned IPC override",
                    "track": {
                        "track": "native",
                        "pool_id": "api",
                        "model": "gpt-5.4"
                    },
                    "combo_hub_id": hub_id,
                    "usage_priority": { "mode": "pinned", "pool_id": "api" },
                    "usage_priority_explicit": true,
                    "pinned_pool_id": "api"
                }
            }),
        )
        .unwrap()["thread_id"]
        .as_str()
        .unwrap()
        .to_string();

    let conflict_err = ipc
        .call(
            "switch_track",
            json!({
                "threadId": overridden_tid,
                "track": {
                    "track": "adaptive",
                    "pool_chain": ["backup"],
                    "model": "gpt-5.4"
                }
            }),
        )
        .unwrap_err();
    assert_eq!(conflict_err["code"], "conflict");

    let unpinned_track = ipc
        .call(
            "switch_track",
            json!({
                "threadId": overridden_tid,
                "track": {
                    "track": "adaptive",
                    "pool_chain": ["backup"],
                    "model": "gpt-5.4"
                },
                "unpinPool": true
            }),
        )
        .unwrap();
    assert_eq!(unpinned_track["track"]["track"], "adaptive");
    assert!(unpinned_track["pinned_pool_id"].is_null());

    let jobs = ipc
        .call(
            "list_recent_media_jobs",
            json!({ "workspaceId": ws_id, "limit": 10 }),
        )
        .unwrap();
    assert!(jobs.as_array().unwrap().is_empty());

    let builtin_hub_id = boot["combo_hubs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["is_builtin"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        ipc.call("delete_combo_hub", json!({ "id": builtin_hub_id }))
            .unwrap_err()["code"],
        "invalid_argument"
    );

    ipc.call("delete_combo_hub", json!({ "id": hub_id }))
        .unwrap();
    ipc.call("delete_employee", json!({ "id": emp_id }))
        .unwrap();
    ipc.call("delete_department", json!({ "id": dept_id }))
        .unwrap();

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ipc_probe_delete_pool_endpoint_and_org_list_commands_complete_69_command_coverage() {
    use std::io::{Read, Write};

    let base =
        std::env::temp_dir().join(format!("meridian-ipc-69-{}", uuid::Uuid::new_v4().simple()));
    let data_dir = base.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let fail_401 = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fail_401_srv = fail_401.clone();
    let stop_srv = stop.clone();
    let server = std::thread::spawn(move || {
        while !stop_srv.load(std::sync::atomic::Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_srv.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let (status, reason, body) = if fail_401_srv.load(std::sync::atomic::Ordering::SeqCst) {
                (
                    401,
                    "Unauthorized",
                    r#"{"error":"bad key sk-ipc-probe-secret-777"}"#.to_string(),
                )
            } else {
                (200, "OK", r#"{"data":[{"id":"gpt-5.4"}]}"#.to_string())
            };
            let resp = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let state = AppState::open_at_with_options(
        data_dir.join("meridian.db"),
        data_dir.clone(),
        os_app::AppOptions {
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();
    let ipc = Ipc::new(state.clone());

    ipc.call(
        "upsert_pool_endpoint",
        json!({
            "request": {
                "id": "ep_ipc_probe",
                "pool_id": "pool_ipc_probe",
                "endpoint_kind": {
                    "kind": "llm_api",
                    "protocol": "openai_completions",
                    "base_url": format!("http://127.0.0.1:{port}/v1")
                },
                "credential_ref": "cred_ipc_probe",
                "models": [],
                "weight": 100,
                "max_concurrency": 2,
                "enabled": true,
                "secret": "sk-ipc-probe-secret-777"
            }
        }),
    )
    .unwrap();

    let probe_ok = ipc
        .call(
            "probe_pool_endpoint",
            json!({ "endpointId": "ep_ipc_probe" }),
        )
        .unwrap();
    assert_eq!(probe_ok["ok"], true);
    assert_eq!(probe_ok["status"], "ok");
    assert_eq!(probe_ok["detected_models"], json!(["gpt-5.4"]));

    fail_401.store(true, std::sync::atomic::Ordering::SeqCst);
    let probe_401 = ipc
        .call(
            "probe_pool_endpoint",
            json!({ "endpointId": "ep_ipc_probe" }),
        )
        .unwrap();
    assert_eq!(probe_401["ok"], false);
    assert_eq!(probe_401["status"], "auth_error");
    assert!(
        !probe_401["message"]
            .as_str()
            .unwrap()
            .contains("sk-ipc-probe-secret-777")
    );

    // Seed route, hub, department, and employee referencing `pool_ipc_probe`
    ipc.call(
        "set_role_route",
        json!({
            "route": {
                "role_id": "writer",
                "studio_id": "video",
                "primary_pool_id": "pool_ipc_probe",
                "fallback_pool_ids": []
            }
        }),
    )
    .unwrap();
    let dept = ipc
        .call(
            "upsert_department",
            json!({ "request": { "name": "Probe Dept", "description": "" } }),
        )
        .unwrap();
    let dept_id = dept["id"].as_str().unwrap().to_string();
    let hub = ipc
        .call(
            "upsert_combo_hub",
            json!({
                "request": {
                    "name": "Probe Hub",
                    "description": "",
                    "primary_track": {
                        "track": "native",
                        "pool_id": "pool_ipc_probe",
                        "model": "gpt-5.4"
                    },
                    "step_assignments": [{
                        "role_id": "writer",
                        "label": "Writer",
                        "primary_pool_id": "pool_ipc_probe",
                        "fallback_pool_ids": []
                    }]
                }
            }),
        )
        .unwrap();
    let hub_id = hub["id"].as_str().unwrap().to_string();
    let emp = ipc
        .call(
            "upsert_employee",
            json!({
                "request": {
                    "department_id": dept_id,
                    "name": "Probe Bot",
                    "role_id": "ipc_probe_role",
                    "combo_hub_id": hub_id,
                    "model_hub": {
                        "primary_track": {
                            "track": "native",
                            "pool_id": "pool_ipc_probe",
                            "model": "gpt-5.4"
                        },
                        "step_assignments": [],
                        "param_priority": "role",
                        "usage_priority": { "mode": "pinned", "pool_id": "pool_ipc_probe" }
                    },
                    "view_kind": "video"
                }
            }),
        )
        .unwrap();
    let emp_id = emp["id"].as_str().unwrap().to_string();

    assert!(
        ipc.call("list_departments", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == dept_id)
    );
    assert!(
        ipc.call("list_employees", json!({ "departmentId": dept_id }))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == emp_id)
    );
    assert!(
        ipc.call("list_combo_hubs", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["id"] == hub_id)
    );

    // Delete endpoint and verify orphan cleanup across role_routes, combo_hubs, and employees
    ipc.call("delete_pool_endpoint", json!({ "id": "ep_ipc_probe" }))
        .unwrap();

    assert!(
        !ipc.call("list_role_routes", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["role_id"] == "writer" && r["studio_id"] == "video")
    );
    let cleaned_hub = ipc
        .call("list_combo_hubs", json!({}))
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == hub_id)
        .unwrap()
        .clone();
    assert!(cleaned_hub["primary_track"].is_null());
    assert!(
        cleaned_hub["step_assignments"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let cleaned_emp = ipc
        .call("list_employees", json!({ "departmentId": dept_id }))
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == emp_id)
        .unwrap()
        .clone();
    assert!(cleaned_emp["model_hub"]["primary_track"].is_null());
    assert_eq!(cleaned_emp["model_hub"]["usage_priority"]["mode"], "matrix");

    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = std::net::TcpStream::connect(("127.0.0.1", port));
    let _ = server.join();
    let _ = tauri::async_runtime::block_on(state.app.shutdown());
    let _ = std::fs::remove_dir_all(&base);
}
