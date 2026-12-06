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
async fn catalog_workspace_canvas_slice_legacy_and_qa_match_index_ts() {
    let f = Fixture::new();
    let (native, worker, ctx) = (f.native(), f.worker(), f.ctx());
    for (name, args) in [
        ("vw_drivers_list", json!({})),
        ("vw_workspace_scan", json!({})),
        ("vw_canvas_read", json!({})),
        ("vw_node_read", json!({"path":"intro.md","start":2,"end":2})),
        (
            "vw_scan_legacy_library",
            json!({"legacy_root_dir":f.0.join("legacy")}),
        ),
        (
            "vw_probe_qa_metrics",
            json!({"media_path":"preview.mp4","sidecar_path":"preview.qa.json","use_ffprobe":false}),
        ),
    ] {
        let a = success(&native, &ctx, name, args.clone()).await;
        let b = success(&worker, &ctx, name, args).await;
        if name == "vw_probe_qa_metrics" {
            assert_eq!(a["content"][0]["probeSource"], "sidecar");
            assert_eq!(a["content"][0]["durationSec"], 2.5);
            assert_eq!(a["content"][0]["resolutionOk"], true);
        }
        if name == "vw_scan_legacy_library" {
            assert_eq!(a["content"][0]["duplicatesSkipped"], 1);
            assert_eq!(a["content"][0]["methods"].as_array().unwrap().len(), 1);
        }
        parity(a, b, name);
    }
    worker.shutdown().await.unwrap();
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
async fn node_write_matches_worker_bytes_hash_and_written_targets() {
    let f = Fixture::new();
    let (native, worker, ctx) = (f.native(), f.worker(), f.ctx());
    let file = ctx.root_path.join("intro.md");
    let before = fs::read(&file).unwrap();
    let args = json!({"path":"intro.md", "expected_hash":sha1_hex(&before), "patch":[{"oldText":"Second line","newText":"第二行"}]});
    let mut a = success(&native, &ctx, "vw_node_write", args.clone()).await;
    let after = fs::read(&file).unwrap();
    fs::write(&file, before).unwrap();
    let mut b = success(&worker, &ctx, "vw_node_write", args).await;
    assert_eq!(after, fs::read(file).unwrap());
    assert_eq!(a["content"][0]["hash"], sha1_hex(after));
    assert_eq!(a["wrote_targets"], json!(["intro.md"]));
    remove_write_time(&mut a);
    remove_write_time(&mut b);
    parity(a, b, "vw_node_write");
    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn voice_sentences_timing_and_revision_match_their_wire_contracts() {
    let f = Fixture::new();
    let (native, worker, ctx) = (f.native(), f.worker(), f.ctx());
    let row = |id: &str, text: &str, length: f64| {
        json!({"id":id,"text":text,"state":"ready",
        "audio":{"file":format!("{id}.wav"),"duration":length,"sha256":"a".repeat(64)},"gapAfter":0.25})
    };
    let doc = json!({"version":1,"title":"Speech","voice":null,"updatedAt":"2025-07-01T12:00:00Z",
        "sentences":[row("a","Opening",1.5),row("b","Close",2.25)]});
    let args = json!({"path":"script.voice.json","text":doc.to_string()});
    let file = ctx.root_path.join("script.voice.json");
    let mut a = success(&native, &ctx, "vw_voice_update", args.clone()).await;
    let bytes = fs::read(&file).unwrap();
    fs::remove_file(&file).unwrap();
    let mut b = success(&worker, &ctx, "vw_voice_update", args).await;
    assert_eq!(bytes, fs::read(&file).unwrap());
    assert_eq!(a["content"][0]["sentences"], 2);
    assert_eq!(a["content"][0]["duration"].as_f64(), Some(4.0));
    assert_eq!(a["content"][0]["document"]["sentences"], doc["sentences"]);
    assert_eq!(a["content"][0]["hash"], sha1_hex(&bytes));
    assert_eq!(a["content"][0]["revision"], sha256_hex(&bytes));
    assert_eq!(b["content"][0]["revision"], sha1_hex(&bytes));
    let patch = json!({"path":"script.voice.json","revision":b["content"][0]["revision"],
        "patch":[{"oldText":"Opening","newText":"Revised"}]});
    let updated = success(&native, &ctx, "vw_voice_update", patch.clone()).await;
    assert_eq!(
        updated["content"][0]["revision"],
        sha256_hex(fs::read(&file).unwrap())
    );
    assert!(!call(&native, &ctx, "vw_voice_update", patch).await.ok);
    for result in [&mut a, &mut b] {
        result["content"][0]
            .as_object_mut()
            .unwrap()
            .remove("revision");
        remove_write_time(result);
    }
    parity(a, b, "vw_voice_update");
    worker.shutdown().await.unwrap();
}
