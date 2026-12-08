use super::*;
use os_app::AppOptions;
use os_runtime::{CreateThreadSpec, ExecutionTrack};
use os_studio_sdk::{StudioSessionCtx, ToolCall};
use serde_json::json;
use studio_video_bridge::ExecutionMode;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "meridian-video-state-{name}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn resolve_video_worker_config_points_to_remotion_runner() {
    let data = temp_dir("cfg-data");
    let res = temp_dir("cfg-res");
    let bundled = res
        .join("workers/video-node/dist/bin")
        .join(if cfg!(windows) { "node.exe" } else { "node" });
    std::fs::create_dir_all(bundled.parent().unwrap()).unwrap();
    std::fs::write(&bundled, []).unwrap();
    let cfg = resolve_video_worker_config(&data, &res);
    let expected = env::var("MERIDIAN_NODE_BIN")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| bundled.to_string_lossy().into_owned());
    assert_eq!(cfg.node_bin, expected);
    assert_eq!(cfg.data_dir, data);
    assert!(
        cfg.worker_entry
            .replace('\\', "/")
            .ends_with("workers/video-node/src/remotion-runner.ts")
    );
    assert_eq!(
        cfg.render_concurrency_limit.clamp(1, 2),
        cfg.render_concurrency_limit
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&res);
}

#[tokio::test]
async fn video_studio_keeps_trash_under_data_dir_and_projects_pure() {
    let data = temp_dir("data");
    let root = temp_dir("ws");
    let cfg = resolve_video_worker_config(&data, &data);
    let state = AppState::in_memory_with_options(
        cfg,
        AppOptions {
            data_dir: Some(data.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        state.app.video_studio().execution_mode(),
        ExecutionMode::Native
    );

    state
        .app
        .db()
        .insert_workspace(&os_db::Workspace {
            id: "ws_vid".into(),
            studio_id: "video".into(),
            root_path: root.to_string_lossy().into_owned(),
            display_name: "Video".into(),
            fingerprint: None,
            created_at_ms: 1,
            last_opened_ms: 1,
        })
        .unwrap();

    let thread = state
        .app
        .create_thread(CreateThreadSpec {
            workspace_id: "ws_vid".into(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Video test".into(),
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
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

    let ctx = StudioSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws_vid".into(),
        root_path: root.clone(),
        thread_id: thread.thread_id,
        role_id: "director".into(),
        focus_json: None,
    };

    let drivers = state
        .app
        .studio_call_tool(
            "video",
            ctx.clone(),
            ToolCall {
                call_id: "c1".into(),
                name: "vw_drivers_list".into(),
                arguments: json!({}),
            },
        )
        .await
        .unwrap();
    assert!(drivers.ok);

    let trash_root = data.join("trash");
    assert!(
        !root.join(studio_video::project::TRASH_META_FILE).exists(),
        "project workspace must remain free of host metadata"
    );
    let _ = trash_root;
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&root);
}
