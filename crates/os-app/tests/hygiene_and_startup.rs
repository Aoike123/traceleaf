use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use os_app::dto::ExecuteCleanupRequest;
use os_app::{AppOptions, MeridianApp};
use os_core::path_guard::{is_reparse_or_symlink, validate_startup_paths};
use os_db::rusqlite::params;
use os_db::{DbConfig, OsDb};
use os_runtime::{CreateThreadSpec, ExecutionTrack};
use studio_video_bridge::VideoWorkerConfig;

fn repo_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn temp_dir(label: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "meridian-int-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(windows)]
fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    matches!(status, Ok(s) if s.success())
}

#[cfg(unix)]
fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

fn assert_no_reparse_segment(path: &Path) {
    let meta = std::fs::symlink_metadata(path).unwrap_or_else(|err| {
        panic!("stat failed for `{}`: {err}", path.display());
    });
    assert!(
        !meta.file_type().is_symlink(),
        "forbidden symlink detected: {}",
        path.display()
    );
    assert!(
        !is_reparse_or_symlink(&meta),
        "forbidden reparse point/junction detected: {}",
        path.display()
    );
}

fn parse_cargo_deps_and_paths(cargo_toml: &str) -> Vec<(String, Option<String>)> {
    let mut deps = Vec::new();
    let mut in_dep_section = false;
    for raw_line in cargo_toml.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let sec = &line[1..line.len() - 1];
            in_dep_section = sec == "dependencies"
                || sec == "dev-dependencies"
                || sec == "build-dependencies"
                || sec.ends_with(".dependencies")
                || sec.ends_with(".dev-dependencies")
                || sec.ends_with(".build-dependencies");
            continue;
        }
        if !in_dep_section {
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once('=') {
            let name = lhs.trim().trim_matches('"').trim_matches('\'');
            if name.is_empty() {
                continue;
            }
            let path_val = if let Some(after_path) = rhs.split("path").nth(1) {
                let trimmed = after_path.trim_start();
                if let Some(after_eq) = trimmed.strip_prefix('=') {
                    let val = after_eq.trim_start();
                    val.strip_prefix('"')
                        .and_then(|rest| rest.split('"').next())
                        .map(str::to_owned)
                } else {
                    None
                }
            } else {
                None
            };
            deps.push((name.to_owned(), path_val));
        }
    }
    deps
}

fn visit_delivery_dir(dir: &Path, out_files: &mut Vec<PathBuf>) {
    if !dir.exists() {
        return;
    }
    assert_no_reparse_segment(dir);
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let name_s = entry.file_name().to_string_lossy().into_owned();
        assert!(
            name_s != ".meridian" && name_s != ".vw",
            "forbidden state directory `{}` present in repository",
            path.display()
        );
        if matches!(
            name_s.as_str(),
            "target"
                | "node_modules"
                | ".git"
                | "dist"
                | "playwright-report"
                | "test-results"
                | "gen"
        ) {
            continue;
        }
        assert_no_reparse_segment(&path);
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            visit_delivery_dir(&path, out_files);
        } else {
            out_files.push(path);
        }
    }
}

fn tracked_files(root: &Path) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()
        .expect("git ls-files must execute");
    assert!(
        output.status.success(),
        "git ls-files failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("tracked paths must be valid UTF-8")
}

#[test]
fn tracked_source_files_respect_the_line_limit() {
    let root = repo_root();
    let tracked = tracked_files(&root);
    let mut oversized = Vec::new();
    for rel in tracked.split_terminator('\0') {
        let path = root.join(rel);
        if matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("rs" | "ts" | "tsx" | "mjs" | "js" | "cjs" | "css")
        ) {
            let lines = std::fs::read_to_string(path).unwrap().lines().count();
            if lines > 1000 {
                oversized.push(format!("{rel} ({lines})"));
            }
        }
    }
    assert!(
        oversized.is_empty(),
        "tracked files exceed 1000 lines:\n{}",
        oversized.join("\n")
    );
}

#[test]
fn repository_tracked_files_delivery_tree_and_lockfiles_pass_hygiene_audit() {
    let root = repo_root();

    // 1. Verify .gitignore excludes .meridian/ and .vw/.
    let gitignore = std::fs::read_to_string(root.join(".gitignore")).unwrap();
    let gitignore_lines: HashSet<&str> = gitignore.lines().map(str::trim).collect();
    assert!(
        gitignore_lines.contains(".meridian/"),
        ".gitignore must ignore .meridian/"
    );
    assert!(
        gitignore_lines.contains(".vw/"),
        ".gitignore must ignore .vw/"
    );

    // 2. Verify no .meridian or .vw directory exists at repo root.
    for entry in std::fs::read_dir(&root).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(
            name != ".meridian" && name != ".vw",
            "forbidden root state directory `{name}`"
        );
    }

    // 3. Audit every git-tracked path (and all parent segments up to repo root).
    let mut checked_dirs = HashSet::new();
    let tracked = tracked_files(&root);
    for rel in tracked.split_terminator('\0') {
        assert!(
            !rel.starts_with(".meridian/")
                && !rel.contains("/.meridian/")
                && !rel.starts_with(".vw/")
                && !rel.contains("/.vw/")
                && !rel.starts_with(".worktrees/")
                && !rel.contains("/.worktrees/")
                && !rel.starts_with("target/")
                && !rel.contains("/target/")
                && !rel.starts_with("node_modules/")
                && !rel.contains("/node_modules/"),
            "forbidden path tracked in git: `{rel}`"
        );
        let full = root.join(rel);
        if full.exists() {
            assert_no_reparse_segment(&full);
        }
        let mut cur = full.parent();
        while let Some(dir) = cur {
            if dir == root {
                break;
            }
            if dir.exists() && checked_dirs.insert(dir.to_path_buf()) {
                assert_no_reparse_segment(dir);
            }
            cur = dir.parent();
        }
    }

    // 4. Audit full delivery tree (crates/, apps/, workers/, docs/) for symlinks/reparse/forbidden tokens.
    let mut files = Vec::new();
    for dir_name in ["crates", "apps", "workers", "docs"] {
        visit_delivery_dir(&root.join(dir_name), &mut files);
    }
    let forbidden_tokens = [
        "/vw-api/",
        "@deepseek-ai/cordis",
        ".meridian-data",
        "~/.meridian/homes/",
    ];
    for file in files {
        let rel = file.strip_prefix(&root).unwrap();
        let rel_s = rel.to_string_lossy().replace('\\', "/");
        if !(rel_s.ends_with(".rs") || rel_s.ends_with(".ts") || rel_s.ends_with(".tsx")) {
            continue;
        }
        let is_test_file = rel_s.ends_with("/tests.rs")
            || rel_s.contains("/tests/")
            || rel_s.ends_with("_tests.rs")
            || rel_s.ends_with(".test.ts")
            || rel_s.ends_with(".test.tsx")
            || rel_s.ends_with(".spec.ts");
        if is_test_file {
            continue;
        }
        let content = std::fs::read_to_string(&file).unwrap();
        let prod_slice = if rel_s.ends_with(".rs") {
            content.split("#[cfg(test)]").next().unwrap_or(&content)
        } else {
            &content
        };
        for token in forbidden_tokens {
            assert!(
                !prod_slice.contains(token),
                "forbidden token `{token}` found in production file `{rel_s}`"
            );
        }
    }

    // 5. Verify Cargo DAG & path dependencies stay strictly inside workspace root.
    let mut crate_dirs = Vec::new();
    for entry in std::fs::read_dir(root.join("crates")).unwrap() {
        let p = entry.unwrap().path();
        if p.join("Cargo.toml").is_file() {
            crate_dirs.push(p);
        }
    }
    let tauri_dir = root.join("apps/desktop/src-tauri");
    if tauri_dir.join("Cargo.toml").is_file() {
        crate_dirs.push(tauri_dir);
    }
    for crate_dir in crate_dirs {
        let crate_name = crate_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let toml_text = std::fs::read_to_string(crate_dir.join("Cargo.toml")).unwrap();
        for (dep, path_opt) in parse_cargo_deps_and_paths(&toml_text) {
            if crate_name.starts_with("os-") && crate_name != "os-app" {
                assert!(
                    !dep.starts_with("studio-") && dep != "os-app",
                    "DAG violation: `{crate_name}` depends on `{dep}`"
                );
            }
            if let Some(rel_dep_path) = path_opt {
                let dep_path = crate_dir.join(&rel_dep_path);
                assert!(
                    dep_path.is_dir(),
                    "path dependency `{dep}` in `{crate_name}` missing directory `{}`",
                    dep_path.display()
                );
                let canon_dep = dep_path.canonicalize().unwrap();
                let canon_root = root.canonicalize().unwrap();
                assert!(
                    canon_dep.starts_with(&canon_root),
                    "path dependency `{dep}` in `{crate_name}` escapes repository root"
                );
                assert_no_reparse_segment(&dep_path);
                assert!(
                    !Path::new(&rel_dep_path)
                        .components()
                        .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir)),
                    "path dependency `{dep}` in `{crate_name}` must be relative"
                );
            }
        }
    }

    // 6. Lockfile hygiene across Cargo and npm workspaces.
    assert!(root.join("Cargo.lock").is_file(), "Cargo.lock must exist");
    assert!(
        root.join("package-lock.json").is_file(),
        "package-lock.json must exist"
    );
    for manifest_rel in [
        "Cargo.toml",
        "Cargo.lock",
        "package.json",
        "package-lock.json",
        "apps/web/package.json",
        "apps/desktop/package.json",
        "workers/video-node/package.json",
    ] {
        let text = std::fs::read_to_string(root.join(manifest_rel)).unwrap();
        assert!(
            !text.contains("@deepseek-ai/"),
            "forbidden @deepseek-ai dependency in `{manifest_rel}`"
        );
        assert!(
            !text.contains("cordis"),
            "forbidden cordis dependency in `{manifest_rel}`"
        );
    }
}

#[test]
fn startup_path_validation_and_db_open_fail_before_creating_dirs_on_reparse_or_overlap() {
    let base = temp_dir("startup-guard");
    let data_dir = base.join("data");
    let db_path = data_dir.join("meridian.db");
    let wt_default = data_dir.join("worktrees");

    assert!(validate_startup_paths(&db_path, &data_dir, &wt_default).is_ok());
    assert!(MeridianApp::validate_startup_paths(&db_path, &data_dir, &wt_default).is_ok());

    // Overlapping roots rejected without creating data_dir.
    assert!(validate_startup_paths(&db_path, &data_dir, &data_dir).is_err());
    assert!(validate_startup_paths(&db_path, &data_dir, &data_dir.join("custom")).is_err());
    assert!(!data_dir.exists());

    // Relative DB path rejected before creating dirs or opening SQLite.
    let rel_db = Path::new("relative_nonexistent/meridian.db");
    assert!(OsDb::open(&DbConfig::file(rel_db)).is_err());
    assert!(OsDb::open_read_only_existing(rel_db).is_err());
    assert!(!Path::new("relative_nonexistent").exists());

    let real = base.join("real");
    std::fs::create_dir_all(&real).unwrap();
    let link = base.join("link_root");
    if create_junction_or_dir_link(&real, &link) {
        let linked_db = link.join("nested").join("meridian.db");
        assert!(OsDb::open(&DbConfig::file(&linked_db)).is_err());
        assert!(!link.join("nested").exists());
        let _ = std::fs::remove_dir(&link);
    }

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn cleanup_session_relocation_and_attention_outbox_quarantine_end_to_end() {
    let base = temp_dir("e2e");
    let db_path = base.join("os.sqlite");
    let data_v1 = base.join("data_v1");
    let data_v2 = base.join("data_v2");
    let wt = base.join("wt");
    let ws_root = base.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();

    let app = MeridianApp::open_at(
        db_path.clone(),
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data_v1.clone()),
            worktree_root: Some(wt.clone()),
            ..Default::default()
        },
    )
    .unwrap();

    app.register_workspace("video", ws_root.to_str().unwrap(), None)
        .await
        .unwrap();
    let ws_id = app.get_bootstrap_state().await.unwrap().workspaces[0]
        .id
        .clone();
    let thr = app
        .create_thread(CreateThreadSpec {
            workspace_id: ws_id.clone(),
            studio_id: "video".into(),
            role_id: "director".into(),
            title: "Integration test".into(),
            employee_id: None,
            parent_thread_id: None,
            track: ExecutionTrack::Native {
                pool_id: "api".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            },
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();

    // Exercise attention outbox peek -> ack / quarantine preserving siblings.
    let tid = thr.thread_id.clone();
    app.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO attention_queue
                 (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
                 VALUES
                 ('int-bad', 'video', ?1, ?2, 'approval', 1, 'bad', '{bad', 'pending', 1),
                 ('int-good', 'video', ?1, ?2, 'approval', 1, 'good', '{\"ok\":true}', 'pending', 2)",
                params![ws_id, tid],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let entries = app.peek_attention_updates().await.unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries[0].item.is_err());
    assert!(entries[1].item.is_ok());
    app.quarantine_attention_update(
        entries[0].seq,
        &entries[0].attention_id,
        entries[0].item.as_ref().unwrap_err(),
    )
    .await
    .unwrap();
    app.ack_attention_updates(&[entries[1].seq]).await.unwrap();
    assert!(app.peek_attention_updates().await.unwrap().is_empty());

    // Mark pending attention items resolved so the thread is eligible for cleanup.
    app.db()
        .write_async(|tx| {
            tx.execute(
                "UPDATE attention_queue SET status = 'resolved', resolved_at_ms = 3 WHERE id IN ('int-bad', 'int-good')",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    // Queue cleanup via execute_session_cleanup, then force a pending retry at relocated data_v2.
    let cleanup = app
        .execute_session_cleanup(ExecuteCleanupRequest {
            thread_ids: vec![thr.thread_id.clone()],
            preserve_ledger: false,
        })
        .await
        .unwrap();
    assert_eq!(cleanup.deleted_threads, 1);

    let cap_v2 = data_v2.join("browser_captures").join(&thr.thread_id);
    std::fs::create_dir_all(&cap_v2).unwrap();
    std::fs::write(cap_v2.join("shot.png"), b"png").unwrap();
    app.db()
        .write_async({
            let tid = thr.thread_id.clone();
            move |tx| {
                tx.execute(
                    "UPDATE cleanup_jobs SET status = 'pending' WHERE thread_id = ?1",
                    [tid],
                )?;
                Ok(())
            }
        })
        .await
        .unwrap();
    let _ = app.shutdown().await;
    drop(app);

    let reopened = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data_v2.clone()),
            worktree_root: Some(wt),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!cap_v2.exists(), "relocated capture dir must be removed");
    let _ = reopened.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}
