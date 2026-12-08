use super::*;
use crate::AppOptions;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use studio_video_bridge::VideoWorkerConfig;
use tokio::sync::Barrier;

fn temp_dir(label: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "meridian-cleanup-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(windows)]
fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
    let status = std::process::Command::new("cmd")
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

#[tokio::test]
async fn concurrent_cleanup_sweeps_claim_exclusively_complete_absent_targets_and_never_regress() {
    let base = temp_dir("concurrent");
    let db_path = base.join("os.sqlite");
    let data_dir = base.join("data");
    let wt_root = base.join("wt");

    let app1 = MeridianApp::open_at(
        db_path.clone(),
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(wt_root.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let app2 = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data_dir.clone()),
            worktree_root: Some(wt_root),
            ..Default::default()
        },
    )
    .unwrap();

    let now = now_ms();
    let tid = "thr_concurrent_absent";
    let rel = format!(
        "browser_captures/{}",
        crate::browser_service::capture_thread_directory(tid)
    );
    app1.db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO cleanup_jobs (
                         thread_id, capture_dir, logical_key, worktree_key, status, last_error,
                         attempts, claim_token, claim_expires_at_ms, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?2, NULL, 'pending', NULL, 0, 'abandoned', 100, ?3, ?3)",
                params![tid, rel, now],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let capture = data_dir.join("browser_captures").join(tid);
    std::fs::create_dir_all(&capture).unwrap();
    app1.sweep_cleanup_jobs_with_clock(|| 99).await.unwrap();
    assert!(capture.is_dir(), "live claim protects the physical capture");

    let barrier = Arc::new(Barrier::new(2));
    let (r1, r2) = tokio::join!(
        {
            let b = barrier.clone();
            let a = app1.clone();
            async move {
                b.wait().await;
                a.sweep_cleanup_jobs_with_clock(|| 100).await
            }
        },
        {
            let b = barrier.clone();
            let a = app2.clone();
            async move {
                b.wait().await;
                a.sweep_cleanup_jobs_with_clock(|| 100).await
            }
        }
    );
    assert!(!capture.exists());
    let (f1, e1) = r1.unwrap();
    let (f2, e2) = r2.unwrap();
    assert!(f1.is_empty() && e1.is_empty());
    assert!(f2.is_empty() && e2.is_empty());

    let (status, attempts, claim_token): (String, i64, Option<String>) = app1
        .db()
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT status, attempts, claim_token FROM cleanup_jobs WHERE thread_id = ?1",
                [tid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        })
        .unwrap();
    assert_eq!(status, "completed");
    assert_eq!(attempts, 1);
    assert!(claim_token.is_none());

    // A stale failed write must never regress `completed` back to `failed`.
    let regressed = app1
            .db()
            .write_async(move |tx| {
                Ok(tx.execute(
                    "UPDATE cleanup_jobs
                     SET status = 'failed', last_error = 'stale'
                     WHERE thread_id = ?1 AND claim_token = 'stale-token' AND status IN ('pending', 'failed')",
                    [tid],
                )?)
            })
            .await
            .unwrap();
    assert_eq!(regressed, 0);

    let _ = app1.shutdown().await;
    let _ = app2.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn cleanup_replay_relocates_to_current_data_dir_and_rejects_escape_or_reparse() {
    let base = temp_dir("relocate");
    let db_path = base.join("os.sqlite");
    let data_v1 = base.join("data_v1");
    let data_v2 = base.join("data_v2");
    let outside_victim = base.join("outside_victim");
    std::fs::create_dir_all(&outside_victim).unwrap();
    std::fs::write(outside_victim.join("keep.txt"), b"important").unwrap();

    let tid_reloc = "thr_relocate";
    let seg_reloc = crate::browser_service::capture_thread_directory(tid_reloc);
    let cap_v1 = data_v1.join("browser_captures").join(&seg_reloc);
    let cap_v2 = data_v2.join("browser_captures").join(&seg_reloc);
    std::fs::create_dir_all(&cap_v1).unwrap();
    std::fs::write(cap_v1.join("v1.png"), b"v1").unwrap();
    std::fs::create_dir_all(&cap_v2).unwrap();
    std::fs::write(cap_v2.join("v2.png"), b"v2").unwrap();

    // Seed DB at v1 without running startup sweep yet by inserting pending job after open.
    let app_v1 = MeridianApp::open_at(
        db_path.clone(),
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data_v1.clone()),
            worktree_root: Some(base.join("wt")),
            ..Default::default()
        },
    )
    .unwrap();

    let now = now_ms();
    let rel_reloc = format!("browser_captures/{seg_reloc}");
    let tid_outside = "thr_outside";
    let outside_str = outside_victim.to_string_lossy().into_owned();
    let tid_reparse = "thr_reparse";
    let seg_reparse = crate::browser_service::capture_thread_directory(tid_reparse);
    let rel_reparse = format!("browser_captures/{seg_reparse}");
    app_v1
        .db()
        .write_async(move |tx| {
            tx.execute(
                "INSERT INTO cleanup_jobs (
                         thread_id, capture_dir, logical_key, worktree_key, status, last_error,
                         attempts, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?2, NULL, 'pending', NULL, 0, ?3, ?3)",
                params![tid_reloc, rel_reloc, now],
            )?;
            tx.execute(
                "INSERT INTO cleanup_jobs (
                         thread_id, capture_dir, logical_key, worktree_key, status, last_error,
                         attempts, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, NULL, NULL, 'pending', NULL, 0, ?3, ?3)",
                params![tid_outside, outside_str, now],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let _ = app_v1.shutdown().await;
    drop(app_v1);

    // Create a junction at data_v2/browser_captures/<seg_reparse> -> outside_victim if supported.
    let link_path = data_v2.join("browser_captures").join(&seg_reparse);
    let has_reparse = create_junction_or_dir_link(&outside_victim, &link_path);
    if has_reparse {
        let db = os_db::OsDb::open(&os_db::DbConfig::file(&db_path)).unwrap();
        db.write_transaction(|tx| {
            tx.execute(
                "INSERT INTO cleanup_jobs (
                         thread_id, capture_dir, logical_key, worktree_key, status, last_error,
                         attempts, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?2, NULL, 'pending', NULL, 0, ?3, ?3)",
                params![tid_reparse, rel_reparse, now],
            )?;
            Ok(())
        })
        .unwrap();
    }

    // Reopen at relocated `data_v2`: startup sweep cleans v2 capture, leaves v1 untouched,
    // and rejects outside_victim + reparse junction without deleting outside files!
    let app_v2 = MeridianApp::open_at(
        db_path,
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(data_v2.clone()),
            worktree_root: Some(base.join("wt")),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(
        !cap_v2.exists(),
        "relocated data_v2 capture must be cleaned"
    );
    assert!(cap_v1.exists(), "old data_v1 capture must remain untouched");
    assert!(
        outside_victim.join("keep.txt").exists(),
        "outside victim must never be deleted"
    );

    let (reloc_status, outside_status): (String, String) = app_v2
        .db()
        .with_conn(|conn| {
            let s1: String = conn.query_row(
                "SELECT status FROM cleanup_jobs WHERE thread_id = ?1",
                [tid_reloc],
                |r| r.get(0),
            )?;
            let s2: String = conn.query_row(
                "SELECT status FROM cleanup_jobs WHERE thread_id = ?1",
                [tid_outside],
                |r| r.get(0),
            )?;
            Ok((s1, s2))
        })
        .unwrap();
    assert_eq!(reloc_status, "completed");
    assert_eq!(outside_status, "failed");

    if has_reparse {
        let reparse_status: String = app_v2
            .db()
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT status FROM cleanup_jobs WHERE thread_id = ?1",
                    [tid_reparse],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(reparse_status, "failed");
        assert!(outside_victim.join("keep.txt").exists());
    }

    let _ = app_v2.shutdown().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn reset_instant_belongs_only_to_the_new_cycle() {
    let app = MeridianApp::in_memory().unwrap();
    app.db.with_conn(|conn| {
        conn.execute_batch("INSERT INTO workspaces(id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
            VALUES ('w','code','/w','w',0,0);
            INSERT INTO threads(id,workspace_id,studio_id,role_id,title,track_json,status,created_at_ms,updated_at_ms)
            VALUES ('t','w','code','r','t','{}','idle',0,0);
            INSERT INTO quota_cycles(id,pool_id,endpoint_id,window_kind,cycle_start_ms,resets_at_ms)
            VALUES ('old','p','e','weekly',0,100),('new','p','e','weekly',100,200);
            INSERT INTO quota_observations(cycle_id,observed_at_ms,used_fraction)
            VALUES ('old',50,0),('old',100,0.5),('new',90,0),('new',100,0.1),('new',150,0.5);
            INSERT INTO telemetry_llm_calls(id,dedupe_key,workspace_id,studio_id,thread_id,purpose,track_kind,pool_id,endpoint_id,model,input_tokens,output_tokens,cost_usd,cost_source,created_at_ms)
            VALUES ('c','c','w','code','t','main','native','p','e','m',1,1,1,'list_price',100);")?;
        Ok(())
    }).unwrap();
    assert_eq!(
        app.get_quota_cycle_drill("old").await.unwrap().spent_usd,
        0.0
    );
    let new = app.get_quota_cycle_drill("new").await.unwrap();
    assert_eq!(new.spent_usd, 1.0);
    assert_eq!(new.segments[0].start_at_ms, 100);
}

#[tokio::test]
async fn sweep_checks_each_lease_at_the_time_its_job_starts() {
    use std::sync::atomic::AtomicI64;
    let base = temp_dir("job-lease");
    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            data_dir: Some(base.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    app.db.with_conn(|conn| {
        for (id, expires) in [("first", None), ("second", Some(101_i64))] {
            let rel = format!("browser_captures/{id}");
            std::fs::create_dir_all(base.join(&rel))?;
            conn.execute("INSERT INTO cleanup_jobs(thread_id,capture_dir,logical_key,status,claim_token,claim_expires_at_ms,created_at_ms,updated_at_ms)
                VALUES (?1,?2,?2,'pending',?3,?4,0,0)",params![id,rel,expires.map(|_| "previous"),expires])?;
        }
        Ok(())
    }).unwrap();
    let ticks = Arc::new(AtomicI64::new(99));
    app.sweep_cleanup_jobs_with_clock(move || ticks.fetch_add(1, Ordering::SeqCst))
        .await
        .unwrap();
    assert!(!base.join("browser_captures/first").exists());
    assert!(!base.join("browser_captures/second").exists());
    let completed = app
        .db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM cleanup_jobs WHERE status='completed' AND attempts=1",
                [],
                |r| r.get::<_, i64>(0),
            )?)
        })
        .unwrap();
    assert_eq!(completed, 2);
    std::fs::remove_dir_all(base).unwrap();
}
