use super::*;

#[test]
fn legacy_home_and_library_read_only_dedup_and_scrub() {
    let t = Tree::new();
    let home = legacy_fixture(&t);
    let before = fs::metadata(home.join("assets/presets/a.json"))
        .unwrap()
        .modified()
        .unwrap();
    let scan = scan_legacy_library(Some(&home), true).unwrap();
    assert_eq!(
        (
            scan.total_scanned,
            scan.unique_count,
            scan.duplicates_skipped
        ),
        (5, 4, 1)
    );
    let scan = json!(scan);
    assert_eq!(scan["duplicateHashes"].as_array().unwrap().len(), 1);
    let manifest = &scan["assets"][0]["manifestEntry"];
    assert_eq!(manifest["metadata"]["dependencies"], json!(["ordinary"]));
    assert_eq!(manifest["metadata"]["note"], "Keep and here");
    assert_eq!(manifest["metadata"]["nested"], json!({}));
    for s in [
        "dsh_",
        "cordisSession",
        concat!("@", "deepseek", "-ai/"),
        "localhost",
        "Bearer",
        "api_key",
        "pipe",
    ] {
        assert!(!manifest.to_string().contains(s), "{s}");
    }
    let method = &scan["methods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "tech-sop")
        .unwrap()["sopMethod"];
    assert_eq!(
        method["method_json"],
        r#"{"title":"SOP","id":"tech-sop","version":2,"steps":["Use"],"studio_id":"video"}"#
    );
    assert_eq!(method["gates_json"], r#"[{"max":65}]"#);
    let full = json!(scan_legacy_library(Some(&home), false).unwrap());
    assert_eq!(full["assets"][1]["duplicateOf"], "title-card");
    let listing = scan_legacy_home(Some(&home)).unwrap();
    assert_eq!(listing.asset_files.len(), 5);
    assert_eq!(listing.method_files.len(), 2);
    assert_eq!(
        before,
        fs::metadata(home.join("assets/presets/a.json"))
            .unwrap()
            .modified()
            .unwrap()
    );
    assert!(!scan_legacy_home(Some(&t.path("missing"))).unwrap().exists);
    assert!(!t.path("missing").exists());
}

#[test]
fn import_reads_existing_manifest_and_roundtrips_binary_payload() {
    let t = Tree::new();
    let home = legacy_fixture(&t);
    let data = t.path("data");
    let ctx = t.ctx();
    let import = |args: Value| {
        let mut args = args;
        args["legacyRootDir"] = json!(home);
        let out = dispatch_local_tool(&data, &[], &ctx, "vw_import_legacy_item", &args).unwrap();
        assert!(out.wrote_targets.is_empty());
        out.content.into_iter().next().unwrap()
    };
    let first = import(json!({"itemId":"record_01"}));
    assert_eq!(first["imported"], true);
    assert_eq!(first["sha256"], sha256_hex([1, 2, 3, 4]));
    let dest: Value =
        serde_json::from_slice(&fs::read(first["targetPath"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(dest["tags"], json!(["foo"]));
    assert_eq!(
        fs::read(
            data.join("imports")
                .join(dest["payload_rel_path"].as_str().unwrap())
        )
        .unwrap(),
        [1, 2, 3, 4]
    );
    let dedup = import(json!({"sha256":first["sha256"]}));
    assert_eq!(dedup["reason"], "duplicate_sha256");
    let explicit = import(json!({"rel_path":"assets/presets/b.json","dedupe_by_hash":false}));
    assert_eq!(explicit["imported"], true);
    let dup = import(json!({"rel_path":"assets/presets/a.json"}));
    assert_eq!(dup["targetPath"], explicit["targetPath"]);
    let method = import(json!({"item_id":"tech-sop"}));
    let contents = fs::read_to_string(method["targetPath"].as_str().unwrap()).unwrap();
    assert!(!contents.contains("sk-"));
    assert!(!contents.contains("dsh_"));
    let manifest: Value =
        serde_json::from_slice(&fs::read(data.join("imports/import-manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["items"].as_object().unwrap().len(), 3);
    assert_eq!(fs::read_dir(ctx.root_path).unwrap().count(), 0);
}

#[test]
fn import_checks_every_root_alias_and_every_registered_project() {
    let t = Tree::new();
    let home = legacy_fixture(&t);
    let data = t.dir("data");
    let ctx = t.ctx();
    let registered = vec![t.dir("data/other-project"), ctx.root_path.clone()];
    let invoke = |extra: Value| {
        let mut args = json!({"legacy_root_dir":home,"item_id":"tech-sop"});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        import_legacy_item(&data, &registered, &ctx, &args)
    };
    for key in [
        "project_root_dir",
        "projectRootDir",
        "root_path",
        "rootPath",
    ] {
        let mut extra = json!({});
        extra[key] = json!(registered[0]);
        assert!(
            invoke(extra)
                .unwrap_err()
                .to_string()
                .contains("ctx.root_path")
        );
    }
    for target in [
        t.path("outside"),
        data.join("other-project/import"),
        data.join(".VW/import"),
        data.join("a/.meridian/import"),
        home.join("imports"),
        ctx.root_path.join("import"),
    ] {
        assert!(invoke(json!({"targetDir":target})).is_err());
        assert!(!target.exists());
    }
    assert!(
        invoke(json!({"targetDir":data.join("safe"),"target_dir":data.join("different")})).is_err()
    );
    assert!(invoke(json!({"relPath":"../legacy/methods/sop.json"})).is_err());
    assert_eq!(fs::read_dir(&data).unwrap().count(), 1);
    assert!(
        invoke(json!({"targetDir":data.join("custom/deep"),"projectRootDir":ctx.root_path}))
            .is_ok()
    );
}

#[test]
fn concurrent_first_imports_use_the_existing_manifest_parent_for_locking() {
    use os_core::locks::{acquire_file_lock, default_locks_dir, lock_path_for_target};
    use std::sync::{Barrier, mpsc};
    use std::time::Duration;

    let t = Tree::new();
    let home = legacy_fixture(&t);
    let data = t.dir("data");
    let ctx = t.ctx();
    let target = data.join("imports");
    assert!(!target.exists());
    let manifest = target.join("import-manifest.json");
    // Neither importer should need the key derived from data while imports is absent.
    let fallback = lock_path_for_target(&default_locks_dir(), &manifest).unwrap();
    let lock = acquire_file_lock(&fallback).unwrap();
    let start = Barrier::new(2);
    let (done, completions) = mpsc::channel();
    let import = |id| {
        start.wait();
        let result = import_legacy_item(
            &data,
            &[],
            &ctx,
            &json!({"legacy_root_dir":home,"item_id":id}),
        );
        done.send(()).unwrap();
        result.unwrap()
    };
    let results = std::thread::scope(|scope| {
        let asset = scope.spawn(|| import("title-card"));
        let method = scope.spawn(|| import("tech-sop"));
        let completed = (0..2).try_for_each(|_| completions.recv_timeout(Duration::from_secs(30)));
        drop(lock); // Let blocked workers exit even if they used the fallback key.
        completed.expect("first imports waited for the missing-parent lock");
        [asset.join().unwrap(), method.join().unwrap()]
    });
    let manifest: Value = serde_json::from_slice(&fs::read(manifest).unwrap()).unwrap();
    for result in results {
        let record = &manifest["items"][result["sha256"].as_str().unwrap()];
        assert_eq!(record["targetPath"], result["targetPath"]);
    }
}

#[test]
fn import_rechecks_manifest_duplicate_destinations_and_preserves_other_records() {
    let t = Tree::new();
    let home = legacy_fixture(&t);
    let ctx = t.ctx();
    let data = t.path("data");
    let run = |id| {
        import_legacy_item(
            &data,
            &[],
            &ctx,
            &json!({"legacy_root_dir":home,"item_id":id}),
        )
    };
    let (one, two) = std::thread::scope(|s| {
        let a = s.spawn(|| run("title-card"));
        let b = s.spawn(|| run("tech-sop"));
        (a.join().unwrap().unwrap(), b.join().unwrap().unwrap())
    });
    let path = Path::new(one["manifestPath"].as_str().unwrap());
    let mut manifest: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(manifest["items"].as_object().unwrap().len(), 2);
    manifest["items"][two["sha256"].as_str().unwrap()]["targetPath"] =
        json!(t.path("project/unsafe"));
    fs::write(path, manifest.to_string()).unwrap();
    assert!(run("tech-sop").is_err());
    assert!(!t.path("project/unsafe").exists());
}

#[test]
fn paired_json_payload_is_cleaned_and_hashed_before_scrubbing() {
    let t = Tree::new();
    let raw = r#"{"keep":"yes","host_endpoint":"secret"}"#;
    t.write(
        "legacy/assets/set/record.json",
        r#"{"label":"Title","dsh_key":"bad"}"#,
    );
    t.write("legacy/assets/set/content.json", raw);
    let scan = json!(scan_legacy_library(Some(&t.path("legacy")), true).unwrap());
    assert_eq!(scan["totalScanned"], 1);
    let item = &scan["assets"][0];
    assert_eq!(item["sha256"], sha256_hex(raw));
    assert_eq!(item["manifestEntry"]["content"], json!({"keep":"yes"}));
    assert_eq!(
        item["manifestEntry"]["payload_rel_path"],
        "assets/set/content.json"
    );
    assert!(
        item["strippedMetadataKeys"]
            .as_array()
            .unwrap()
            .contains(&json!("content.host_endpoint"))
    );
}

#[test]
fn import_checks_descendants_before_creating_manifest_or_copying_assets() {
    let t = Tree::new();
    let home = legacy_fixture(&t);
    let data = t.dir("data");
    let ctx = t.ctx();
    let hash = sha256_hex([1, 2, 3, 4]);
    let payload = format!("imports/assets/record_01-{}/payload.bin", &hash[..12]);
    for (id, protected) in [
        ("record_01", "imports/assets"),
        ("record_01", "imports/import-manifest.json"),
        ("record_01", payload.as_str()),
        ("tech-sop", "imports/methods"),
    ] {
        // The import base is allowed, but one of its future children is a separate registered project.
        let roots = [data.join(protected)];
        let args = json!({"legacy_root_dir":home,"item_id":id});
        assert!(import_legacy_item(&data, &roots, &ctx, &args).is_err());
        assert!(!data.join("imports").exists());
    }
}

#[test]
fn legacy_scrubbing_preserves_property_order_after_array_removals() {
    let t = Tree::new();
    t.write("library/methods/order.json",r#"{"id":"ordered","endpoint_token":"old","steps":["dsh_plugin",{"z":1,"a":2}],"api_key":"old"}"#);
    let result = json!(scan_legacy_library(Some(&t.path("library")), true).unwrap());
    let item = &result["methods"][0];
    assert_eq!(
        item["strippedMetadataKeys"],
        json!(["method.endpoint_token", "method.steps[0]", "method.api_key"])
    );
    assert_eq!(
        item["sopMethod"]["method_json"],
        r#"{"id":"ordered","steps":[{"z":1,"a":2}],"studio_id":"video","title":"order","version":1}"#
    );
}

#[test]
fn json_dotfile_is_scrubbed_before_import() {
    let t = Tree::new();
    t.write(
        "legacy/assets/.JSON",
        r#"{"api_key":"private","label":"safe"}"#,
    );
    let args = json!({"legacy_root_dir":t.path("legacy"),"rel_path":"assets/.JSON"});
    let out = import_legacy_item(&t.path("data"), &[], &t.ctx(), &args).unwrap();
    let path = Path::new(out["targetPath"].as_str().unwrap());
    let contents = fs::read_to_string(path).unwrap();
    assert!(!contents.contains("private"));
    let doc: Value = serde_json::from_str(&contents).unwrap();
    assert_eq!(doc["content"], json!({"label":"safe"}));
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}
