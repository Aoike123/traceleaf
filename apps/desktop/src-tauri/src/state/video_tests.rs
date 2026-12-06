use super::*;
use crate::commands::{create_thread_impl, video_call_tool_impl};
use os_runtime::{CreateThreadSpec, ExecutionTrack};
use os_studio_sdk::{StudioPlugin, StudioSessionCtx, ToolCall};
use serde_json::json;
use std::fs;
use studio_video_bridge::ExecutionMode;

#[tokio::test]
async fn zero_node_app_state_serves_local_tools_through_the_desktop_command() {
    let base =
        std::env::temp_dir().join(format!("meridian-desktop-video-{}", uuid::Uuid::new_v4()));
    let root = base.join("project");
    let legacy = base.join("legacy");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(legacy.join("methods")).unwrap();
    fs::write(root.join("canvas.json"), r#"{"nodes":[],"edges":[]}"#).unwrap();
    fs::write(legacy.join("methods/opening.md"), "# Opening\nFirst scene.").unwrap();
    let state = AppState::build(
        OsDb::open_in_memory().unwrap(),
        ":memory:".into(),
        base.join(".meridian"),
        VideoWorkerConfig {
            node_bin: "__nonexistent_node_binary__".into(),
            ..resolve_video_worker_config(None).unwrap()
        },
    )
    .unwrap();
    state.db.with_conn(|conn| {
        conn.execute("INSERT INTO workspaces(id,studio_id,root_path,display_name,fingerprint,created_at_ms,last_opened_ms)
            VALUES('ws','video',?1,'Video','test',0,0)", [root.to_str().unwrap()])?;
        Ok(())
    }).unwrap();
    let thread = create_thread_impl(
        &state,
        CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Video".into(),
            parent_thread_id: None,
            track: ExecutionTrack::Native {
                pool_id: "pool_api_sticky".into(),
                model: "test".into(),
                reasoning_effort: None,
            },
        },
    )
    .await
    .unwrap();
    let ctx = StudioSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws".into(),
        root_path: root.clone(),
        thread_id: thread.thread_id,
        role_id: "director".into(),
        focus_json: None,
    };
    let bridge = &state.video_studio;
    assert_eq!(bridge.execution_mode(), ExecutionMode::Native);
    assert_eq!(
        bridge.list_drivers().await.unwrap(),
        json!(studio_video_drivers::list_driver_descriptors())
    );
    let scan = bridge.scan_workspace(&ctx).await.unwrap();
    assert!(scan.has_canvas);
    assert_eq!(
        bridge.render_context(&ctx).await.unwrap().state_hash,
        scan.state_hash
    );
    assert!(
        bridge
            .verify_edits(&ctx, &["notes.md".into()])
            .await
            .unwrap()
            .is_empty()
    );
    for (name, args) in [
        ("vw_drivers_list", json!({})),
        ("vw_canvas_read", json!({})),
        ("vw_workspace_scan", json!({})),
        (
            "vw_node_write",
            json!({"path":"notes.md","text":"First scene."}),
        ),
        ("vw_node_read", json!({"path":"notes.md"})),
        (
            "vw_voice_update",
            json!({"path":"narration.voice.json","patch":{"sentences":[{"id":"s","text":"Hello"}]}}),
        ),
        ("vw_legacy_scan", json!({"home_dir":legacy})),
        ("vw_scan_legacy_library", json!({"legacy_root_dir":legacy})),
        (
            "vw_import_legacy_item",
            json!({"legacy_root_dir":legacy,"rel_path":"methods/opening.md"}),
        ),
        (
            "vw_probe_qa_metrics",
            json!({"media_path":"notes.md","use_ffprobe":false}),
        ),
        ("vw_export_status", json!({})),
    ] {
        let r = video_call_tool_impl(
            &state,
            ctx.clone(),
            ToolCall {
                call_id: name.into(),
                name: name.into(),
                arguments: args,
            },
        )
        .await
        .unwrap();
        assert!(r.ok, "{name}: {:?}", r.content);
    }
    assert_eq!(bridge.render_gate.acquired_total(), 0);
    assert!(
        state
            .data_dir
            .join("imports/import-manifest.json")
            .is_file()
    );
    let trash = bridge.managed_trash(&ctx).unwrap();
    trash.soft_delete("notes.md", "human").unwrap();
    assert!(
        state
            .data_dir
            .join("workspaces/ws")
            .join(studio_video::project::TRASH_META_FILE)
            .is_file()
    );
    assert!(!root.join(".meridian").exists() && !root.join(".vw").exists());
    bridge.shutdown().await.unwrap();
    drop(state);
    fs::remove_dir_all(base).unwrap();
}
