use super::*;

#[test]
fn daily_cap_blocks_dispatch_and_books_in_flight_spend() {
    let db = test_db();
    let a = account("daily", 1.0, 100.0);
    db.insert_account(&a).unwrap();
    for _ in 0..9 {
        check_account_budget(&db, "daily").unwrap();
        record_account_spend(&db, "daily", 0.1).unwrap();
    }
    assert!(matches!(
        record_account_spend(&db, "daily", 0.1),
        Err(OsError::Conflict(_))
    ));
    let tripped = db.account("daily").unwrap().unwrap();
    assert_eq!(
        (tripped.spent_today_usd, tripped.spent_month_usd),
        (1.0, 1.0)
    );
    assert!(tripped.circuit_broken);
    assert!(
        tripped
            .circuit_reason
            .as_deref()
            .unwrap()
            .contains("daily budget")
    );
    assert!(check_account_budget(&db, "daily").is_err());
    assert!(record_account_spend(&db, "daily", 2.5).is_err());
    let booked = db.account("daily").unwrap().unwrap();
    assert_eq!((booked.spent_today_usd, booked.spent_month_usd), (3.5, 3.5));
    assert!(booked.circuit_broken);
}

#[test]
fn monthly_overshoot_zero_limits_and_existing_latches_block_independently() {
    let db = test_db();
    let mut monthly = account("monthly", 10.0, 20.0);
    monthly.spent_month_usd = 19.0;
    db.insert_account(&monthly).unwrap();
    assert!(record_account_spend(&db, "monthly", 1.25).is_err());
    let saved = db.account("monthly").unwrap().unwrap();
    assert_eq!(
        (saved.spent_today_usd, saved.spent_month_usd),
        (1.25, 20.25)
    );
    assert!(saved.circuit_reason.unwrap().contains("monthly budget"));
    let mut exact = account("month-end", 10.0, 30.0);
    exact.spent_month_usd = 30.0;
    db.insert_account(&exact).unwrap();
    assert!(matches!(
        check_account_budget(&db, "month-end"),
        Err(OsError::Conflict(_))
    ));
    assert!(db.account("month-end").unwrap().unwrap().circuit_broken);
    let mut large = account("large", f64::MAX, f64::MAX);
    large.spent_today_usd = f64::MAX / 2.0;
    db.insert_account(&large).unwrap();
    assert!(matches!(
        record_account_spend(&db, "large", f64::MAX),
        Err(OsError::Conflict(_))
    ));
    assert!(db.account("large").unwrap().unwrap().circuit_broken);
    db.insert_account(&account("zero", 0.0, 0.0)).unwrap();
    assert!(check_account_budget(&db, "zero").is_err());
    let zero = db.account("zero").unwrap().unwrap();
    assert!(zero.circuit_broken);
    assert!(zero.circuit_reason.unwrap().contains("daily and monthly"));
    let mut capped = account("import", 5.0, 40.0);
    capped.spent_today_usd = 5.0;
    db.insert_account(&capped).unwrap();
    assert!(record_account_spend(&db, "import", 1.0).is_err());
    assert_eq!(db.account("import").unwrap().unwrap().spent_today_usd, 6.0);
    let mut manual = account("manual", 50.0, 100.0);
    manual.circuit_broken = true;
    manual.circuit_reason = Some("operator hold".into());
    db.insert_account(&manual).unwrap();
    assert!(record_account_spend(&db, "manual", 1.0).is_err());
    let held = db.account("manual").unwrap().unwrap();
    assert_eq!((held.spent_today_usd, held.spent_month_usd), (1.0, 1.0));
    assert_eq!(held.circuit_reason, manual.circuit_reason);
    assert!(held.circuit_broken);
}

#[test]
fn invalid_spend_and_unknown_accounts_cannot_change_the_ledger() {
    let db = test_db();
    let original = account("one", 1.0, 10.0);
    db.insert_account(&original).unwrap();
    for value in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(matches!(
            record_account_spend(&db, "one", value),
            Err(OsError::InvalidArgument(_))
        ));
    }
    assert!(matches!(
        check_account_budget(&db, "missing"),
        Err(OsError::NotFound(_))
    ));
    assert!(matches!(
        record_account_spend(&db, "missing", 1.0),
        Err(OsError::NotFound(_))
    ));
    record_account_spend(&db, "one", 0.0).unwrap();
    assert_eq!(db.account("one").unwrap(), Some(original));
    record_account_spend(&db, "one", 0.0000000001).unwrap();
    assert_eq!(
        db.account("one").unwrap().unwrap().spent_today_usd,
        0.0000000001
    );
}

#[test]
fn concurrent_spend_is_serialized_and_the_latch_survives_reopening() {
    let (config, a, b) = file_db("account-race");
    a.insert_account(&account("race", 5.0, 100.0)).unwrap();
    a.insert_account(&account("other", 5.0, 100.0)).unwrap();
    let start = Barrier::new(2);
    let charge = |db: &OsDb| {
        start.wait();
        (0..10)
            .filter(|_| record_account_spend(db, "race", 1.0).is_ok())
            .count()
    };
    let allowed = std::thread::scope(|s| {
        let other = s.spawn(|| charge(&b));
        charge(&a) + other.join().unwrap()
    });
    assert_eq!(allowed, 4);
    drop((a, b));
    let reopened = OsDb::open(&config).unwrap();
    assert!(check_account_budget(&reopened, "race").is_err());
    let saved = reopened.account("race").unwrap().unwrap();
    assert_eq!((saved.spent_today_usd, saved.spent_month_usd), (20.0, 20.0));
    check_account_budget(&reopened, "other").unwrap();
    drop(reopened);
    std::fs::remove_file(config.path).unwrap();
}

#[test]
fn utc_midnight_rolls_only_due_periods_and_preserves_operator_freezes() {
    let db = test_db();
    const DAY: i64 = 86_400_000;
    let jan30_end = 30 * DAY - 1;
    for (id, reason, monthly) in [
        ("daily", "daily budget reached for account daily", 7.0),
        (
            "both",
            "daily and monthly budget reached for account both",
            10.0,
        ),
        ("manual", "manual: audit", 7.0),
        ("operator", "operator hold", 7.0),
    ] {
        let mut row = account(id, 2.0, 10.0);
        row.updated_at = jan30_end;
        row.spent_today_usd = 2.0;
        row.spent_month_usd = monthly;
        row.circuit_broken = true;
        row.circuit_reason = Some(reason.into());
        db.insert_account(&row).unwrap();
        assert!(check_account_budget_at(&db, id, jan30_end).is_err());
        assert_eq!(
            check_account_budget_at(&db, id, jan30_end + 1).is_ok(),
            id == "daily"
        );
        let next = db.account(id).unwrap().unwrap();
        assert_eq!((next.spent_today_usd, next.spent_month_usd), (0.0, monthly));
        assert_eq!(
            check_account_budget_at(&db, id, 31 * DAY).is_ok(),
            matches!(id, "daily" | "both")
        );
        let next = db.account(id).unwrap().unwrap();
        assert_eq!((next.spent_today_usd, next.spent_month_usd), (0.0, 0.0));
        if matches!(id, "manual" | "operator") {
            assert_eq!(next.circuit_reason.as_deref(), Some(reason));
        }
    }
}

#[test]
fn publish_and_rollback_allocate_past_immutable_canaries() {
    let db = test_db();
    let insert_trial = |n| {
        let mut trial = db.sop_method_version(VIDEO, 1).unwrap().unwrap();
        let mut body = read_definition(&db, VIDEO, 1);
        body["version"] = json!(n);
        body["title"] = json!(format!("Trial {n}"));
        trial.version_num = n;
        trial.version_id = format!("trial-{n}");
        trial.canary_state = "canary".into();
        trial.definition_json = body.to_string();
        db.insert_sop_method_version(&trial).unwrap();
        trial
    };
    let trial = insert_trial(2);
    let body = read_definition(&db, VIDEO, 2);
    let published = publish_method_version(&db, &body, "promote trial", "owner").unwrap();
    assert_eq!(
        (published.version_num, published.canary_state.as_str()),
        (3, "active")
    );
    assert_eq!(db.sop_method_version(VIDEO, 2).unwrap(), Some(trial));
    let later = insert_trial(4);
    let restored = rollback_method_version(&db, VIDEO, 1, "owner").unwrap();
    assert_eq!(restored.version_num, 5);
    assert_eq!(db.sop_method_version(VIDEO, 4).unwrap(), Some(later));
    let mut original = read_definition(&db, VIDEO, 1);
    original["version"] = json!(5);
    assert_eq!(read_definition(&db, VIDEO, 5), original);
    assert_eq!(db.sop_method(VIDEO).unwrap().unwrap().version, 5);
    let reserved = insert_trial(6);
    original["version"] = json!(6);
    original["title"] = json!("Independent publication");
    let published = publish_method_version(&db, &original, "publish edit", "editor").unwrap();
    assert_eq!(published.version_num, 7);
    assert_eq!(
        read_definition(&db, VIDEO, 7)["title"],
        "Independent publication"
    );
    assert_eq!(db.sop_method_version(VIDEO, 6).unwrap(), Some(reserved));
}

#[test]
fn approved_sop_rollback_and_attention_resolution_commit_together() {
    let db = test_db();
    seed_workspace(&db, "ws-attention", "studio-attention");
    seed_thread(&db, "ws-attention", "thread-attention", "studio-attention");
    let mut newer = read_definition(&db, VIDEO, 1);
    newer["version"] = json!(2);
    newer["title"] = json!("Updated method");
    publish_method_version(&db, &newer, "update", "owner").unwrap();

    let queue = SqliteAttentionQueue::new(db.clone());
    let mut item = attention_item("approve-rollback", AttentionKind::Approval, 1, 1);
    item.payload_json = json!({"gate":"sop", "method_id":VIDEO, "action":"rollback", "version":1});
    block_on(queue.enqueue(item)).unwrap();

    db.with_conn(|conn| Ok(conn.execute_batch(
        "CREATE TEMP TRIGGER abort_attention_resolution BEFORE UPDATE OF status ON attention_queue
         WHEN NEW.id = 'approve-rollback' AND NEW.status = 'resolved'
         BEGIN
             SELECT RAISE(ABORT, 'SOP head was not updated first')
              WHERE NOT EXISTS (SELECT 1 FROM sop_methods WHERE id = 'mcn-short-video-v1' AND version = 3);
             SELECT RAISE(ABORT, 'forced attention update failure');
         END;",
    )?)).unwrap();

    let approval = json!({"approved":true});
    let error = resolve_attention_and_apply(&db, "approve-rollback", approval.clone()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("forced attention update failure")
    );
    assert_eq!(db.sop_method(VIDEO).unwrap().unwrap().version, 2);
    assert!(db.sop_method_version(VIDEO, 3).unwrap().is_none());
    let pending = db.attention_item("approve-rollback").unwrap().unwrap();
    assert_eq!(pending.status, ATTENTION_STATUS_PENDING);
    assert_eq!(pending.resolved_at_ms, None);

    db.with_conn(|conn| Ok(conn.execute_batch("DROP TRIGGER abort_attention_resolution")?))
        .unwrap();
    let (resolved, job_id) =
        resolve_attention_and_apply(&db, "approve-rollback", approval.clone()).unwrap();
    assert_eq!(job_id, None);
    assert_eq!(resolved.status, ATTENTION_STATUS_RESOLVED);
    assert_eq!(resolved.payload_json["resolution"], approval);
    let stored = db.attention_item("approve-rollback").unwrap().unwrap();
    assert_eq!(stored.status, ATTENTION_STATUS_RESOLVED);
    assert_eq!(
        stored.resolved_at_ms,
        resolved.payload_json["resolved_at_ms"].as_i64()
    );
    let mut original = read_definition(&db, VIDEO, 1);
    original["version"] = json!(3);
    let head = db.sop_method(VIDEO).unwrap().unwrap();
    assert_eq!(head.version, 3);
    assert_eq!(
        serde_json::from_str::<Value>(&head.method_json).unwrap(),
        original
    );

    let (retried, _) =
        resolve_attention_and_apply(&db, "approve-rollback", json!({"approved":false})).unwrap();
    assert_eq!(retried.payload_json, resolved.payload_json);
    assert_eq!(db.sop_method(VIDEO).unwrap().unwrap().version, 3);
}

#[test]
fn approved_sop_publish_activates_an_immutable_draft() {
    let db = test_db();
    seed_workspace(&db, "ws-attention", "studio-attention");
    seed_thread(&db, "ws-attention", "thread-attention", "studio-attention");
    let mut draft = db.sop_method_version(VIDEO, 1).unwrap().unwrap();
    let mut definition = read_definition(&db, VIDEO, 1);
    definition["version"] = json!(2);
    definition["title"] = json!("Reviewed draft");
    draft.version_id = "reviewed-draft".into();
    draft.version_num = 2;
    draft.definition_json = definition.to_string();
    draft.canary_state = "draft".into();
    db.insert_sop_method_version(&draft).unwrap();

    let queue = SqliteAttentionQueue::new(db.clone());
    let mut item = attention_item("approve-publish", AttentionKind::Approval, 1, 1);
    item.payload_json = json!({"gate":"sop", "method_id":VIDEO, "action":"publish", "version":2});
    block_on(queue.enqueue(item)).unwrap();
    block_on(queue.resolve("approve-publish", json!({"approved":true}))).unwrap();

    let head = db.sop_method(VIDEO).unwrap().unwrap();
    assert_eq!(head.version, 3);
    assert_eq!(head.title, "Reviewed draft");
    assert_eq!(db.sop_method_version(VIDEO, 2).unwrap(), Some(draft));
    assert_eq!(
        db.sop_method_version(VIDEO, 3)
            .unwrap()
            .unwrap()
            .canary_state,
        "active"
    );
    assert_eq!(
        db.attention_item("approve-publish")
            .unwrap()
            .unwrap()
            .status,
        ATTENTION_STATUS_RESOLVED
    );
}

#[test]
fn settings_edits_roll_old_spend_before_advancing_the_ledger_timestamp() {
    let db = test_db();
    let mut row = account("settings", 2.0, 10.0);
    row.updated_at = 1;
    row.spent_today_usd = 2.0;
    row.spent_month_usd = 8.0;
    row.circuit_broken = true;
    row.circuit_reason = Some("daily budget reached for account settings".into());
    db.insert_account(&row).unwrap();
    row.name = "new name".into();
    row.updated_at = 86_400_000;
    assert!(db.update_account_settings(&row).unwrap());
    let budget = account_budget_at(&db, "settings", row.updated_at).unwrap();
    assert_eq!((budget.spent_today_usd, budget.spent_month_usd), (0.0, 8.0));
    assert!(!budget.circuit_broken);
}

#[test]
fn bulk_budget_rollover_persists_all_batches_and_preserves_manual_freezes() {
    let db = test_db();
    for id in 0..165 {
        let mut row = account(&format!("budget-{id:03}"), 10.0, 100.0);
        row.updated_at = 1;
        row.spent_today_usd = 5.0;
        row.spent_month_usd = 12.0;
        if id == 164 {
            row.circuit_broken = true;
            row.circuit_reason = Some("manual: review".into());
        }
        db.insert_account(&row).unwrap();
    }
    let rows = account_budgets_at(&db, 86_400_000).unwrap();
    assert_eq!(rows.len(), 165);
    assert!(
        rows.iter()
            .all(|a| a.spent_today_usd == 0.0 && a.spent_month_usd == 12.0)
    );
    assert_eq!(
        rows.last().unwrap().circuit_reason.as_deref(),
        Some("manual: review")
    );
    assert_eq!(rows, db.list_accounts(None).unwrap());
}

#[test]
fn role_binding_and_playbook_publication_enforce_boundary_invariants() {
    let db = test_db();
    assert!(matches!(
        resolve_role_binding(
            &db,
            &RoleBindingRequest {
                role_id: "   ",
                ..Default::default()
            }
        ),
        Err(OsError::InvalidArgument(_))
    ));

    let mismatched = RoleOverride {
        profile_id: Some("writer:flagship".into()),
        tier: Some("budget".into()),
        ..Default::default()
    };
    assert!(matches!(
        resolve_role_binding(
            &db,
            &RoleBindingRequest {
                role_id: "writer",
                run_override: Some(&mismatched),
                ..Default::default()
            }
        ),
        Err(OsError::NotFound(_))
    ));

    let valid = definition("edge-sop", 1, vec![step("s1", "writer")]);
    assert!(matches!(
        publish_method_version(&db, &valid, "init", "   "),
        Err(OsError::InvalidArgument(_))
    ));

    let mut bad_steps = valid;
    bad_steps["steps"] = json!("not-an-array");
    assert!(matches!(
        publish_method_version(&db, &bad_steps, "init", "author"),
        Err(OsError::InvalidArgument(_))
    ));
}
