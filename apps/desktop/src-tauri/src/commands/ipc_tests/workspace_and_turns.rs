use super::*;

#[test]
fn ipc_register_workspace_list_thread_nodes_switch_branch_and_turn_control() {
    let ws_root =
        std::env::temp_dir().join(format!("meridian-ipc-b1-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&ws_root).unwrap();

    let state = AppState::in_memory().unwrap();
    let ipc = Ipc::new(state.clone());

    let ws = ipc
        .call(
            "register_workspace",
            json!({
                "studioId": "code",
                "rootPath": ws_root.to_str().unwrap(),
                "displayName": "IPC Repo"
            }),
        )
        .unwrap();
    assert_eq!(ws["studio_id"], "code");
    assert_eq!(ws["display_name"], "IPC Repo");
    let ws_id = ws["id"].as_str().unwrap().to_owned();

    // Re-registering the same root under the same studio reuses the existing workspace ID.
    let ws_again = ipc
        .call(
            "register_workspace",
            json!({
                "studioId": "code",
                "rootPath": ws_root.to_str().unwrap()
            }),
        )
        .unwrap();
    assert_eq!(ws_again["id"], ws_id);

    let thr = ipc
        .call(
            "create_thread",
            json!({
                "spec": {
                    "workspace_id": ws_id,
                    "studio_id": "code",
                    "role_id": "rust_architect",
                    "title": "IPC Tree",
                    "track": {
                        "track": "native",
                        "pool_id": "pool_api_sticky",
                        "model": "gpt-5.4",
                        "reasoning_effort": null
                    },
                    "parent_thread_id": null
                }
            }),
        )
        .unwrap();
    let tid = thr["thread_id"].as_str().unwrap().to_owned();

    state
        .app
        .db()
        .insert_thread_node(&os_db::ThreadNode {
            id: "n1".into(),
            thread_id: tid.clone(),
            parent_node_id: None,
            turn_seq: 1,
            kind: "message".into(),
            payload_json: json!({"role":"user","text":"root"}).to_string(),
            created_at_ms: 10,
        })
        .unwrap();
    state
        .app
        .db()
        .insert_thread_node(&os_db::ThreadNode {
            id: "n2".into(),
            thread_id: tid.clone(),
            parent_node_id: Some("n1".into()),
            turn_seq: 1,
            kind: "message".into(),
            payload_json: json!({"role":"assistant","text":"branch-2"}).to_string(),
            created_at_ms: 20,
        })
        .unwrap();

    let history = ipc
        .call("list_thread_nodes", json!({ "threadId": tid }))
        .unwrap();
    assert_eq!(history["thread"]["active_leaf_id"], "n2");
    assert_eq!(history["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(history["branch_leaves"], json!(["n2"]));

    let switched = ipc
        .call(
            "switch_branch",
            json!({ "threadId": tid, "leafNodeId": "n1" }),
        )
        .unwrap();
    assert_eq!(switched["active_leaf_id"], "n1");

    // Idle thread steer fails cleanly, cancel succeeds as a safe no-op.
    assert_eq!(
        ipc.call(
            "steer_turn",
            json!({ "threadId": tid, "message": { "source": "ui", "text": "ping" } })
        )
        .unwrap_err()["code"],
        "runtime"
    );
    ipc.call("cancel_turn", json!({ "threadId": tid })).unwrap();

    let _ = std::fs::remove_dir_all(&ws_root);
}
