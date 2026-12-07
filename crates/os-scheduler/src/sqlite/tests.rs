use super::*;
use crate::{
    CanaryPolicy, CanaryStatus, Department, DeptTicket, DigestCategory, QaVerdict, TicketError,
    TicketPriority, TicketState, TicketStore, VideoQaMetrics,
};
use os_db::{Account, ContentCalendarSlot, DbConfig};
use serde_json::json;
use std::sync::{Arc, Barrier};

const METHOD: &str = "mcn-short-video-v1";

fn account(db: &OsDb, id: &str, cap: f64) {
    db.insert_account(&Account {
        account_id: id.into(),
        name: id.into(),
        platform: "video".into(),
        workspace_id: None,
        profile_tier: None,
        daily_budget_usd: cap,
        monthly_budget_usd: 50.0,
        spent_today_usd: 0.0,
        spent_month_usd: 0.0,
        circuit_broken: false,
        circuit_reason: None,
        status: "active".into(),
        created_at: 1,
        updated_at: 1,
    })
    .unwrap();
}

fn ticket(id: &str, deadline: i64) -> DeptTicket {
    DeptTicket::new(
        id,
        Department::Research,
        Department::Video,
        "a",
        "Topic",
        deadline,
        1,
    )
}

fn metrics(id: &str) -> VideoQaMetrics {
    VideoQaMetrics {
        deliverable_id: id.into(),
        hook_quality_score: 1.0,
        integrated_lufs: -15.0,
        black_frame_ratio: 0.0,
        subtitle_coverage: 1.0,
        actual_width: 720,
        actual_height: 1280,
        expected_width: 720,
        expected_height: 1280,
        detected_banned_metadata: vec![],
        metadata_unchecked: false,
        probe_resolution_ok: None,
        is_new_method_trial: false,
        cost_usd: None,
        max_cost_usd: None,
    }
}

#[test]
fn tickets_round_trip_scheduler_fields_and_plain_dao_rows() {
    let db = OsDb::open_in_memory().unwrap();
    account(&db, "a", 10.0);
    let store = SqliteTicketStore::new(db.clone());
    let mut t = ticket("handoff", 10);
    t.payload_json = json!({"_meridian_ticket_v1": "caller's value", "payload": [1,2]});
    t.method_id = Some(METHOD.into());
    t.deliverable_id = Some("episode".into());
    t.reason = Some("second cut".into());
    t.rework_count = 2;
    store.insert(t.clone()).unwrap();
    assert!(matches!(
        store.insert(t.clone()),
        Err(TicketError::DuplicateTicket(_))
    ));
    let observed = t.clone();
    t.claim("worker-not-a-thread", 3).unwrap();
    t = store.update(&observed, t).unwrap();
    assert_eq!(store.get("handoff").unwrap(), Some(t.clone()));
    let observed = t.clone();
    t.payload_json = json!({"handoff_kind":"video_to_qa", "deliverable_id":"episode"});
    t = store.update(&observed, t).unwrap();
    let row = db.dept_ticket("handoff").unwrap().unwrap();
    let payload: serde_json::Value = serde_json::from_str(&row.payload_json).unwrap();
    assert_eq!(payload["handoff_kind"], "video_to_qa");
    assert_eq!(row.status, "claimed");
    assert_eq!(row.assigned_thread_id, None);
    db.save_dept_ticket(
        &os_db::DeptTicket {
            ticket_id: "legacy".into(),
            account_id: None,
            priority: 0,
            status: "closed".into(),
            payload_json: r#"{"brief":true}"#.into(),
            ..row
        },
        None,
    )
    .unwrap();
    let old = store.get("legacy").unwrap().unwrap();
    assert_eq!(
        (old.state, old.account_id, old.priority),
        (TicketState::Completed, None, TicketPriority::Normal)
    );
    assert_eq!(old.payload_json, json!({"brief":true}));
    assert_eq!(
        store
            .list_for_dept(Department::Video, &[TicketState::Claimed])
            .unwrap(),
        [t]
    );
    assert_eq!(store.list_all().unwrap().len(), 2);
    let mut queued = db.dept_ticket("legacy").unwrap().unwrap();
    queued.status = "queued".into();
    queued.priority = i64::MAX;
    db.save_dept_ticket(&queued, Some(("closed", queued.updated_at)))
        .unwrap();
    let claimed = store
        .claim_next(Department::Video, "qa", 10)
        .unwrap()
        .unwrap();
    assert_eq!(claimed.priority, TicketPriority::Urgent);
    assert_eq!(
        db.dept_ticket("legacy").unwrap().unwrap().priority,
        i64::MAX
    );
    assert!(store.get("missing").unwrap().is_none());
    assert!(matches!(
        store.update(&ticket("missing", 5), ticket("missing", 5)),
        Err(TicketError::NotFound(_))
    ));
    let mut invalid = ticket("bad-fk", 5);
    invalid.account_id = Some("missing".into());
    assert!(matches!(store.insert(invalid), Err(TicketError::Store(_))));
}

fn file_database(test: &str) -> DbConfig {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    DbConfig::file(
        std::env::temp_dir().join(format!("meridian-{test}-{}-{stamp}.db", std::process::id())),
    )
}

#[test]
fn independent_connections_claim_once_in_sla_order() {
    let cfg = file_database("ticket-claim");
    let db = OsDb::open(&cfg).unwrap();
    account(&db, "a", 10.0);
    let store = SqliteTicketStore::new(db);
    let mut urgent = ticket("urgent", 100);
    urgent.priority = TicketPriority::Urgent;
    store.insert(urgent).unwrap();
    store.insert(ticket("overdue", 2)).unwrap();
    assert_eq!(
        store
            .claim_next(Department::Video, "first", 10)
            .unwrap()
            .unwrap()
            .id,
        "overdue"
    );
    let other = SqliteTicketStore::new(OsDb::open(&cfg).unwrap());
    let start = Arc::new(Barrier::new(2));
    let handles = [store, other]
        .into_iter()
        .map(|s| {
            let start = start.clone();
            std::thread::spawn(move || {
                start.wait();
                s.claim_next(Department::Video, "worker", 10)
                    .unwrap()
                    .map(|t| t.id)
            })
        })
        .collect::<Vec<_>>();
    let claimed: Vec<_> = handles
        .into_iter()
        .filter_map(|h| h.join().unwrap())
        .collect();
    assert_eq!(claimed, ["urgent"]);
    let reopened = OsDb::open(&cfg).unwrap();
    assert_eq!(
        reopened
            .list_dept_tickets("video", "claimed")
            .unwrap()
            .len(),
        2
    );
    drop(reopened);
    std::fs::remove_file(cfg.path).unwrap();
}

#[test]
fn competing_ticket_saves_cannot_reopen_or_replace_a_claim() {
    let cfg = file_database("stale-ticket");
    let a = OsDb::open(&cfg).unwrap();
    let b = OsDb::open(&cfg).unwrap();
    account(&a, "a", 10.0);
    let first = SqliteTicketStore::new(a.clone());
    let second = SqliteTicketStore::new(b.clone());
    first.insert(ticket("race", 10)).unwrap();
    let raw = b.dept_ticket("race").unwrap().unwrap();
    let stale = second.get("race").unwrap().unwrap();
    let start = Barrier::new(2);
    let race = |store: &SqliteTicketStore, worker: &str| {
        let observed = store.get("race").unwrap().unwrap();
        let mut edited = observed.clone();
        edited.claim(worker, 1).unwrap();
        start.wait();
        store.update(&observed, edited)
    };
    let (left, right) = std::thread::scope(|s| {
        let other = s.spawn(|| race(&second, "two"));
        (race(&first, "one"), other.join().unwrap())
    });
    let winner = match (left, right) {
        (Ok(t), Err(TicketError::Conflict(_))) | (Err(TicketError::Conflict(_)), Ok(t)) => t,
        outcomes => panic!("unexpected ticket saves {outcomes:?}"),
    };
    assert!(matches!(
        second.update(&stale, stale.clone()),
        Err(TicketError::Conflict(_))
    ));
    assert!(matches!(
        b.save_dept_ticket(&raw, Some((&raw.status, raw.updated_at))),
        Err(os_db::DbError::Conflict(_))
    ));
    assert!(
        second
            .claim_next(Department::Video, "three", 1)
            .unwrap()
            .is_none()
    );
    let mut edit = winner.clone();
    edit.title = "edited".into();
    let saved = first.update(&winner, edit).unwrap();
    assert!(saved.updated_at_ms > winner.updated_at_ms);
    assert!(matches!(
        second.update(&winner, winner.clone()),
        Err(TicketError::Conflict(_))
    ));
    assert_eq!(second.get("race").unwrap(), Some(saved));
    drop((a, b, first, second));
    std::fs::remove_file(cfg.path).unwrap();
}

#[test]
fn scheduled_dispatch_uses_its_utc_tick_for_daily_and_monthly_rollover() {
    const FEBRUARY: i64 = 31 * 86_400_000;
    let db = OsDb::open_in_memory().unwrap();
    account(&db, "a", 1.0);
    db.update_account_budget("a", FEBRUARY - 1, |_| {
        Some(os_db::AccountBudgetUpdate {
            spent_today_usd: 1.0,
            spent_month_usd: 50.0,
            circuit_reason: Some("daily and monthly budget reached for account a".into()),
        })
    })
    .unwrap();
    db.save_scheduled_job(&ScheduledJob {
        job_id: "monthly".into(),
        name: "job".into(),
        dept: "video".into(),
        cron_expr: "* * * * *".into(),
        method_id: None,
        account_id: Some("a".into()),
        enabled: true,
        last_run_at: None,
        next_run_at: Some(FEBRUARY - 1),
        created_at: 1,
    })
    .unwrap();
    let scheduler = SqliteScheduler::new(db.clone());
    assert!(
        scheduler
            .claim_due_dispatch(FEBRUARY - 1)
            .unwrap()
            .is_none()
    );
    let (claimed, dispatch) = scheduler.claim_due_dispatch(FEBRUARY).unwrap().unwrap();
    assert_eq!(claimed.job_id, "monthly");
    assert!(
        scheduler
            .ack_dispatched_job_at(&dispatch.dispatch_id, FEBRUARY + 10)
            .unwrap()
    );
    let rolled = db.account("a").unwrap().unwrap();
    assert_eq!((rolled.spent_today_usd, rolled.spent_month_usd), (0.0, 0.0));
    assert!(!rolled.circuit_broken);
    assert_eq!(rolled.updated_at, FEBRUARY);
}

#[test]
fn due_jobs_respect_utc_cron_and_governance_budget_before_advancing() {
    let db = OsDb::open_in_memory().unwrap();
    account(&db, "a", 0.0);
    let scheduler = SqliteScheduler::new(db.clone());
    let job = ScheduledJob {
        job_id: "a-frozen".into(),
        name: "brief".into(),
        dept: "research".into(),
        cron_expr: "*/5 * * * *".into(),
        method_id: Some(METHOD.into()),
        account_id: Some("a".into()),
        enabled: true,
        last_run_at: None,
        next_run_at: None,
        created_at: 0,
    };
    scheduler.schedule_job(job.clone(), 123).unwrap();
    scheduler
        .schedule_job(
            ScheduledJob {
                job_id: "ready".into(),
                account_id: None,
                ..job.clone()
            },
            123,
        )
        .unwrap();
    assert!(scheduler.claim_due_dispatch(299_999).unwrap().is_none());
    let (claimed, dispatch) = scheduler.claim_due_dispatch(601_000).unwrap().unwrap();
    assert_eq!(claimed.job_id, "ready");
    assert!(
        scheduler
            .ack_dispatched_job_at(&dispatch.dispatch_id, 601_050)
            .unwrap()
    );
    assert!(scheduler.claim_due_dispatch(601_000).unwrap().is_none());
    let ready = db.scheduled_job("ready").unwrap().unwrap();
    assert_eq!(
        (ready.last_run_at, ready.next_run_at),
        (Some(601_000), Some(900_000))
    );
    assert!(db.account("a").unwrap().unwrap().circuit_broken);
    assert_eq!(
        db.scheduled_job("a-frozen").unwrap().unwrap().next_run_at,
        Some(300_000)
    );
    assert!(
        scheduler
            .schedule_job(
                ScheduledJob {
                    cron_expr: "bad".into(),
                    ..job.clone()
                },
                0
            )
            .is_err()
    );
    assert!(scheduler.schedule_job(job, i64::MAX).is_err());
}

#[test]
fn digest_reads_real_tickets_slots_budgets_and_only_current_qa_failures() {
    let db = OsDb::open_in_memory().unwrap();
    account(&db, "a", 0.0);
    let scheduler = SqliteScheduler::new(db.clone());
    scheduler.tickets().insert(ticket("late", 10)).unwrap();
    db.save_content_slot(&ContentCalendarSlot {
        slot_id: "slot".into(),
        account_id: "a".into(),
        method_id: Some(METHOD.into()),
        title: "Late slot".into(),
        scheduled_for: 5,
        status: "planned".into(),
        thread_id: None,
        created_at: 1,
        updated_at: 1,
    })
    .unwrap();
    let run = QaRun {
        run_id: "run",
        account_id: None,
        method_id: METHOD,
        method_version: 1,
    };
    let mut evidence = metrics("video");
    evidence.actual_height = 0;
    let failed = scheduler.record_qa("first", &run, &evidence, 20).unwrap();
    assert_eq!(failed.verdict, QaVerdict::EscalateCeo);
    assert_eq!(
        scheduler.record_qa("first", &run, &evidence, 21).unwrap(),
        failed
    );
    let digest = scheduler.ceo_digest(50).unwrap();
    assert_eq!(digest.llm_tokens_used, 0);
    let categories: Vec<_> = digest.attention_items.iter().map(|i| i.category).collect();
    assert_eq!(
        categories,
        [
            DigestCategory::BudgetCircuitBreak,
            DigestCategory::QaEscalation,
            DigestCategory::TicketOverdue,
            DigestCategory::ContentSlotOverdue
        ]
    );
    assert!(digest.attention_items[1].account_id.is_none());
    let clean = metrics("video");
    assert!(matches!(
        scheduler.record_qa("first", &run, &clean, 30),
        Err(OsError::Conflict(_))
    ));
    // Same millisecond and lexically smaller ID. The later observation clears the failure.
    let passed = scheduler.record_qa("corrected", &run, &clean, 20).unwrap();
    assert_eq!(db.qa_reports_for_run("run").unwrap().len(), 2);
    assert_eq!(scheduler.latest_qa_report(&run).unwrap(), Some(passed));
    assert!(
        scheduler
            .latest_qa_report(&QaRun {
                method_version: 2,
                ..run
            })
            .unwrap()
            .is_none()
    );
    assert_eq!(scheduler.ceo_digest(50).unwrap().attention_items.len(), 3);
}

#[test]
fn stored_canary_version_gates_release_and_records_a_rollback_recommendation() {
    let db = OsDb::open_in_memory().unwrap();
    let mut snapshot = db.sop_method_version(METHOD, 1).unwrap().unwrap();
    let mut definition: serde_json::Value =
        serde_json::from_str(&snapshot.definition_json).unwrap();
    definition["version"] = json!(2);
    snapshot.definition_json = definition.to_string();
    snapshot.version_id = format!("{METHOD}:v2");
    snapshot.version_num = 2;
    snapshot.canary_state = "canary".into();
    db.insert_sop_method_version(&snapshot).unwrap();
    let scheduler = SqliteScheduler::new(db.clone());
    let mut evidence = metrics("cut");
    evidence.actual_width = 0;
    for run_id in ["a", "b"] {
        let run = QaRun {
            run_id,
            account_id: None,
            method_id: METHOD,
            method_version: 2,
        };
        let report = scheduler.record_qa(run_id, &run, &evidence, 1).unwrap();
        assert!(
            report
                .failure_reasons
                .iter()
                .any(|r| r.code == crate::QaCheckCode::NewMethodTrialRequiresCeo)
        );
    }
    let outcome = scheduler
        .canary_outcome(METHOD, 1, 2, CanaryPolicy::default(), &[])
        .unwrap();
    assert_eq!(
        (outcome.status(), outcome.failure_count()),
        (CanaryStatus::RolledBack, 2)
    );
    assert_eq!(db.sop_method(METHOD).unwrap().unwrap().version, 1);
}

#[test]
fn canary_replays_versioned_distinct_trial_runs_without_changing_sop_history() {
    let cfg = file_database("canary-replay");
    let db = OsDb::open(&cfg).unwrap();
    account(&db, "a", 10.0);
    account(&db, "b", 10.0);
    let mut body: serde_json::Value =
        serde_json::from_str(&db.sop_method(METHOD).unwrap().unwrap().method_json).unwrap();
    body["version"] = json!(2);
    os_governance::publish_method_version(&db, &body, "trial", "tester").unwrap();
    let snapshots = db.list_sop_method_versions(METHOD).unwrap();
    let scheduler = SqliteScheduler::new(db.clone());
    let mut evidence = metrics("episode");
    evidence.is_new_method_trial = true;
    for (index, (id, run, version)) in [
        ("1", "r1", 2),
        ("2", "r1", 2),
        ("3", "r2", 2),
        ("4", "r3", 1),
    ]
    .into_iter()
    .enumerate()
    {
        let run = QaRun {
            run_id: run,
            account_id: Some("a"),
            method_id: METHOD,
            method_version: version,
        };
        assert_eq!(
            scheduler
                .record_qa(id, &run, &evidence, index as i64)
                .unwrap()
                .verdict,
            QaVerdict::EscalateCeo
        );
    }
    let guard = || {
        SqliteScheduler::new(db.clone())
            .canary_outcome(METHOD, 1, 2, CanaryPolicy::default(), &["a".into()])
            .unwrap()
    };
    assert_eq!(
        (guard().status(), guard().trial_run_count()),
        (CanaryStatus::Active, 2)
    );
    // A report from a second account for the same run does not consume another slot.
    scheduler
        .record_qa(
            "other-account",
            &QaRun {
                run_id: "r3",
                account_id: Some("b"),
                method_id: METHOD,
                method_version: 1,
            },
            &evidence,
            4,
        )
        .unwrap();
    let candidates = [(METHOD.to_owned(), 0, 1), (METHOD.to_owned(), 1, 2)];
    let progress = scheduler.active_canary_trials(&candidates).unwrap();
    assert_eq!(progress[&(METHOD.to_owned(), 1)], 2);
    assert_eq!(progress[&(METHOD.to_owned(), 2)], 1);
    db.with_conn(|conn| {
        conn.execute("INSERT INTO workspaces(id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
                      VALUES ('launches','video_studio','/launches','launches',0,0)", [])?;
        conn.execute("INSERT INTO playbook_runs(id,workspace_id,method_id,version,step_id)
                      VALUES ('r1','launches',?1,2,'entry'),('pending','launches',?1,2,'entry')", [METHOD])?;
        Ok(())
    }).unwrap();
    // r1 already has QA. Only the pending launch consumes another slot.
    assert_eq!(
        scheduler.active_canary_trials(&candidates).unwrap()[&(METHOD.to_owned(), 2)],
        0
    );
    scheduler
        .record_qa(
            "5",
            &QaRun {
                run_id: "r3",
                account_id: Some("a"),
                method_id: METHOD,
                method_version: 2,
            },
            &evidence,
            5,
        )
        .unwrap();
    assert_eq!(
        (guard().status(), guard().success_count()),
        (CanaryStatus::Promoted, 3)
    );
    assert!(
        !scheduler
            .active_canary_trials(&candidates)
            .unwrap()
            .contains_key(&(METHOD.to_owned(), 2))
    );
    assert_eq!(db.list_sop_method_versions(METHOD).unwrap(), snapshots);
    assert_eq!(
        scheduler
            .canary_outcome(METHOD, 1, 2, CanaryPolicy::default(), &["other".into()])
            .unwrap()
            .trial_run_count(),
        0
    );
    drop(scheduler);
    drop(db);
    let reopened = SqliteScheduler::new(OsDb::open(&cfg).unwrap());
    assert_eq!(
        reopened
            .canary_outcome(METHOD, 1, 2, CanaryPolicy::default(), &[])
            .unwrap()
            .status(),
        CanaryStatus::Promoted
    );
    drop(reopened);
    std::fs::remove_file(cfg.path).unwrap();
}

#[test]
fn claim_due_job_writes_pending_dispatch_atomically_and_recovers_before_ack() {
    let cfg = file_database("scheduler-dispatch-recovery");
    let db = OsDb::open(&cfg).unwrap();
    let scheduler = SqliteScheduler::new(db.clone());
    scheduler
        .schedule_job(
            ScheduledJob {
                job_id: "daily-brief".into(),
                name: "Daily Brief".into(),
                dept: "research".into(),
                cron_expr: "*/5 * * * *".into(),
                method_id: Some(METHOD.into()),
                account_id: None,
                enabled: true,
                last_run_at: None,
                next_run_at: None,
                created_at: 0,
            },
            0,
        )
        .unwrap();

    // Claiming at 300_000 advances `next_run_at` to 600_000 AND inserts a `pending` dispatch.
    let (claimed, dispatch) = scheduler.claim_due_dispatch(300_000).unwrap().unwrap();
    assert_eq!(claimed.job_id, "daily-brief");
    assert_eq!(claimed.next_run_at, Some(300_000));
    assert_eq!(dispatch.status, "pending");
    let updated_job = db.scheduled_job("daily-brief").unwrap().unwrap();
    assert_eq!(updated_job.next_run_at, Some(600_000));

    // Simulate process crash before ack: drop scheduler & db, reopen from disk.
    drop(scheduler);
    drop(db);

    let reopened_db = OsDb::open(&cfg).unwrap();
    let recovered_scheduler = SqliteScheduler::new(reopened_db);
    let unacked = recovered_scheduler.list_unacked_dispatches().unwrap();
    assert_eq!(unacked.len(), 1);
    assert_eq!(unacked[0].job_id, "daily-brief");
    assert_eq!(unacked[0].occurrence_ms, 300_000);
    assert_eq!(unacked[0].status, "pending");
    assert_eq!(unacked[0].claimed_at_ms, 300_000);
    assert_eq!(unacked[0].acked_at_ms, None);

    // Acknowledge recovered dispatch; duplicate ack returns Ok(false) and unacked list is empty.
    assert!(
        recovered_scheduler
            .ack_dispatched_job_at(&unacked[0].dispatch_id, 300_500)
            .unwrap()
    );
    assert!(
        !recovered_scheduler
            .ack_dispatched_job(&unacked[0].dispatch_id)
            .unwrap()
    );
    assert!(
        recovered_scheduler
            .list_unacked_dispatches()
            .unwrap()
            .is_empty()
    );

    drop(recovered_scheduler);
    std::fs::remove_file(cfg.path).unwrap();
}

#[test]
fn normal_execution_acks_directly_via_dispatch_id_without_recovery_scan() {
    let db = OsDb::open_in_memory().unwrap();
    let scheduler = SqliteScheduler::new(db);
    scheduler
        .schedule_job(
            ScheduledJob {
                job_id: "normal-brief".into(),
                name: "Normal Brief".into(),
                dept: "research".into(),
                cron_expr: "*/5 * * * *".into(),
                method_id: Some(METHOD.into()),
                account_id: None,
                enabled: true,
                last_run_at: None,
                next_run_at: None,
                created_at: 0,
            },
            0,
        )
        .unwrap();

    let (job, dispatch) = scheduler.claim_due_dispatch(300_000).unwrap().unwrap();
    assert_eq!(job.job_id, "normal-brief");
    assert_eq!(dispatch.job_id, "normal-brief");
    assert_eq!(dispatch.occurrence_ms, 300_000);
    assert_eq!(dispatch.status, "pending");

    // Normal execution acknowledges using the returned dispatch_id directly, leaving zero pending rows.
    assert!(
        scheduler
            .ack_dispatched_job_at(&dispatch.dispatch_id, 300_120)
            .unwrap()
    );
    assert!(scheduler.list_unacked_dispatches().unwrap().is_empty());
}
