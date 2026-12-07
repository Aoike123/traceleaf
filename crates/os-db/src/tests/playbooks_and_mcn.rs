use super::*;

const VIDEO: &str = "mcn-short-video-v1";

fn account(id: &str) -> Account {
    Account {
        account_id: id.into(),
        name: id.into(),
        platform: "video".into(),
        workspace_id: Some("w".into()),
        profile_tier: Some("budget".into()),
        daily_budget_usd: 3.0,
        monthly_budget_usd: 30.0,
        spent_today_usd: 0.25,
        spent_month_usd: 1.5,
        circuit_broken: false,
        circuit_reason: None,
        status: "active".into(),
        created_at: 1,
        updated_at: 1,
    }
}

#[test]
fn reseeding_keeps_configured_profiles_and_builtin_snapshots() -> Result<(), DbError> {
    let db = database()?;
    let head = db.sop_method(VIDEO)?.unwrap();
    let snapshot = db.sop_method_version(VIDEO, 1)?.unwrap();
    let mut profile = db.role_profile_for_tier("writer", "BALANCED")?.unwrap();
    profile.model = Some("configured-model".into());
    db.save_role_profile(&profile)?;
    db.seed_playbook_defaults()?;
    assert_eq!(db.role_profile(&profile.profile_id)?, Some(profile));
    assert_eq!(db.list_role_profiles("writer")?.len(), 3);
    assert_eq!(db.sop_method(VIDEO)?, Some(head));
    assert_eq!(db.list_sop_method_versions(VIDEO)?, [snapshot]);
    assert_eq!(db.list_sop_methods(None)?.len(), 2);
    assert_eq!(
        db.list_sop_methods(Some("code"))?[0].id,
        "code-crud-feature-v1"
    );
    assert_eq!(
        db.list_sop_method_versions("code-crud-feature-v1")?.len(),
        1
    );
    Ok(())
}

#[test]
fn profiles_and_scope_bindings_keep_natural_keys_and_reject_foreign_roles() -> Result<(), DbError> {
    let db = database()?;
    let profile = db.role_profile_for_tier("writer", "budget")?.unwrap();
    let mut duplicate = profile.clone();
    duplicate.profile_id = "duplicate".into();
    duplicate.tier = "BUDGET".into();
    assert!(db.save_role_profile(&duplicate).is_err());
    let mut binding = ScopeRoleBinding {
        binding_id: "original".into(),
        scope_type: "workspace".into(),
        scope_id: "w".into(),
        role_id: "writer".into(),
        profile_id: Some(profile.profile_id.clone()),
        override_json: r#"{"daily_token_cap":15}"#.into(),
        priority: 2,
        created_at: 1,
        updated_at: 1,
    };
    db.save_scope_role_binding(&binding)?;
    assert_eq!(db.scope_role_binding("original")?, Some(binding.clone()));
    binding.binding_id = "replacement".into();
    binding.priority = 5;
    binding.created_at = 10;
    binding.updated_at = 12;
    db.save_scope_role_binding(&binding)?;
    assert!(db.scope_role_binding("replacement")?.is_none());
    let saved = db.scope_role_binding("original")?.unwrap();
    assert_eq!(
        (saved.created_at, saved.updated_at, saved.priority),
        (1, 12, 5)
    );
    assert_eq!(
        db.list_scope_role_bindings("workspace", "w")?,
        std::slice::from_ref(&saved)
    );
    assert!(db.list_scope_role_bindings("account", "w")?.is_empty());
    binding.profile_id = Some("coder:balanced".into());
    assert!(db.save_scope_role_binding(&binding).is_err());
    assert_eq!(
        db.role_binding_rows("writer", Some("w"), None, None)?
            .bindings,
        [saved]
    );
    assert!(db.delete_scope_role_binding("original")?);
    assert!(!db.delete_scope_role_binding("original")?);
    Ok(())
}

#[test]
fn snapshots_reject_update_delete_replace_and_unversioned_head_writes() -> Result<(), DbError> {
    let db = database()?;
    let v1 = db.sop_method_version(VIDEO, 1)?.unwrap();
    assert_eq!(db.sop_version_by_id(&v1.version_id)?, Some(v1.clone()));
    let duplicate = SopMethodVersion {
        version_id: "another-id".into(),
        ..v1.clone()
    };
    assert!(db.insert_sop_method_version(&duplicate).is_err());
    assert!(db.sop_version_by_id("another-id")?.is_none());
    for sql in [
        "UPDATE sop_method_versions SET changelog='changed' WHERE version_id=?1",
        "DELETE FROM sop_method_versions WHERE version_id=?1",
        "INSERT OR REPLACE INTO sop_method_versions SELECT * FROM sop_method_versions WHERE version_id=?1",
    ] {
        assert!(
            db.with_conn(|c| Ok(c.execute(sql, [&v1.version_id])?))
                .is_err()
        );
    }
    let head = db.sop_method(VIDEO)?.unwrap();
    let mut forged = head.clone();
    forged.method_json = "{}".into();
    assert!(db.save_sop_method(&forged).is_err());
    assert!(
        db.with_conn(|c| Ok(c.execute(
            "UPDATE sop_methods SET title='changed' WHERE id=?1",
            [VIDEO]
        )?))
        .is_err()
    );
    assert_eq!(db.sop_method(VIDEO)?, Some(head));
    assert_eq!(db.list_sop_method_versions(VIDEO)?, [v1]);
    Ok(())
}

#[test]
fn failed_snapshot_insert_rolls_back_the_head_and_baseline() -> Result<(), DbError> {
    let db = database()?;
    let existing = db.sop_method_version(VIDEO, 1)?.unwrap();
    let old = SopMethod {
        id: "own".into(),
        studio_id: "code".into(),
        title: "Original".into(),
        version: 1,
        method_json: "{}".into(),
        gates_json: "[]".into(),
        updated_at_ms: 2,
    };
    db.save_sop_method(&old)?;
    let baseline = SopMethodVersion {
        version_id: "own:v1".into(),
        method_id: old.id.clone(),
        definition_json: old.method_json.clone(),
        ..existing.clone()
    };
    let next = SopMethod {
        version: 2,
        title: "New".into(),
        ..old.clone()
    };
    let collision = SopMethodVersion {
        version_id: existing.version_id,
        version_num: 2,
        ..baseline.clone()
    };
    assert!(
        db.commit_sop_method_version(&next, &collision, Some((&old, &baseline)))
            .is_err()
    );
    assert_eq!(db.sop_method("own")?, Some(old));
    assert!(db.list_sop_method_versions("own")?.is_empty());
    Ok(())
}

#[test]
fn playbook_run_dao_updates_overrides_and_counts_distinct_trials() -> Result<(), DbError> {
    let db = database()?;
    let mut run = PlaybookRun {
        id: "run".into(),
        workspace_id: "w".into(),
        method_id: VIDEO.into(),
        version: 1,
        step_id: "brief".into(),
        worktree_id: Some("worktree".into()),
        instruction: Some("Draft the brief".into()),
        scope_json: Some(r#"{"paths":["brief.md"]}"#.into()),
        run_override_json: None,
    };
    assert_eq!(db.count_playbook_trial_runs(VIDEO, 1)?, 0);
    assert!(db.playbook_run(&run.id)?.is_none());
    assert!(db.update_playbook_run_override(&run.id, None)?.is_none());
    db.insert_playbook_run(&run)?;
    assert_eq!(db.playbook_run(&run.id)?, Some(run.clone()));
    assert!(db.insert_playbook_run(&run).is_err());

    run.run_override_json = Some(r#"{"tier":"budget"}"#.into());
    assert_eq!(
        db.update_playbook_run_override(&run.id, run.run_override_json.as_deref())?,
        Some(run.clone())
    );
    run.run_override_json = None;
    assert_eq!(
        db.update_playbook_run_override(&run.id, None)?,
        Some(run.clone())
    );
    assert_eq!(db.playbook_run(&run.id)?, Some(run.clone()));

    let mut report = QaReport {
        report_id: "report".into(),
        run_id: run.id,
        account_id: None,
        method_id: Some(VIDEO.into()),
        score: 90.0,
        verdict: "pass".into(),
        rubric_json: r#"{"method_version":1,"metrics":{"is_new_method_trial":true}}"#.into(),
        created_at: 10,
    };
    db.insert_qa_report(&report)?;
    assert_eq!(db.count_playbook_trial_runs(VIDEO, 1)?, 1);
    report.report_id = "another-report".into();
    report.run_id = "qa-only-run".into();
    db.insert_qa_report(&report)?;
    assert_eq!(db.count_playbook_trial_runs(VIDEO, 1)?, 2);
    assert_eq!(db.count_playbook_trial_runs(VIDEO, 2)?, 0);
    assert_eq!(db.count_playbook_trial_runs("code-crud-feature-v1", 1)?, 0);
    Ok(())
}

#[test]
fn accounts_preserve_spend_on_settings_updates_and_enforce_budget_domains() -> Result<(), DbError> {
    let db = database()?;
    let mut a = account("one");
    db.insert_account(&a)?;
    assert_eq!(db.account("one")?, Some(a.clone()));
    db.update_account_budget("one", 3, |_| {
        Some(AccountBudgetUpdate {
            spent_today_usd: 4.5,
            spent_month_usd: 9.0,
            circuit_reason: Some("daily".into()),
        })
    })?;
    a.name = "New name".into();
    a.daily_budget_usd = 10.0;
    assert!(db.update_account_settings(&a)?);
    let saved = db.account("one")?.unwrap();
    assert_eq!((saved.spent_today_usd, saved.spent_month_usd), (4.5, 9.0));
    assert!(saved.circuit_broken);
    assert_eq!(saved.circuit_reason.as_deref(), Some("daily"));
    assert_eq!((saved.created_at, saved.updated_at), (1, 3));
    assert_eq!(saved.name, a.name);
    assert_eq!(db.list_accounts(Some("w"))?, [saved]);
    assert!(db.list_accounts(Some("other"))?.is_empty());
    a.daily_budget_usd = -1.0;
    assert!(db.update_account_settings(&a).is_err());
    a.daily_budget_usd = f64::INFINITY;
    assert!(db.update_account_settings(&a).is_err());
    assert_eq!(db.account("one")?.unwrap().daily_budget_usd, 10.0);
    Ok(())
}

#[test]
fn calendar_and_ticket_daos_round_trip_and_order_work() -> Result<(), DbError> {
    let db = database()?;
    db.insert_account(&account("one"))?;
    let mut slot = ContentCalendarSlot {
        slot_id: "later".into(),
        account_id: "one".into(),
        method_id: Some(VIDEO.into()),
        title: "Episode".into(),
        scheduled_for: 20,
        status: "planned".into(),
        thread_id: Some("a".into()),
        created_at: 1,
        updated_at: 1,
    };
    db.save_content_slot(&slot)?;
    let early = ContentCalendarSlot {
        slot_id: "early".into(),
        scheduled_for: 10,
        ..slot.clone()
    };
    db.save_content_slot(&early)?;
    slot.status = "published".into();
    slot.updated_at = 4;
    db.save_content_slot(&slot)?;
    assert_eq!(db.content_slot("later")?, Some(slot.clone()));
    assert_eq!(db.list_content_calendar("one")?, [early, slot.clone()]);
    slot.account_id = "missing".into();
    assert!(db.save_content_slot(&slot).is_err());
    assert!(db.list_content_calendar("missing")?.is_empty());

    let mut ticket = DeptTicket {
        ticket_id: "low".into(),
        source_dept: "research".into(),
        target_dept: "video".into(),
        account_id: Some("one".into()),
        title: "Proposal".into(),
        payload_json: r#"{"topic":"AI"}"#.into(),
        priority: 1,
        status: "open".into(),
        assigned_thread_id: Some("a".into()),
        created_at: 1,
        updated_at: 1,
    };
    db.save_dept_ticket(&ticket, None)?;
    let high = DeptTicket {
        ticket_id: "high".into(),
        priority: 2,
        ..ticket.clone()
    };
    db.save_dept_ticket(&high, None)?;
    assert_eq!(
        db.list_dept_tickets("video", "open")?,
        [high.clone(), ticket.clone()]
    );
    ticket.status = "closed".into();
    ticket.updated_at = db.save_dept_ticket(&ticket, Some(("open", ticket.updated_at)))?;
    assert_eq!(db.dept_ticket("low")?, Some(ticket));
    assert_eq!(db.list_dept_tickets("video", "open")?, [high]);
    Ok(())
}

#[test]
fn scheduled_jobs_filter_by_enabled_and_due_time() -> Result<(), DbError> {
    let db = database()?;
    db.insert_account(&account("one"))?;
    let mut job = ScheduledJob {
        job_id: "due".into(),
        name: "Morning brief".into(),
        dept: "video".into(),
        cron_expr: "0 9 * * *".into(),
        method_id: Some(VIDEO.into()),
        account_id: Some("one".into()),
        enabled: true,
        last_run_at: None,
        next_run_at: Some(10),
        created_at: 1,
    };
    db.save_scheduled_job(&job)?;
    for (id, enabled, next_run_at) in [
        ("later", true, Some(11)),
        ("off", false, Some(1)),
        ("unset", true, None),
    ] {
        db.save_scheduled_job(&ScheduledJob {
            job_id: id.into(),
            enabled,
            next_run_at,
            ..job.clone()
        })?;
    }
    assert_eq!(db.due_scheduled_jobs(10)?, [job.clone()]);
    job.last_run_at = job.next_run_at;
    job.next_run_at = Some(20);
    db.save_scheduled_job(&job)?;
    assert_eq!(db.scheduled_job("due")?, Some(job));
    assert!(db.due_scheduled_jobs(10)?.is_empty());
    Ok(())
}

#[test]
fn reports_and_publish_metrics_round_trip_and_keep_histories_scoped() -> Result<(), DbError> {
    let db = database()?;
    db.insert_account(&account("one"))?;
    db.insert_account(&account("two"))?;
    let report = QaReport {
        report_id: "report".into(),
        run_id: "run".into(),
        account_id: Some("one".into()),
        method_id: Some(VIDEO.into()),
        score: 92.5,
        verdict: "pass".into(),
        rubric_json: r#"{"sound":"pass"}"#.into(),
        created_at: 1,
    };
    db.insert_qa_report(&report)?;
    assert_eq!(db.qa_report("report")?, Some(report.clone()));
    assert_eq!(db.qa_reports_for_run("run")?, std::slice::from_ref(&report));
    assert!(db.qa_reports_for_run("other")?.is_empty());
    assert!(db.insert_qa_report(&report).is_err());
    let later = PublishMetric {
        metric_id: "72h".into(),
        account_id: "one".into(),
        content_id: "post".into(),
        views: 200,
        completion_rate: Some(0.8),
        ctr: None,
        engagement_rate: Some(0.1),
        recorded_at: 72,
    };
    let early = PublishMetric {
        metric_id: "24h".into(),
        recorded_at: 24,
        ..later.clone()
    };
    let other = PublishMetric {
        metric_id: "other".into(),
        account_id: "two".into(),
        ..early.clone()
    };
    for metric in [&later, &early, &other] {
        db.insert_publish_metric(metric)?;
    }
    assert_eq!(db.publish_metric("72h")?, Some(later.clone()));
    assert_eq!(
        db.publish_metrics_for_content("one", "post")?,
        [early, later]
    );
    assert_eq!(db.publish_metrics_for_content("two", "post")?, [other]);
    assert!(db.publish_metrics_for_content("one", "other")?.is_empty());
    Ok(())
}
