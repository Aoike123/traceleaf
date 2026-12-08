use super::*;
use rusqlite::{Connection, params};

fn sample_department(id: &str, name: &str, sort_order: i64) -> Department {
    Department {
        id: id.into(),
        name: name.into(),
        description: format!("{name} description"),
        sort_order,
        created_at_ms: 100,
        updated_at_ms: 100,
    }
}

fn sample_combo_hub(id: &str, name: &str, is_builtin: bool) -> ComboHub {
    ComboHub {
        id: id.into(),
        name: name.into(),
        description: "custom hub".into(),
        primary_track_json: r#"{"track":"adaptive","pool_chain":["pool-a","pool-b"],"model":null}"#
            .into(),
        step_assignments_json: r#"[{"role_id":"coder","primary_pool_id":"pool-a"}]"#.into(),
        param_priority: "role".into(),
        is_builtin,
        created_at_ms: 200,
        updated_at_ms: 200,
    }
}

fn sample_employee(id: &str, dept_id: &str, role_id: &str) -> Employee {
    Employee {
        id: id.into(),
        department_id: dept_id.into(),
        name: format!("Employee {id}"),
        persona_prompt: "Execute carefully".into(),
        avatar_kind: "bot".into(),
        role_id: role_id.into(),
        method_id: None,
        combo_hub_id: None,
        model_hub_json: r#"{"usage_priority":{"mode":"matrix"}}"#.into(),
        workspace_id: None,
        view_kind: "code".into(),
        status: "idle".into(),
        sort_order: 0,
        created_at_ms: 300,
        updated_at_ms: 300,
    }
}

#[test]
fn migration_0005_seeds_org_hubs_bindings_and_controller_role_profiles() -> Result<(), DbError> {
    let db = OsDb::open_in_memory()?;

    for role_id in ["rust_architect", "video_director", "voice_actor"] {
        let profiles = db.list_role_profiles(role_id)?;
        assert_eq!(profiles.len(), 3, "role {role_id} should have 3 tiers");
        for tier in ["flagship", "balanced", "budget"] {
            assert!(
                db.role_profile_for_tier(role_id, tier)?.is_some(),
                "missing seeded {role_id}:{tier}"
            );
        }
    }

    let depts = db.list_departments()?;
    assert_eq!(
        depts.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        ["dept_engineering", "dept_media"]
    );

    let hubs = db.list_combo_hubs()?;
    assert_eq!(
        hubs.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        [
            "hub_code_adaptive",
            "hub_video_director",
            "hub_voice_studio"
        ]
    );
    assert!(hubs.iter().all(|h| h.is_builtin));

    let employees = db.list_employees(None)?;
    assert_eq!(
        employees.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        [
            "emp_rust_architect",
            "emp_video_director",
            "emp_voice_actor"
        ]
    );

    let bindings = db.list_method_combo_bindings()?;
    assert_eq!(bindings.len(), 3);
    assert!(bindings.iter().any(|b| {
        b.method_id == "code-crud-feature-v1"
            && b.combo_hub_id == "hub_code_adaptive"
            && b.is_recommended
    }));

    // Re-running idempotent migration must not duplicate or overwrite rows.
    db.migrate_idempotent()?;
    assert_eq!(db.list_departments()?.len(), 2);
    assert_eq!(db.list_combo_hubs()?.len(), 3);
    assert_eq!(db.list_employees(None)?.len(), 3);
    assert_eq!(db.list_method_combo_bindings()?.len(), 3);
    Ok(())
}

#[test]
fn migration_0005_upgrades_preexisting_0004_db_and_preserves_data() -> Result<(), DbError> {
    let temp = TempDb::new()?;
    let db_path = temp.0.join("legacy_0004.sqlite");

    // Create a pre-existing database stopped cleanly at migration 0004.
    {
        let conn = Connection::open(&db_path)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at_ms INTEGER NOT NULL
            );",
        )?;
        for (version, name, sql) in [
            (1_i64, "0001_schema.sql", SCHEMA_SQL),
            (2_i64, "0002_seed_defaults.sql", SEED_DEFAULTS_SQL),
            (
                3_i64,
                "0003_assets_browser_guardrails.sql",
                ASSETS_BROWSER_GUARDRAILS_SQL,
            ),
            (
                4_i64,
                "0004_pool_strategies_and_turn_recovery.sql",
                POOL_STRATEGIES_AND_TURN_RECOVERY_SQL,
            ),
        ] {
            conn.execute_batch(sql)?;
            conn.execute(
                "INSERT INTO schema_migrations(version, name, applied_at_ms) VALUES (?1, ?2, 1000)",
                params![version, name],
            )?;
        }

        // Seed pre-existing workspace, legacy thread (without 0005 columns), and customized role profile.
        conn.execute(
            "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws-old', 'code', '/legacy', 'Legacy', 10, 10)",
            [],
        )?;
        conn.execute(
            "INSERT INTO threads (id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
             VALUES ('thr-old', 'ws-old', 'code', 'coder', 'Old Thread', '{}', 'active', 10, 10)",
            [],
        )?;
        conn.execute(
            "INSERT INTO role_profiles (profile_id, role_id, tier, name, model, reasoning_effort, daily_token_cap, created_at, updated_at)
             VALUES ('rust_architect:flagship', 'rust_architect', 'flagship', 'Custom Architect', 'custom-model', 'xhigh', 42, 10, 10)",
            [],
        )?;
    }

    let db = OsDb::open(&DbConfig::file(&db_path))?;
    let versions: Vec<i64> = db.select(
        "SELECT version FROM schema_migrations ORDER BY version",
        [],
        |r| r.get(0),
    )?;
    assert!(versions.starts_with(&[1, 2, 3, 4, 5, 6, 7, 8]));

    // Pre-existing thread received 0005 column defaults and decodes cleanly.
    let legacy_thread = db.thread("thr-old")?.expect("legacy thread survives 0005");
    assert_eq!(legacy_thread.combo_hub_id, None);
    assert_eq!(legacy_thread.usage_priority_json, r#"{"mode":"matrix"}"#);
    assert_eq!(legacy_thread.pinned_pool_id, None);

    // Pre-existing customized profile is preserved while missing tiers are seeded.
    let custom_profile = db
        .role_profile("rust_architect:flagship")?
        .expect("custom flagship preserved");
    assert_eq!(custom_profile.model.as_deref(), Some("custom-model"));
    assert_eq!(custom_profile.daily_token_cap, Some(42));
    assert!(db.role_profile("rust_architect:balanced")?.is_some());
    assert!(db.role_profile("rust_architect:budget")?.is_some());

    // Reopen and re-migrate idempotently.
    drop(db);
    let reopened = OsDb::open(&DbConfig::file(&db_path))?;
    reopened.migrate_idempotent()?;
    assert_eq!(
        reopened
            .role_profile("rust_architect:flagship")?
            .unwrap()
            .model
            .as_deref(),
        Some("custom-model")
    );
    Ok(())
}

#[test]
fn departments_employees_combo_hubs_and_bindings_crud_and_fk_cascades() -> Result<(), DbError> {
    let db = database()?;

    // Department CRUD & ordering.
    let mut dept = sample_department("dept-custom", "Custom Dept", -1);
    db.save_department(&dept)?;
    assert_eq!(db.department("dept-custom")?, Some(dept.clone()));
    dept.name = "Renamed Dept".into();
    dept.updated_at_ms = 200;
    db.save_department(&dept)?;
    assert_eq!(
        db.list_departments()?.first().map(|d| d.id.as_str()),
        Some("dept-custom")
    );

    // ComboHub CRUD, built-in protection, and JSON validation.
    let custom_hub = sample_combo_hub("hub-custom", "Custom Adaptive", false);
    db.save_combo_hub(&custom_hub)?;
    assert_eq!(db.combo_hub("hub-custom")?, Some(custom_hub.clone()));

    let mut invalid_hub = custom_hub.clone();
    invalid_hub.primary_track_json = "{not-json".into();
    assert!(matches!(
        db.save_combo_hub(&invalid_hub),
        Err(DbError::InvalidData(_))
    ));

    // Upserting a built-in hub with `is_builtin: false` must preserve `is_builtin = true`.
    let mut builtin_edit = db.combo_hub("hub_code_adaptive")?.unwrap();
    builtin_edit.is_builtin = false;
    builtin_edit.description = "Edited description".into();
    db.save_combo_hub(&builtin_edit)?;
    let reloaded_builtin = db.combo_hub("hub_code_adaptive")?.unwrap();
    assert!(reloaded_builtin.is_builtin);
    assert_eq!(reloaded_builtin.description, "Edited description");

    // Deleting built-in hub must fail with Conflict; missing hub returns Ok(false).
    assert!(matches!(
        db.delete_custom_combo_hub("hub_code_adaptive"),
        Err(DbError::Conflict(_))
    ));
    assert!(!db.delete_custom_combo_hub("hub-missing")?);

    // Method <-> ComboHub N:M bindings.
    let unlinked_method = SopMethod {
        id: "method-temp".into(),
        studio_id: "code".into(),
        title: "Temp SOP".into(),
        version: 1,
        method_json: "{}".into(),
        gates_json: "[]".into(),
        updated_at_ms: 10,
    };
    db.save_sop_method(&unlinked_method)?;
    let bindings = db.set_method_combo_binding("method-temp", "hub-custom", true, 2, false)?;
    assert!(bindings.iter().any(|b| {
        b.method_id == "method-temp" && b.combo_hub_id == "hub-custom" && b.is_recommended
    }));
    let bindings = db.set_method_combo_binding("method-temp", "hub-custom", false, 0, false)?;
    assert!(bindings.iter().any(|b| {
        b.method_id == "method-temp"
            && b.combo_hub_id == "hub-custom"
            && !b.is_recommended
            && b.sort_order == 0
    }));
    assert!(
        db.set_method_combo_binding("missing-method", "hub-custom", true, 0, false)
            .is_err()
    );

    // Employee CRUD, role profile auto-seeding, and atomic rollback on FK failure.
    let mut bad_emp = sample_employee("emp-bad", "missing-dept", "ghost_role");
    assert!(db.save_employee(&bad_emp).is_err());
    assert!(
        db.list_role_profiles("ghost_role")?.is_empty(),
        "failed save_employee must roll back seeded role_profiles"
    );

    bad_emp.department_id = "dept-custom".into();
    bad_emp.role_id = "   ".into();
    assert!(matches!(
        db.save_employee(&bad_emp),
        Err(DbError::InvalidData(_))
    ));

    let mut emp = sample_employee("emp-custom", "dept-custom", "custom_specialist");
    emp.method_id = Some("method-temp".into());
    emp.combo_hub_id = Some("hub-custom".into());
    emp.workspace_id = Some("w".into());
    db.save_employee(&emp)?;
    assert_eq!(db.list_role_profiles("custom_specialist")?.len(), 3);
    assert_eq!(
        db.list_employees(Some("dept-custom"))?,
        std::slice::from_ref(&emp)
    );

    // Thread referencing custom combo hub + usage priority + pinned pool + fork inheritance.
    let mut thr = db.thread("a")?.unwrap();
    thr.combo_hub_id = Some("hub-custom".into());
    thr.usage_priority_json = r#"{"mode":"pinned","pool_id":"pool-a"}"#.into();
    thr.pinned_pool_id = Some("pool-a".into());
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE threads SET combo_hub_id=?1, usage_priority_json=?2, pinned_pool_id=?3 WHERE id='a'",
            params![thr.combo_hub_id, thr.usage_priority_json, thr.pinned_pool_id],
        )?;
        Ok(())
    })?;
    db.insert_thread_node(&node("n1", None, 1))?;
    let forked = db.fork_thread("a", "n1", "a-fork", Some("Forked"), 999)?;
    assert_eq!(forked.combo_hub_id.as_deref(), Some("hub-custom"));
    assert_eq!(
        forked.usage_priority_json,
        r#"{"mode":"pinned","pool_id":"pool-a"}"#
    );
    assert_eq!(forked.pinned_pool_id.as_deref(), Some("pool-a"));

    // Deleting custom combo hub sets NULL on employees & threads, persists config_notices, and cascades bindings.
    assert!(db.delete_custom_combo_hub("hub-custom")?);
    assert!(db.combo_hub("hub-custom")?.is_none());
    assert_eq!(db.employee("emp-custom")?.unwrap().combo_hub_id, None);
    assert_eq!(db.thread("a")?.unwrap().combo_hub_id, None);
    assert_eq!(db.thread("a-fork")?.unwrap().combo_hub_id, None);
    assert_eq!(
        db.get_config_notice("thread", "a")?.as_deref(),
        Some("hub-custom")
    );
    assert_eq!(
        db.get_config_notice("thread", "a-fork")?.as_deref(),
        Some("hub-custom")
    );
    assert_eq!(
        db.get_config_notice("employee", "emp-custom")?.as_deref(),
        Some("hub-custom")
    );
    assert!(
        !db.list_method_combo_bindings()?
            .iter()
            .any(|b| b.combo_hub_id == "hub-custom")
    );

    // Deleting sop_method sets NULL on employee.method_id and cascades bindings.
    db.set_method_combo_binding("method-temp", "hub_code_adaptive", true, 0, false)?;
    db.with_conn(|conn| Ok(conn.execute("DELETE FROM sop_methods WHERE id='method-temp'", [])?))?;
    assert_eq!(db.employee("emp-custom")?.unwrap().method_id, None);
    assert!(
        !db.list_method_combo_bindings()?
            .iter()
            .any(|b| b.method_id == "method-temp")
    );

    // Deleting workspace sets NULL on employee.workspace_id.
    assert!(db.delete_workspace("w")?);
    assert_eq!(db.employee("emp-custom")?.unwrap().workspace_id, None);

    // Deleting department cascades remaining employees.
    let emp2 = sample_employee("emp-cascade", "dept-custom", "custom_specialist");
    db.save_employee(&emp2)?;
    assert!(db.delete_employee("emp-custom")?);
    assert!(!db.delete_employee("emp-custom")?);
    assert!(db.delete_department("dept-custom")?);
    assert!(!db.delete_department("dept-custom")?);
    assert!(db.employee("emp-cascade")?.is_none());

    // ensure_role_profiles rejects blank role_id and is idempotent.
    assert!(matches!(
        db.ensure_role_profiles("  ", 10),
        Err(DbError::InvalidData(_))
    ));
    db.ensure_role_profiles("new_dynamic_role", 50)?;
    db.ensure_role_profiles("new_dynamic_role", 99)?;
    assert_eq!(db.list_role_profiles("new_dynamic_role")?.len(), 3);
    Ok(())
}

#[test]
fn migration_0006_upgrades_0005_backfills_employees_purges_ceo_inbox_and_relaxes_view_kind()
-> Result<(), DbError> {
    let temp = TempDb::new()?;
    let db_path = temp.0.join("legacy_0005.sqlite");

    {
        let conn = Connection::open(&db_path)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at_ms INTEGER NOT NULL
            );",
        )?;
        for (version, name, sql) in [
            (1_i64, "0001_schema.sql", SCHEMA_SQL),
            (2_i64, "0002_seed_defaults.sql", SEED_DEFAULTS_SQL),
            (
                3_i64,
                "0003_assets_browser_guardrails.sql",
                ASSETS_BROWSER_GUARDRAILS_SQL,
            ),
            (
                4_i64,
                "0004_pool_strategies_and_turn_recovery.sql",
                POOL_STRATEGIES_AND_TURN_RECOVERY_SQL,
            ),
            (
                5_i64,
                "0005_departments_and_employees.sql",
                DEPARTMENTS_AND_EMPLOYEES_SQL,
            ),
        ] {
            conn.execute_batch(sql)?;
            conn.execute(
                "INSERT INTO schema_migrations(version, name, applied_at_ms) VALUES (?1, ?2, 1000)",
                params![version, name],
            )?;
        }

        // Seed workspaces, employees (including ambiguous duplicate pair), threads, and synthetic ceo inbox alert.
        conn.execute(
            "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws-code', 'code', '/ws-code', 'Code', 10, 10),
                    ('ws-video', 'video', '/ws-video', 'Video', 10, 10)",
            [],
        )?;
        conn.execute(
            "INSERT INTO employees (id, department_id, name, persona_prompt, avatar_kind, role_id, workspace_id, view_kind, status, sort_order, created_at_ms, updated_at_ms)
             VALUES ('emp-ws-unique', 'dept_engineering', 'WS Coder', '', 'bot', 'coder', 'ws-code', 'code', 'idle', 0, 10, 10),
                    ('emp-dup-1', 'dept_media', 'Dup 1', '', 'bot', 'dup_role', 'ws-video', 'video', 'idle', 0, 10, 10),
                    ('emp-dup-2', 'dept_media', 'Dup 2', '', 'bot', 'dup_role', 'ws-video', 'video', 'idle', 1, 10, 10)",
            [],
        )?;
        conn.execute(
            "INSERT INTO threads (id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms, usage_priority_json, pinned_pool_id)
             VALUES ('thr-ws-match', 'ws-code', 'code', 'coder', 'WS Match', '{}', 'idle', 10, 10, '{\"mode\":\"matrix\"}', NULL),
                    ('thr-global-match', 'ws-code', 'code', 'rust_architect', 'Global Match', '{}', 'idle', 10, 10, '{\"mode\":\"pinned\",\"pool_id\":\"pool_a\"}', 'pool_a'),
                    ('thr-ambig', 'ws-video', 'video', 'dup_role', 'Ambiguous', '{}', 'idle', 10, 10, '{\"mode\":\"matrix\"}', NULL),
                    ('os-pool:media-inbox:ws-video', 'ws-video', 'video', 'ceo', 'Media alerts', '{}', 'idle', 10, 10, '{\"mode\":\"matrix\"}', NULL)",
            [],
        )?;
        conn.execute(
            "INSERT INTO attention_queue (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
             VALUES ('att-inbox', 'video', 'ws-video', 'os-pool:media-inbox:ws-video', 'ambiguous_alert', 3, 'Media job m1', '{\"job_id\":\"m1\"}', 'pending', 10),
                    ('att-normal', 'code', 'ws-code', 'thr-ws-match', 'approval', 1, 'Normal', '{}', 'pending', 10)",
            [],
        )?;
    }

    let db = OsDb::open(&DbConfig::file(&db_path))?;

    // PRAGMA foreign_key_check must be completely clean.
    let fk_violations: i64 = db.with_conn(|conn| {
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let count = stmt.query_map([], |_| Ok(()))?.count();
        Ok(count as i64)
    })?;
    assert_eq!(fk_violations, 0);

    // Unambiguous backfill matched workspace employees; global and ambiguous candidates stayed NULL.
    let thr_ws = db.thread("thr-ws-match")?.unwrap();
    assert_eq!(thr_ws.employee_id.as_deref(), Some("emp-ws-unique"));
    assert!(!thr_ws.usage_priority_explicit);

    let thr_global = db.thread("thr-global-match")?.unwrap();
    assert_eq!(thr_global.employee_id, None);
    assert!(thr_global.usage_priority_explicit);

    let thr_ambig = db.thread("thr-ambig")?.unwrap();
    assert_eq!(thr_ambig.employee_id, None);

    // Synthetic ceo media-inbox thread purged and its attention item converted to thread_id = NULL.
    assert!(db.thread("os-pool:media-inbox:ws-video")?.is_none());
    let migrated_alert = db.attention_item("att-inbox")?.unwrap();
    assert_eq!(migrated_alert.thread_id, None);
    let normal_item = db.attention_item("att-normal")?.unwrap();
    assert_eq!(normal_item.thread_id.as_deref(), Some("thr-ws-match"));

    // Relaxed employees.view_kind accepts 3rd studio IDs like 'research' and rejects blank strings.
    let mut research_emp = sample_employee("emp-research", "dept_engineering", "researcher_custom");
    research_emp.view_kind = "research".into();
    db.save_employee(&research_emp)?;
    assert_eq!(db.employee("emp-research")?.unwrap().view_kind, "research");

    let mut blank_emp = sample_employee("emp-blank", "dept_engineering", "researcher_custom");
    blank_emp.view_kind = "   ".into();
    assert!(db.save_employee(&blank_emp).is_err());

    // Triggers recreated: resolving migrated NULL-thread ambiguous alert resolves telemetry_media_jobs.
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO telemetry_media_jobs (job_id, workspace_id, studio_id, pack, operation, pool_id, endpoint_id, driver_id, status, created_at_ms)
             VALUES ('m1', 'ws-video', 'video', 'gen', 'op', 'pool', 'ep', 'ark', 'ambiguous', 1)",
            [],
        )?;
        Ok(())
    })?;
    assert!(db.resolve_attention("att-inbox", 99)?);
    let job_status: String = db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT status FROM telemetry_media_jobs WHERE job_id = 'm1'",
            [],
            |r| r.get(0),
        )?)
    })?;
    assert_eq!(job_status, "resolved");
    assert!(!db.drain_attention_outbox()?.is_empty());

    // Re-running migration is idempotent.
    db.migrate_idempotent()?;
    Ok(())
}

#[test]
fn migration_0008_upgrades_preexisting_0007_db_and_creates_cleanup_jobs() -> Result<(), DbError> {
    use rusqlite::Connection;

    let temp = TempDb::new()?;
    let db_path = temp.0.join("upgrade_0008.sqlite");
    assert!(OsDb::open_read_only_existing(&db_path)?.is_none());

    {
        let conn = Connection::open(&db_path)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at_ms INTEGER NOT NULL
            );",
        )?;
        for (version, name, sql) in [
            (1_i64, "0001_schema.sql", SCHEMA_SQL),
            (2_i64, "0002_seed_defaults.sql", SEED_DEFAULTS_SQL),
            (
                3_i64,
                "0003_assets_browser_guardrails.sql",
                ASSETS_BROWSER_GUARDRAILS_SQL,
            ),
            (
                4_i64,
                "0004_pool_strategies_and_turn_recovery.sql",
                POOL_STRATEGIES_AND_TURN_RECOVERY_SQL,
            ),
            (
                5_i64,
                "0005_departments_and_employees.sql",
                DEPARTMENTS_AND_EMPLOYEES_SQL,
            ),
            (
                6_i64,
                "0006_extensible_studios_and_integrity.sql",
                EXTENSIBLE_STUDIOS_AND_INTEGRITY_SQL,
            ),
            (
                7_i64,
                "0007_runtime_dispatch_and_scheduler_ledger.sql",
                RUNTIME_DISPATCH_AND_SCHEDULER_LEDGER_SQL,
            ),
        ] {
            conn.execute_batch(sql)?;
            conn.execute(
                "INSERT INTO schema_migrations(version, name, applied_at_ms) VALUES (?1, ?2, 1000)",
                params![version, name],
            )?;
        }

        conn.execute(
            "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws-8', 'video', '/ws8', 'WS8', 10, 10)",
            [],
        )?;
        conn.execute(
            "INSERT INTO job_dispatch_ledger
                (job_id, request_key, dispatch_epoch, pool_id, endpoint_id, endpoint_generation, driver_id, remote_job_id, status, output_rel_path, created_at_ms, updated_at_ms)
             VALUES
                ('job-amb', 'rk-amb', 1, 'pool-media', 'ep-1', 1, 'ark', NULL, 'ambiguous', 'img.png', 10, 10),
                ('job-done', 'rk-done', 1, 'pool-media', 'ep-1', 1, 'ark', 'remote-0', 'completed', 'done.png', 10, 10)",
            [],
        )?;
        conn.execute(
            "INSERT INTO attention_queue
                (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
             VALUES
                ('att-amb', 'video', 'ws-8', NULL, 'ambiguous_alert', 2, 'Ambiguous media job', '{\"job_id\":\"job-amb\"}', 'pending', 10)",
            [],
        )?;
    }

    // Read-only preflight opens existing DB without running 0008 yet.
    {
        let ro = OsDb::open_read_only_existing(&db_path)?.expect("existing sqlite file");
        let max_ver: i64 = ro.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
            r.get(0)
        })?;
        assert_eq!(max_ver, 7);
    }

    let db = OsDb::open(&DbConfig::file(&db_path))?;
    let versions: Vec<i64> = db.select(
        "SELECT version FROM schema_migrations ORDER BY version",
        [],
        |r| r.get(0),
    )?;
    assert!(versions.starts_with(&[1, 2, 3, 4, 5, 6, 7, 8]));

    let fk_violations: i64 = db.with_conn(|conn| {
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let count = stmt.query_map([], |_| Ok(()))?.count();
        Ok(count as i64)
    })?;
    assert_eq!(fk_violations, 0);

    // Preexisting ambiguous row got ambiguous_ever = 1, while completed stayed 0.
    let (amb_ever, done_ever): (i64, i64) = db.with_conn(|conn| {
        let a: i64 = conn.query_row(
            "SELECT ambiguous_ever FROM job_dispatch_ledger WHERE job_id = 'job-amb'",
            [],
            |r| r.get(0),
        )?;
        let d: i64 = conn.query_row(
            "SELECT ambiguous_ever FROM job_dispatch_ledger WHERE job_id = 'job-done'",
            [],
            |r| r.get(0),
        )?;
        Ok((a, d))
    })?;
    assert_eq!(amb_ever, 1);
    assert_eq!(done_ever, 0);

    // Resolving attention item triggers os_pool_resolve_dispatch_ambiguity with proof metadata.
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE attention_queue
             SET status = 'resolved',
                 resolved_at_ms = 555,
                 payload_json = json_set(payload_json, '$.resolution', json('{\"remote_job_id\":\"rem-77\",\"upstream_unbilled_proof\":1,\"proof\":{\"source\":\"operator\"}}'))
             WHERE id = 'att-amb'",
            [],
        )?;
        Ok(())
    })?;
    let (status, remote, unbilled, proof): (String, Option<String>, i64, Option<String>) = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT status, remote_job_id, upstream_unbilled_proof, resolution_proof_json
                 FROM job_dispatch_ledger WHERE job_id = 'job-amb'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?)
        })?;
    assert_eq!(status, "resolved");
    assert_eq!(remote.as_deref(), Some("rem-77"));
    assert_eq!(unbilled, 1);
    assert!(proof.as_deref().unwrap_or("").contains("operator"));

    // cleanup_jobs table enforces status check constraint and stores rows cleanly.
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO cleanup_jobs (thread_id, capture_dir, worktree_key, status, attempts, created_at_ms, updated_at_ms)
             VALUES ('thr-clean', '/tmp/cap', 'wt-1', 'pending', 0, 100, 100)",
            [],
        )?;
        assert!(
            conn.execute(
                "INSERT INTO cleanup_jobs (thread_id, capture_dir, worktree_key, status, attempts, created_at_ms, updated_at_ms)
                 VALUES ('thr-bad', '/tmp/cap', NULL, 'bogus', 0, 100, 100)",
                [],
            )
            .is_err()
        );
        Ok(())
    })?;

    Ok(())
}

#[test]
fn populated_0008_upgrades_to_0013_preserving_quota_and_cleanup_jobs() -> Result<(), DbError> {
    let temp = TempDb::new()?;
    let path = temp.0.join("populated.sqlite");
    {
        let conn = Connection::open(&path)?;
        conn.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, name TEXT, applied_at_ms INTEGER);")?;
        for &(version, name, sql) in &MIGRATIONS[..8] {
            conn.execute_batch(sql)?;
            conn.execute(
                "INSERT INTO schema_migrations VALUES (?1,?2,1)",
                params![version, name],
            )?;
        }
        conn.execute_batch("INSERT INTO quota_cycles(id,pool_id,endpoint_id,window_kind,resets_at_ms,cycle_start_ms,peak_used_fraction)
            VALUES ('b','pool','ep','weekly',10,2,0.9),('a','pool','ep','weekly',10,1,0.5);
            INSERT INTO quota_observations(cycle_id,observed_at_ms,used_fraction,is_saturated) VALUES
            ('b',3,0.3,0),('a',3,0.5,1),('b',8,0.9,0);
            INSERT INTO cleanup_jobs(thread_id,capture_dir,status,created_at_ms,updated_at_ms)
            VALUES ('tid-1','/old/browser_captures/tid-1','pending',1,1),('CON','/unsafe','failed',2,2);")?;
    }
    let db = OsDb::open(&DbConfig::file(path))?;
    db.with_conn(|conn| {
        assert_eq!(conn.query_row("SELECT MAX(version) FROM schema_migrations",[],|r| r.get::<_,i64>(0))?,13);
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check",[],|r| r.get::<_,i64>(0))?,0);
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM quota_cycles",[],|r| r.get::<_,i64>(0))?,1);
        assert_eq!(conn.query_row("SELECT cycle_start_ms,peak_used_fraction FROM quota_cycles WHERE id='a'",[],|r| Ok((r.get::<_,i64>(0)?,r.get::<_,f64>(1)?)))?,(1,0.9));
        let mut stmt = conn.prepare("SELECT id,used_fraction,is_saturated FROM quota_observations WHERE cycle_id='a' ORDER BY id")?;
        let obs = stmt.query_map([],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<Result<Vec<(i64,f64,bool)>,_>>()?;
        assert_eq!(obs,[(1,0.5,true),(3,0.9,false)]);
        for (tid,physical,key) in [("tid-1","/old/browser_captures/tid-1","browser_captures/tid-1".to_string()),("CON","/unsafe",format!("browser_captures/~{}",os_core::locks::sha256_hex(b"CON")))] {
            let row = conn.query_row("SELECT capture_dir, logical_key FROM cleanup_jobs WHERE thread_id=?1",[tid],|r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?;
            assert_eq!(row,(physical.to_owned(),key));
        }
        Ok(())
    })
}
