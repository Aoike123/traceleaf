use super::*;
use std::time::Duration;

// Use the shipped runner unmodified. Only the renderer package is a fixture,
// so no browser installation, network access or process-wide Node flags are needed.
fn renderer_fixture(f: &Fixture) -> VideoStudioBridge {
    let cfg = f.config();
    let source = Path::new(&cfg.worker_entry)
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    f.write(
        "worker/package.json",
        fs::read(source.join("package.json")).unwrap(),
    );
    fn copy_sources(dir: &Path, root: &Path, f: &Fixture) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                copy_sources(&path, root, f);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_string_lossy();
                f.write(
                    &format!("worker/src/{}", relative.replace('\\', "/")),
                    fs::read(&path).unwrap(),
                );
            }
        }
    }
    copy_sources(&source.join("src"), &source.join("src"), f);
    f.write(
        "worker/node_modules/@remotion/renderer/package.json",
        r#"{"type":"module","exports":"./index.js"}"#,
    );
    f.write(
        "worker/node_modules/@remotion/renderer/index.js",
        r#"
        import fs from 'node:fs';
        import path from 'node:path';
        import { spawn } from 'node:child_process';
        import { setTimeout } from 'node:timers/promises';
        export async function selectComposition({id}) {
            return {id, width: 1920, height: 1080, fps: 30, durationInFrames: 60};
        }
        export async function renderMedia({outputLocation, composition, codec}) {
            const renderDir = path.dirname(outputLocation);
            const jobDir = path.dirname(renderDir);
            const stagingRoot = path.dirname(jobDir);
            const folderName = path.basename(jobDir);
            const separator = folderName.lastIndexOf('_');
            const jobId = separator < 0 ? folderName : folderName.slice(0, separator);
            const staged = path.basename(renderDir).startsWith('.render-')
                && path.basename(stagingRoot) === 'render-staging';
            const sidecarBase = staged
                ? path.join(jobDir, jobId + '.tmp' + path.extname(outputLocation))
                : outputLocation;
            fs.writeFileSync(sidecarBase + '.pid', String(process.pid));
            const jobHold = path.join(stagingRoot, jobId + '.hold');
            const hold = fs.existsSync(outputLocation + '.hold') ? outputLocation + '.hold' : jobHold;
            if (process.platform === 'win32' && fs.existsSync(hold)) {
                fs.writeFileSync(sidecarBase + '.launcher.pid', String(process.ppid));
                const script = `
                    const fs = require('node:fs');
                    const output = process.argv[1];
                    const hold = process.argv[2];
                    fs.writeFileSync(output + '.descendant.pid', String(process.pid));
                    const timer = setInterval(() => {
                        if (!fs.existsSync(hold)) clearInterval(timer);
                    }, 10);
                `;
                spawn(process.execPath, ['-e', script, sidecarBase, hold], {
                    stdio: ['ignore', 'inherit', 'inherit'], windowsHide: true
                });
                if (jobId === 'failed' || jobId === 'crash'
                    || outputLocation.endsWith('failed.tmp.mp4') || outputLocation.endsWith('crash.tmp.mp4')) {
                    while (fs.existsSync(hold) && !fs.existsSync(sidecarBase + '.descendant.pid')) {
                        await setTimeout(10);
                    }
                    process.exit(17);
                }
            }
            while (fs.existsSync(hold)) await setTimeout(10);
            if (outputLocation.endsWith('.webm')) {
                const header = Buffer.from([0x1a, 0x45, 0xdf, 0xa3]);
                const payload = Buffer.from(JSON.stringify({composition, codec}));
                fs.writeFileSync(outputLocation, Buffer.concat([header, payload]));
            } else {
                const header = Buffer.concat([
                    Buffer.from([0, 0, 0, 24]),
                    Buffer.from('ftypmp42'),
                    Buffer.from([0, 0, 0, 0]),
                ]);
                fs.writeFileSync(outputLocation, Buffer.concat([header, Buffer.from('fixture export')]));
            }
        }
    "#,
    );
    for (name, body) in [
        ("index.html", ""),
        ("bundle.js", ""),
        ("vw-bundle.json", r#"{"format":1}"#),
    ] {
        f.write(&format!("worker/dist/bundle/{name}"), body);
    }
    f.write(
        "project/bundle.composition.json",
        r#"{"version":1,"id":"bundle","name":"bundle","width":1920,"height":1080,"fps":30,"duration":2,"sources":{"title":{"kind":"text","text":"Fixture"}},"layers":[{"id":"title","name":"Title","time":{"start":0,"duration":2},"source":"title"}]}"#,
    );
    #[cfg(windows)]
    let node_bin = {
        // The launcher waits for the real Node, just like an nvm-windows shim.
        // Exercise this topology independently of the developer's PATH order.
        f.write(
            "worker/node-shim.cmd",
            "@node.exe %*\r\n@exit /b %errorlevel%\r\n",
        );
        f.0.join("worker/node-shim.cmd").to_str().unwrap().into()
    };
    VideoStudioBridge::new(VideoWorkerConfig {
        #[cfg(windows)]
        node_bin,
        worker_entry: f.0.join("worker/src/index.ts").to_str().unwrap().into(),
        render_concurrency_limit: 0,
        ..cfg
    })
}

fn find_staging_path_in(staging_root: &Path, job_id: &str) -> Option<PathBuf> {
    let prefix = format!("{job_id}_");
    let entries = fs::read_dir(staging_root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if (name == job_id || name.starts_with(&prefix)) && path.is_dir() {
            return Some(path.join(format!("{job_id}.tmp.mp4")));
        }
    }
    None
}

fn find_staging_path(f: &Fixture, job_id: &str) -> Option<PathBuf> {
    find_staging_path_in(&f.0.join(".meridian").join("render-staging"), job_id)
}

/// Host staging file for an MP4 job inside its host-unique per-job subdirectory.
async fn staging_path(f: &Fixture, job_id: &str) -> PathBuf {
    eventually(async {
        loop {
            if let Some(path) = find_staging_path(f, job_id) {
                return path;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
}

#[tokio::test]
async fn export_options_reach_render_media_in_the_shipped_runner() {
    let f = Fixture::new();
    let bridge = renderer_fixture(&f);
    let ctx = f.ctx();
    let result = call(
        &bridge,
        &ctx,
        "vw_export_render",
        json!({
            "output_rel_path": "out/title.webm", "composition_id": "bundle", "wait": true,
            "width": 854, "height": 480, "fps": 23.976, "format": "webm", "codec": "vp8"
        }),
    )
    .await;
    assert!(result.ok, "{:?}", result.content);
    let bytes = fs::read(ctx.root_path.join("out/title.webm")).unwrap();
    assert_eq!(&bytes[..4], &[0x1a, 0x45, 0xdf, 0xa3]);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes[4..]).unwrap(),
        json!({
            "codec": "vp8", "composition": {
                "id": "bundle", "width": 854, "height": 480, "fps": 23.976, "durationInFrames": 48
            }
        })
    );
}

#[tokio::test]
async fn ping_checks_the_installed_bundle_and_loads_the_worker_local_renderer() {
    let f = Fixture::new();
    let bridge = renderer_fixture(&f);
    let health = bridge.ping().await.unwrap();
    assert!(health.ok, "{:?}", health.diagnostics);
    fs::remove_file(f.0.join("worker/dist/bundle/bundle.js")).unwrap();
    fs::remove_file(f.0.join("worker/node_modules/@remotion/renderer/index.js")).unwrap();
    let health = bridge.ping().await.unwrap();
    assert!(!health.ok);
    assert!(health.diagnostics.iter().any(|d| d.contains("bundle.js")));
    assert!(
        health
            .diagnostics
            .iter()
            .any(|d| d.contains("@remotion/renderer"))
    );
    fs::remove_dir_all(f.0.join("worker/dist/bundle")).unwrap();
    fs::remove_file(f.0.join("worker/src/host/export/remotion/entry.tsx")).unwrap();
    let health = bridge.ping().await.unwrap();
    assert!(health.diagnostics.iter().any(|d| d.contains("entry.tsx")));
    assert!(
        health
            .diagnostics
            .iter()
            .any(|d| d.contains("@remotion/bundler"))
    );
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}.{suffix}", path.display()))
}

/// Releasing the hold on unwind lets the fixture processes exit independently
/// of bridge cleanup, even if an assertion fires before the PID was collected.
struct HoldFile {
    hold: PathBuf,
    staging_root: PathBuf,
    job_id: String,
}

impl HoldFile {
    fn new(f: &Fixture, job_id: &str) -> Self {
        let staging_root = f.0.join(".meridian").join("render-staging");
        fs::create_dir_all(&staging_root).unwrap();
        let hold = staging_root.join(format!("{job_id}.hold"));
        fs::write(&hold, "").unwrap();
        Self {
            hold,
            staging_root,
            job_id: job_id.to_owned(),
        }
    }
}

impl Drop for HoldFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.hold);
        #[cfg(windows)]
        if std::thread::panicking() {
            // Let the fixture close its files before the temp directory is removed.
            if let Some(staging) = find_staging_path_in(&self.staging_root, &self.job_id) {
                for ext in ["descendant.pid", "pid", "launcher.pid"] {
                    if let Ok(text) = fs::read_to_string(sidecar(&staging, ext))
                        && let Ok(id) = text.parse()
                    {
                        let _ = wait_for_pid(id, 1000);
                    }
                }
            }
        }
    }
}

async fn eventually<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(15), future)
        .await
        .expect("render timed out")
}

fn args(id: &str, path: &str, wait: bool) -> Value {
    json!({"job_id":id,"composition_id":"bundle","deliverable_id":"cut","output_rel_path":path,"wait":wait})
}

async fn pid(file: &Path) -> u32 {
    eventually(async {
        loop {
            if let Ok(text) = fs::read_to_string(file)
                && let Ok(id) = text.parse::<u32>()
            {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
}

#[cfg(windows)]
fn wait_for_pid(id: u32, milliseconds: u32) -> std::io::Result<bool> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> RawHandle;
        fn WaitForSingleObject(handle: RawHandle, milliseconds: u32) -> u32;
    }
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    let raw = unsafe { OpenProcess(SYNCHRONIZE, 0, id) };
    if raw.is_null() {
        let error = std::io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(ERROR_INVALID_PARAMETER) => Ok(true),
            _ => Err(error),
        };
    }
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    match unsafe { WaitForSingleObject(process.as_raw_handle(), milliseconds) } {
        0 => Ok(true),    // WAIT_OBJECT_0
        258 => Ok(false), // WAIT_TIMEOUT
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(windows)]
fn exited(id: u32) -> bool {
    wait_for_pid(id, 0).expect("query test process")
}

#[cfg(not(windows))]
fn exited(id: u32) -> bool {
    !std::process::Command::new("kill")
        .args(["-0", &id.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

async fn running_tree(f: &Fixture, job_id: &str) -> Vec<u32> {
    let staging = staging_path(f, job_id).await;
    let runner = pid(&sidecar(&staging, "pid")).await;
    #[cfg(windows)]
    let tree = vec![
        pid(&sidecar(&staging, "launcher.pid")).await,
        runner,
        pid(&sidecar(&staging, "descendant.pid")).await,
    ];
    #[cfg(not(windows))]
    let tree = vec![runner];
    assert!(
        tree.iter().all(|&pid| !exited(pid)),
        "tree should be running: {tree:?}"
    );
    tree
}

async fn wait_for_exit(tree: &[u32]) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while tree.iter().any(|&pid| !exited(pid)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("render process survived cleanup: {tree:?}"));
}

#[tokio::test]
async fn shipped_runner_failure_is_recorded_and_unsafe_paths_never_start_it() {
    let f = Fixture::new();
    let (b, ctx) = (VideoStudioBridge::new(f.config()), f.ctx());
    for path in ["../out.mp4", ".meridian/out.mp4", ".vw/out.mp4"] {
        assert!(
            !call(&b, &ctx, "vw_export_render", args("unsafe", path, true))
                .await
                .ok
        );
    }
    assert_eq!(b.render_gate.acquired_total(), 0);
    let r = eventually(call(
        &b,
        &ctx,
        "vw_export_render",
        args("missing", "out.mp4", true),
    ))
    .await;
    assert!(!r.ok && r.wrote_targets.is_empty());
    assert!(
        r.content[0]["job"]["error"]
            .as_str()
            .unwrap()
            .contains("composition or entry not found")
    );
    let record = b.queue_status(Some("missing")).await.unwrap();
    assert_eq!(json!(record.job), r.content[0]["job"]);
    assert_eq!((record.stats.active, record.stats.failed), (0, 1));
}

#[tokio::test]
async fn untrusted_project_bundle_is_rejected_by_default() {
    let f = Fixture::new();
    let (b, ctx) = (renderer_fixture(&f), f.ctx());
    fs::remove_file(f.0.join("project/bundle.composition.json")).unwrap();
    for (name, body) in [
        ("index.html", ""),
        ("bundle.js", ""),
        ("vw-bundle.json", r#"{"format":1}"#),
    ] {
        f.write(&format!("project/bundle/{name}"), body);
    }
    let result = eventually(call(
        &b,
        &ctx,
        "vw_export_render",
        args("untrusted", "out/untrusted.mp4", true),
    ))
    .await;
    assert!(!result.ok && result.wrote_targets.is_empty());
    assert_eq!(result.content[0]["job"]["status"], "failed");
    assert!(
        result.content[0]["job"]["error"]
            .as_str()
            .unwrap()
            .contains("Untrusted project executable")
    );
}

#[tokio::test]
async fn each_job_runs_one_child_and_reserves_its_output_until_exit() {
    let f = Fixture::new();
    let (b, ctx) = (renderer_fixture(&f), f.ctx());
    let hold = HoldFile::new(&f, "first");
    let held = success(
        &b,
        &ctx,
        "vw_export_render",
        args("first", "out/held.mp4", false),
    )
    .await;
    assert_eq!(held["content"][0]["job"]["status"], "running");
    let first_pid = pid(&sidecar(&staging_path(&f, "first").await, "pid")).await;
    for (id, path) in [("first", "another.mp4"), ("other", "out/./held.mp4")] {
        assert!(
            !call(&b, &ctx, "vw_export_render", args(id, path, false))
                .await
                .ok
        );
    }
    let second = success(
        &b,
        &ctx,
        "vw_export_render",
        args("second", "out/next.mp4", false),
    )
    .await;
    assert_eq!(second["content"][0]["job"]["status"], "queued");
    assert_eq!(second["content"][0]["stats"]["queued"], 1);
    drop(hold);
    eventually(async {
        while b
            .queue_status(Some("second"))
            .await
            .unwrap()
            .job
            .unwrap()
            .status
            != crate::RenderJobStatus::Completed
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let r = success(&b, &ctx, "vw_export_status", json!({})).await;
    let block = &r["content"][0];
    assert_eq!(block["jobs"][0]["job_id"], "first");
    assert_eq!(block["jobs"][1]["deliverable_id"], "cut");
    assert_eq!(
        block["stats"],
        json!({"limit":1,"active":0,"queued":0,"completed":2,"failed":0,"peak_active":1})
    );
    let second_staging = staging_path(&f, "second").await;
    let second_pid = pid(&sidecar(&second_staging, "pid")).await;
    assert_ne!(first_pid, second_pid);
    assert!(exited(first_pid) && exited(second_pid));
    let r = success(
        &b,
        &ctx,
        "vw_export_render",
        args("again", "out/next.mp4", true),
    )
    .await;
    assert_eq!(r["content"][0]["job"]["status"], "completed");
    assert_eq!(r["wrote_targets"], json!(["out/next.mp4"]));
    let published = fs::read(ctx.root_path.join("out/next.mp4")).unwrap();
    assert!(published.starts_with(b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00"));
    assert!(published.ends_with(b"fixture export"));
    assert!(!second_staging.exists(), "staging file must be published");
    b.shutdown().await.unwrap();
}

#[tokio::test]
async fn shutdown_and_drop_reap_active_children_and_cancel_queued_jobs() {
    for explicit in [true, false] {
        let f = Fixture::new();
        let (b, ctx) = (renderer_fixture(&f), f.ctx());
        let _hold = HoldFile::new(&f, "first");
        success(
            &b,
            &ctx,
            "vw_export_render",
            args("first", "held.mp4", false),
        )
        .await;
        let tree = running_tree(&f, "first").await;
        success(
            &b,
            &ctx,
            "vw_export_render",
            args("next", "queued.mp4", false),
        )
        .await;
        if explicit {
            eventually(b.shutdown()).await.unwrap();
            let records = b.queue_status(None).await.unwrap().jobs.unwrap();
            let survivors: Vec<_> = tree.iter().copied().filter(|&pid| !exited(pid)).collect();
            assert!(
                survivors.is_empty(),
                "shutdown returned with live PIDs {survivors:?}: {records:?}"
            );
            assert!(
                records.len() == 2
                    && records
                        .iter()
                        .all(|j| j.status == crate::RenderJobStatus::Cancelled)
            );
            assert_eq!(records[0].error.as_deref(), Some("render cancelled"));
            assert_eq!(
                records[1].error.as_deref(),
                Some("render cancelled while queued")
            );
        } else {
            drop(b);
            wait_for_exit(&tree).await;
        }
        assert!(find_staging_path(&f, "next").is_none_or(|p| !sidecar(&p, "pid").exists()));
    }
}

#[tokio::test]
async fn timing_out_runner_future_reaps_its_process_tree() {
    use crate::runner::RenderRunner;

    let f = Fixture::new();
    let (b, ctx) = (renderer_fixture(&f), f.ctx());
    let _hold = HoldFile::new(&f, "timeout");
    let staging =
        f.0.join(".meridian")
            .join("render-staging")
            .join("timeout_test")
            .join("timeout.tmp.mp4");
    let spec = crate::RenderJobSpec {
        protocol_version: crate::protocol::RENDER_PROTOCOL_VERSION,
        root_path: studio_video::tools::resolve_safe_workspace_path(&ctx.root_path, "held.mp4")
            .unwrap()
            .real_root
            .to_str()
            .unwrap()
            .into(),
        workspace_id: ctx.workspace_id,
        job_id: Some("timeout".into()),
        composition_id: Some("bundle".into()),
        deliverable_id: None,
        output_rel_path: "held.mp4".into(),
        width: None,
        height: None,
        fps: None,
        format: None,
        codec: None,
        staging_output_path: Some(staging.to_string_lossy().into_owned()),
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let runner = crate::ProcessRenderRunner::new(b.config.clone());
    let mut render = Box::pin(runner.run(&spec, &cancel));
    let tree = tokio::select! {
        result = &mut render => panic!("held render exited early: {result:?}"),
        tree = running_tree(&f, "timeout") => tree,
    };
    assert!(
        tokio::time::timeout(Duration::from_millis(10), render)
            .await
            .is_err()
    );
    wait_for_exit(&tree).await;
}

#[cfg(windows)]
#[tokio::test]
async fn early_launcher_exit_preserves_the_render_and_its_shutdown_guard() {
    let f = Fixture::new();
    let (b, ctx) = (renderer_fixture(&f), f.ctx());
    f.write(
        "worker/node-shim.cmd",
        "@start \"\" /b node.exe %*\r\n@exit /b 0\r\n",
    );
    let result = eventually(success(
        &b,
        &ctx,
        "vw_export_render",
        args("done", "done.mp4", true),
    ))
    .await;
    assert_eq!(result["content"][0]["job"]["status"], "completed");

    let _hold = HoldFile::new(&f, "held");
    success(
        &b,
        &ctx,
        "vw_export_render",
        args("held", "held.mp4", false),
    )
    .await;
    let staging = staging_path(&f, "held").await;
    let runner = pid(&sidecar(&staging, "pid")).await;
    let descendant = pid(&sidecar(&staging, "descendant.pid")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!exited(runner) && !exited(descendant));
    eventually(b.shutdown()).await.unwrap();
    assert!(exited(runner) && exited(descendant));
}

#[cfg(windows)]
#[tokio::test]
async fn early_launcher_exit_then_node_crash_releases_slot_with_open_pipes() {
    let f = Fixture::new();
    let (b, ctx) = (renderer_fixture(&f), f.ctx());
    f.write(
        "worker/node-shim.cmd",
        "@start \"\" /b node.exe %*\r\n@exit /b 0\r\n",
    );
    let _hold = HoldFile::new(&f, "crash");
    success(
        &b,
        &ctx,
        "vw_export_render",
        args("crash", "failed.mp4", false),
    )
    .await;
    let descendant = pid(&sidecar(&staging_path(&f, "crash").await, "descendant.pid")).await;
    let next = tokio::time::timeout(
        Duration::from_secs(6),
        success(&b, &ctx, "vw_export_render", args("next", "next.mp4", true)),
    )
    .await
    .expect("crashed render held the only slot");
    let crash = b.queue_status(Some("crash")).await.unwrap();
    assert_eq!(crash.job.unwrap().status, crate::RenderJobStatus::Failed);
    assert!(exited(descendant));
    assert_eq!(next["content"][0]["job"]["status"], "completed");
    assert_eq!(
        (
            crash.stats.active,
            crash.stats.failed,
            crash.stats.completed
        ),
        (0, 1, 1)
    );
}

#[cfg(windows)]
#[tokio::test]
async fn failed_runner_exits_even_with_descendant_holding_both_pipes() {
    let f = Fixture::new();
    let (b, ctx) = (renderer_fixture(&f), f.ctx());
    let _hold = HoldFile::new(&f, "failed");
    let result = eventually(call(
        &b,
        &ctx,
        "vw_export_render",
        args("failed", "failed.mp4", true),
    ))
    .await;
    assert!(!result.ok);
    assert_eq!(result.content[0]["job"]["status"], "failed");
    let descendant = pid(&sidecar(
        &staging_path(&f, "failed").await,
        "descendant.pid",
    ))
    .await;
    assert!(
        exited(descendant),
        "PID {descendant} survived runner failure"
    );
}
