use super::*;
use serde_json::json;

#[test]
fn payload_types_roundtrip_against_the_typescript_shapes() {
    let spec = RenderJobSpec {
        protocol_version: RENDER_PROTOCOL_VERSION,
        job_id: Some("ren_1".into()),
        workspace_id: "ws".into(),
        root_path: "D:/proj".into(),
        composition_id: Some("Main".into()),
        output_rel_path: "out/final.mp4".into(),
        width: Some(640),
        height: Some(360),
        fps: Some(23.976),
        format: Some("mp4".into()),
        codec: Some("h265".into()),
        deliverable_id: Some("del_1".into()),
        staging_output_path: Some("D:/data/render-staging/ren_1.mp4.tmp".into()),
    };
    let value = serde_json::to_value(&spec).expect("to_value");
    assert_eq!(value["output_rel_path"], "out/final.mp4");
    assert_eq!(value["protocol_version"], json!(RENDER_PROTOCOL_VERSION));
    assert_eq!(
        serde_json::from_value::<RenderJobSpec>(value).unwrap(),
        spec
    );

    let stats = RenderQueueStats {
        limit: 2,
        active: 1,
        queued: 3,
        completed: 4,
        failed: 0,
        peak_active: 2,
    };
    let round: RenderQueueStats =
        serde_json::from_value(serde_json::to_value(stats).unwrap()).unwrap();
    assert_eq!(round, stats);

    let record = RenderJobRecord {
        job_id: "ren_1".into(),
        workspace_id: "ws".into(),
        root_path: "D:/proj".into(),
        composition_id: "Main".into(),
        output_rel_path: "out/final.mp4".into(),
        deliverable_id: None,
        status: RenderJobStatus::Running,
        created_at_ms: 1,
        started_at_ms: Some(2),
        finished_at_ms: None,
        error: None,
        output_path: None,
    };
    let json = serde_json::to_value(&record).unwrap();
    assert_eq!(json["status"], "running");
    assert!(json.get("deliverable_id").is_none());
    assert_eq!(
        serde_json::from_value::<RenderJobRecord>(json).unwrap(),
        record
    );
}

#[test]
fn scan_summary_and_render_status_envelope_roundtrip() {
    let raw = r#"{
            "root_path": "D:/p",
            "has_canvas": true,
            "total_files": 2,
            "truncated": false,
            "by_extension": { ".json": 1, ".mp4": 1 },
            "sample_files": ["canvas.json", "footage/clip.mp4"],
            "state_hash": "0123456789abcdef"
        }"#;
    let scan: WorkspaceScanSummary = serde_json::from_str(raw).expect("decode scan");
    assert!(scan.has_canvas);
    assert_eq!(scan.total_files, 2);
    assert_eq!(scan.state_hash.len(), 16);

    let envelope = RenderStatusEnvelope {
        job: None,
        jobs: Some(vec![]),
        stats: RenderQueueStats {
            limit: 2,
            active: 0,
            queued: 0,
            completed: 1,
            failed: 0,
            peak_active: 1,
        },
    };
    assert_eq!(
        serde_json::from_value::<RenderStatusEnvelope>(serde_json::to_value(&envelope).unwrap())
            .unwrap(),
        envelope
    );
}

#[test]
fn worker_health_decodes_with_optional_fields() {
    let raw = r#"{
            "ok": true,
            "worker": "@meridian/video-node",
            "version": "0.1.0",
            "node": "v24.0.0",
            "driver_ids": ["custom", "ark"],
            "render": { "limit": 2, "active": 0, "queued": 0, "completed": 0, "failed": 0, "peak_active": 0 }
        }"#;
    let health: WorkerHealth = serde_json::from_str(raw).expect("decode health");
    assert!(health.ok);
    assert_eq!(health.driver_ids.len(), 2);
    assert_eq!(health.render.unwrap().limit, 2);

    let minimal: WorkerHealth =
        serde_json::from_str(r#"{"ok":true,"worker":"w","version":"1"}"#).expect("minimal");
    assert!(minimal.node.is_none());
    assert!(minimal.render.is_none());
    assert!(minimal.driver_ids.is_empty());
}
