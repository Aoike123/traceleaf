use super::*;
use studio_video::tools::hash::{sha1_hex, sha256_hex};

// JSON on the worker has just one numeric type (1920 and 1920.0 compare equal).
fn wire_numbers(v: &mut Value) {
    match v {
        Value::Number(n) if n.is_f64() && n.as_f64().unwrap().fract() == 0.0 => {
            *v = json!(n.as_f64().unwrap() as i64)
        }
        Value::Array(a) => a.iter_mut().for_each(wire_numbers),
        Value::Object(o) => o.values_mut().for_each(wire_numbers),
        _ => {}
    }
}

fn parity(mut native: Value, mut worker: Value, name: &str) {
    wire_numbers(&mut native);
    wire_numbers(&mut worker);
    assert_eq!(native, worker, "{name}");
}

#[tokio::test]
async fn catalog_workspace_canvas_slice_legacy_and_qa_match_golden_fixtures() {
    let f = Fixture::new();
    let (native, ctx) = (f.native(), f.ctx());

    let drivers = success(&native, &ctx, "vw_drivers_list", json!({})).await;
    let driver_ids: Vec<&str> = drivers["content"][0]["drivers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        driver_ids,
        vec![
            "custom",
            "openai-compatible",
            "openrouter",
            "fal",
            "replicate",
            "dashscope",
            "ark",
            "minimax"
        ]
    );

    let scan = success(&native, &ctx, "vw_workspace_scan", json!({})).await;
    assert_eq!(scan["content"][0]["scan"]["has_canvas"], true);
    assert_eq!(scan["content"][0]["scan"]["total_files"], 4);
    assert_eq!(scan["content"][0]["scan"]["truncated"], false);
    assert_eq!(
        scan["content"][0]["scan"]["state_hash"]
            .as_str()
            .unwrap()
            .len(),
        16
    );

    let canvas = success(&native, &ctx, "vw_canvas_read", json!({})).await;
    assert_eq!(canvas["content"][0]["snapshot"]["exists"], true);
    assert_eq!(
        canvas["content"][0]["snapshot"]["canvas"]["nodes"][0]["id"],
        "script"
    );

    let read = success(
        &native,
        &ctx,
        "vw_node_read",
        json!({"path":"intro.md","start":2,"end":2}),
    )
    .await;
    let intro_bytes = fs::read(ctx.root_path.join("intro.md")).unwrap();
    assert_eq!(read["content"][0]["path"], "intro.md");
    assert_eq!(read["content"][0]["text"], "Second line");
    assert_eq!(read["content"][0]["start"], 2);
    assert_eq!(read["content"][0]["end"], 2);
    assert_eq!(read["content"][0]["hash"], sha1_hex(&intro_bytes));

    let legacy = success(
        &native,
        &ctx,
        "vw_scan_legacy_library",
        json!({"legacy_root_dir":f.0.join("legacy")}),
    )
    .await;
    assert_eq!(legacy["content"][0]["duplicatesSkipped"], 1);
    assert_eq!(legacy["content"][0]["uniqueCount"], 2);
    assert_eq!(legacy["content"][0]["methods"].as_array().unwrap().len(), 1);
    assert_eq!(legacy["content"][0]["assets"].as_array().unwrap().len(), 1);
    assert_eq!(
        legacy["content"][0]["assets"][0]["strippedMetadataKeys"],
        json!(["asset.dsh_id"])
    );

    let mut qa = success(
        &native,
        &ctx,
        "vw_probe_qa_metrics",
        json!({"media_path":"preview.mp4","sidecar_path":"preview.qa.json","use_ffprobe":false}),
    )
    .await;
    wire_numbers(&mut qa);
    assert_eq!(qa["content"][0]["probeSource"], "sidecar");
    assert_eq!(qa["content"][0]["durationSec"], 2.5);
    assert_eq!(qa["content"][0]["width"], 1920);
    assert_eq!(qa["content"][0]["height"], 1080);
    assert_eq!(qa["content"][0]["fps"], 30);
    assert_eq!(qa["content"][0]["blackFrameRatio"], 0.125);
    assert_eq!(qa["content"][0]["resolutionOk"], true);
}

fn remove_write_time(result: &mut Value) {
    let mtime = result["content"][0]
        .as_object_mut()
        .unwrap()
        .remove("mtime")
        .unwrap();
    assert!(mtime.as_i64().unwrap() > 0);
}

#[tokio::test]
async fn node_write_matches_golden_bytes_hash_and_written_targets() {
    let f = Fixture::new();
    let (native, ctx) = (f.native(), f.ctx());
    let file = ctx.root_path.join("intro.md");
    let before = fs::read(&file).unwrap();
    let args = json!({"path":"intro.md", "expected_hash":sha1_hex(&before), "patch":[{"oldText":"Second line","newText":"第二行"}]});
    let mut a = success(&native, &ctx, "vw_node_write", args.clone()).await;
    let after = fs::read(&file).unwrap();
    assert_eq!(after, "Opening\r\n第二行\r\n".as_bytes());
    assert_eq!(a["content"][0]["hash"], sha1_hex(&after));
    assert_eq!(a["wrote_targets"], json!(["intro.md"]));
    remove_write_time(&mut a);
    // Replaying the stale expected_hash must fail closed.
    assert!(!call(&native, &ctx, "vw_node_write", args).await.ok);
}

#[tokio::test]
async fn voice_sentences_timing_and_revision_match_their_wire_contracts() {
    let f = Fixture::new();
    let (native, ctx) = (f.native(), f.ctx());
    let row = |id: &str, text: &str, length: f64| {
        json!({"id":id,"text":text,"state":"ready",
        "audio":{"file":format!("{id}.wav"),"duration":length,"sha256":"a".repeat(64)},"gapAfter":0.25})
    };
    let doc = json!({"version":1,"title":"Speech","voice":null,"updatedAt":"2025-07-01T12:00:00Z",
        "sentences":[row("a","Opening",1.5),row("b","Close",2.25)]});
    let args = json!({"path":"script.voice.json","text":doc.to_string()});
    let file = ctx.root_path.join("script.voice.json");
    let mut a = success(&native, &ctx, "vw_voice_update", args).await;
    let bytes = fs::read(&file).unwrap();
    assert_eq!(a["content"][0]["sentences"], 2);
    assert_eq!(a["content"][0]["duration"].as_f64(), Some(4.0));
    assert_eq!(a["content"][0]["document"]["sentences"], doc["sentences"]);
    assert_eq!(a["content"][0]["hash"], sha1_hex(&bytes));
    assert_eq!(a["content"][0]["revision"], sha256_hex(&bytes));
    assert_eq!(a["wrote_targets"], json!(["script.voice.json"]));
    remove_write_time(&mut a);

    let patch = json!({"path":"script.voice.json","revision":sha256_hex(&bytes),
        "patch":[{"oldText":"Opening","newText":"Revised"}]});
    let updated = success(&native, &ctx, "vw_voice_update", patch.clone()).await;
    assert_eq!(
        updated["content"][0]["revision"],
        sha256_hex(fs::read(&file).unwrap())
    );
    assert!(!call(&native, &ctx, "vw_voice_update", patch).await.ok);
}

#[tokio::test]
async fn slim_worker_export_status_and_render_match_native_wire_contracts() {
    let f = Fixture::new();
    // Use real `node` binary on native bridge so `vw_export_render` exercises live `remotion-runner.ts`.
    let native = VideoStudioBridge::new(f.config());
    let (worker, ctx) = (f.worker(), f.ctx());

    for args in [json!({}), json!({"job_id": "missing"})] {
        let a = success(&native, &ctx, "vw_export_status", args.clone()).await;
        let b = success(&worker, &ctx, "vw_export_status", args).await;
        parity(a, b, "vw_export_status");
    }

    for bad_path in ["../escape.mp4", ".meridian/state.mp4", ".vw/cache.mp4"] {
        let a = call(
            &native,
            &ctx,
            "vw_export_render",
            json!({"job_id":"bad","output_rel_path":bad_path,"wait":true}),
        )
        .await;
        let b = call(
            &worker,
            &ctx,
            "vw_export_render",
            json!({"job_id":"bad","output_rel_path":bad_path,"wait":true}),
        )
        .await;
        assert!(!a.ok && !b.ok, "unsafe path must fail: {bad_path}");
    }

    let render_args = json!({
        "job_id": "missing_comp_job",
        "composition_id": "missing_comp",
        "output_rel_path": "out/fail.mp4",
        "wait": true
    });
    let native_res = call(&native, &ctx, "vw_export_render", render_args.clone()).await;
    let worker_res = call(&worker, &ctx, "vw_export_render", render_args).await;
    assert!(!native_res.ok && !worker_res.ok);
    assert!(native_res.wrote_targets.is_empty() && worker_res.wrote_targets.is_empty());
    assert_eq!(native_res.content[0]["job"]["status"], "failed");
    assert_eq!(worker_res.content[0]["job"]["status"], "failed");
    assert!(
        native_res.content[0]["job"]["error"]
            .as_str()
            .unwrap()
            .contains("composition or entry not found")
    );
    assert!(
        worker_res.content[0]["job"]["error"]
            .as_str()
            .unwrap()
            .contains("composition or entry not found")
    );
    assert_eq!(native_res.content[0]["stats"]["failed"], 1);
    assert_eq!(worker_res.content[0]["stats"]["failed"], 1);

    worker.shutdown().await.unwrap();
}
