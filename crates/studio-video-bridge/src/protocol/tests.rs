use super::*;
use serde_json::json;

#[test]
fn constants_match_the_typescript_protocol() {
    assert_eq!(JSONRPC_VERSION, "2.0");
    assert_eq!(RPC_ERR_PARSE, -32700);
    assert_eq!(RPC_ERR_INVALID_REQUEST, -32600);
    assert_eq!(RPC_ERR_METHOD_NOT_FOUND, -32601);
    assert_eq!(RPC_ERR_INVALID_PARAMS, -32602);
    assert_eq!(RPC_ERR_INTERNAL, -32603);
}

#[test]
fn request_roundtrip_preserves_id_method_and_params() {
    let request = JsonRpcRequest::new(
        JsonRpcId::Number(7),
        METHOD_SCAN_WORKSPACE,
        json!({ "root_path": "D:/proj", "deep": { "a": 1 } }),
    );
    let line = encode_line(&request).expect("encode");
    assert!(line.ends_with('\n'));
    assert_eq!(line.matches('\n').count(), 1, "NDJSON must be single-line");

    let decoded = decode_request_line(&line).expect("decode");
    assert_eq!(decoded.jsonrpc, JSONRPC_VERSION);
    assert_eq!(decoded.id, Some(JsonRpcId::Number(7)));
    assert_eq!(decoded.method, METHOD_SCAN_WORKSPACE);
    assert_eq!(decoded.params.as_ref().unwrap()["root_path"], "D:/proj");
}

#[test]
fn string_and_null_ids_roundtrip() {
    for id in [JsonRpcId::Text("abc".into()), JsonRpcId::Null] {
        let request = JsonRpcRequest::new(id.clone(), METHOD_PING, json!({}));
        let line = encode_line(&request).expect("encode");
        let decoded = decode_request_line(&line).expect("decode");
        assert_eq!(decoded.id, Some(id));
    }
}

#[test]
fn notifications_omit_the_id_field() {
    let request = JsonRpcRequest::notification(METHOD_PING, json!({}));
    let line = encode_line(&request).expect("encode");
    assert!(!line.contains("\"id\""));
    let decoded = decode_request_line(&line).expect("decode");
    assert_eq!(decoded.id, None);
}

#[test]
fn invalid_envelopes_are_rejected_like_the_worker() {
    assert_eq!(
        decode_request_line("{not json").unwrap_err().code(),
        RPC_ERR_PARSE
    );
    assert_eq!(
        decode_request_line("   ").unwrap_err().code(),
        RPC_ERR_PARSE
    );
    assert_eq!(
        decode_request_line("[1,2]").unwrap_err().code(),
        RPC_ERR_INVALID_REQUEST
    );
    assert_eq!(
        decode_request_line(r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#)
            .unwrap_err()
            .code(),
        RPC_ERR_INVALID_REQUEST
    );
    assert_eq!(
        decode_request_line(r#"{"jsonrpc":"2.0","id":1}"#)
            .unwrap_err()
            .code(),
        RPC_ERR_INVALID_REQUEST
    );
    assert_eq!(
        decode_request_line(r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":[1]}"#)
            .unwrap_err()
            .code(),
        RPC_ERR_INVALID_PARAMS
    );
}

#[test]
fn success_response_roundtrip() {
    let response = JsonRpcResponse::success(
        JsonRpcId::Number(1),
        json!({ "ok": true, "worker": "@meridian/video-node" }),
    );
    let line = encode_response_line(&response).expect("encode");
    let decoded = decode_response_line(&line).expect("decode");
    assert!(decoded.is_success());
    assert_eq!(decoded.id(), &JsonRpcId::Number(1));
    assert_eq!(decoded.result().unwrap()["ok"], json!(true));
    assert!(decoded.error().is_none());
}

#[test]
fn failure_response_roundtrip_with_data() {
    let response = JsonRpcResponse::failure(
        JsonRpcId::Null,
        JsonRpcErrorObject::new(RPC_ERR_METHOD_NOT_FOUND, "method not found: nope")
            .with_data(json!({ "method": "nope" })),
    );
    let line = encode_response_line(&response).expect("encode");
    let decoded = decode_response_line(&line).expect("decode");
    let error = decoded.error().expect("error");
    assert_eq!(error.code, RPC_ERR_METHOD_NOT_FOUND);
    assert_eq!(error.message, "method not found: nope");
    assert_eq!(error.data.as_ref().unwrap()["method"], "nope");
    assert!(decoded.result().is_none());
}

#[test]
fn malformed_responses_are_rejected() {
    assert!(decode_response_line("{}").is_err());
    assert!(decode_response_line(r#"{"jsonrpc":"2.0","id":1}"#).is_err());
    assert!(decode_response_line(r#"{"jsonrpc":"1.0","id":1,"result":{}}"#).is_err());
    assert!(decode_response_line("nope").is_err());
}

#[test]
fn alias_methods_map_to_canonical_worker_methods() {
    assert_eq!(canonical_method(METHOD_PING), METHOD_WORKER_HEALTH);
    assert_eq!(
        canonical_method(METHOD_SCAN_WORKSPACE),
        METHOD_STUDIO_CALL_TOOL
    );
    assert_eq!(canonical_method(METHOD_LIST_DRIVERS), METHOD_DRIVERS_LIST);
    assert_eq!(canonical_method(METHOD_QUEUE_STATUS), METHOD_RENDER_STATUS);
    assert_eq!(canonical_method(METHOD_NODE_READ), METHOD_STUDIO_CALL_TOOL);
    assert_eq!(canonical_method(METHOD_NODE_WRITE), METHOD_STUDIO_CALL_TOOL);
    assert_eq!(
        canonical_method(METHOD_VOICE_UPDATE),
        METHOD_STUDIO_CALL_TOOL
    );
    assert_eq!(
        canonical_method(METHOD_RENDER_EXPORT),
        METHOD_RENDER_ENQUEUE
    );
    assert_eq!(
        canonical_method(METHOD_DRIVERS_DESCRIBE),
        METHOD_DRIVERS_DESCRIBE
    );
}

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
fn driver_field_uses_the_typescript_type_key() {
    let field = DriverField {
        key: "prompt".into(),
        label: "Prompt".into(),
        field_type: Some("string".into()),
        optional: Some(false),
    };
    let json = serde_json::to_value(&field).unwrap();
    assert_eq!(json["type"], "string");
    assert_eq!(serde_json::from_value::<DriverField>(json).unwrap(), field);
}

#[test]
fn node_and_voice_payloads_roundtrip() {
    let read = NodeReadParams {
        root_path: "D:/p".into(),
        node_id: "n1".into(),
    };
    assert_eq!(
        serde_json::from_value::<NodeReadParams>(serde_json::to_value(&read).unwrap()).unwrap(),
        read
    );

    let write = NodeWriteParams {
        root_path: "D:/p".into(),
        node_id: "n1".into(),
        node: json!({ "kind": "generation" }),
        expected_state_hash: Some("abc123".into()),
    };
    assert_eq!(
        serde_json::from_value::<NodeWriteParams>(serde_json::to_value(&write).unwrap()).unwrap(),
        write
    );

    let voice = VoiceUpdateParams {
        root_path: "D:/p".into(),
        node_id: "n2".into(),
        voice: "v1".into(),
        path: Some("audio/v1.wav".into()),
        settings: json!({ "speed": 1.1 }),
    };
    assert_eq!(
        serde_json::from_value::<VoiceUpdateParams>(serde_json::to_value(&voice).unwrap()).unwrap(),
        voice
    );
}

#[test]
fn multiline_payloads_stay_on_one_ndjson_frame() {
    let response = JsonRpcResponse::success(
        JsonRpcId::Number(2),
        json!({ "text": "line1\nline2\r\nline3" }),
    );
    let line = encode_response_line(&response).expect("encode");
    assert_eq!(line.matches('\n').count(), 1);
    let decoded = decode_response_line(&line).expect("decode");
    assert_eq!(decoded.result().unwrap()["text"], "line1\nline2\r\nline3");
}

#[test]
fn studio_params_builders_match_the_worker_contract() {
    let ctx = WorkerSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws".into(),
        root_path: "D:/p".into(),
        thread_id: "t".into(),
        role_id: "director".into(),
        focus_json: None,
    };
    let call = WorkerToolCall {
        call_id: "c1".into(),
        name: "vw_workspace_scan".into(),
        arguments: json!({}),
    };
    let params = JsonRpcRequest::studio_call_tool_params(&ctx, &call);
    assert_eq!(params["ctx"]["root_path"], "D:/p");
    assert_eq!(params["call"]["name"], "vw_workspace_scan");

    assert_eq!(
        JsonRpcRequest::studio_render_context_params(&ctx)["ctx"]["studio_id"],
        "video"
    );
    assert_eq!(
        JsonRpcRequest::studio_verify_edits_params(&ctx, &["a.json".into()])["targets"][0],
        "a.json"
    );
    assert_eq!(
        JsonRpcRequest::studio_resolve_lease_keys_params("vw_node_write", &json!({ "node": "n1" }))
            ["args"]["node"],
        "n1"
    );
}

#[test]
fn worker_manifest_decodes_with_the_chinese_cost_label() {
    let raw = r#"{"id":"video","label":"Video Studio","icon":"film","concurrency_mode":"resource_lease","cost_unit_label":"成片导出"}"#;
    let manifest: WorkerManifest = serde_json::from_str(raw).expect("decode");
    assert_eq!(manifest.id, "video");
    assert_eq!(manifest.concurrency_mode, "resource_lease");
    assert_eq!(manifest.cost_unit_label, "成片导出");
}

#[test]
fn studio_surface_types_roundtrip() {
    let ctx = WorkerSessionCtx {
        studio_id: "video".into(),
        workspace_id: "ws".into(),
        root_path: "D:/p".into(),
        thread_id: "t".into(),
        role_id: "director".into(),
        focus_json: Some(json!({ "node": "n1" })),
    };
    assert_eq!(
        serde_json::from_value::<WorkerSessionCtx>(serde_json::to_value(&ctx).unwrap()).unwrap(),
        ctx
    );

    let tool = WorkerToolDef {
        name: "vw_workspace_scan".into(),
        description: "scan".into(),
        parameters_schema: json!({ "type": "object", "properties": {} }),
        is_write: false,
        is_concurrency_safe: true,
    };
    assert_eq!(
        serde_json::from_value::<WorkerToolDef>(serde_json::to_value(&tool).unwrap()).unwrap(),
        tool
    );

    let call = WorkerToolCall {
        call_id: "c1".into(),
        name: "vw_workspace_scan".into(),
        arguments: json!({}),
    };
    assert_eq!(
        serde_json::from_value::<WorkerToolCall>(serde_json::to_value(&call).unwrap()).unwrap(),
        call
    );

    let result = WorkerToolResult {
        ok: true,
        content: vec![json!({ "scan": { "total_files": 2 } })],
        wrote_targets: vec![],
    };
    assert_eq!(
        serde_json::from_value::<WorkerToolResult>(serde_json::to_value(&result).unwrap()).unwrap(),
        result
    );

    let block = WorkerContextBlock {
        guide: "g".into(),
        state: "s".into(),
        state_hash: "h".into(),
    };
    assert_eq!(
        serde_json::from_value::<WorkerContextBlock>(serde_json::to_value(&block).unwrap())
            .unwrap(),
        block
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
