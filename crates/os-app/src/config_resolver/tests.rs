use super::*;
use crate::dto::{ParamPriority, RoleCombinationSlot, UsagePriority};
use os_db::{Department, Employee, OsDb, Workspace};
use os_pool::{EndpointKind, LlmProtocol, PoolEndpoint, QuotaGuardRegistry, QuotaWindowKind};
use os_runtime::ExecutionTrack;

fn endpoint(id: &str, pool_id: &str, models: &[&str]) -> PoolEndpoint {
    PoolEndpoint {
        id: id.into(),
        pool_id: pool_id.into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiCompletions,
            base_url: format!("https://{pool_id}.example.invalid"),
        },
        credential_ref: String::new(),
        models: models.iter().map(|s| (*s).to_string()).collect(),
        weight: 100,
        max_concurrency: 4,
        enabled: true,
    }
}

#[test]
fn clamp_effort_clamps_down_to_model_limits() {
    let (resolved, notice) = clamp_effort("xhigh", "gpt-5.4-mini");
    assert_eq!(resolved, "medium");
    assert!(notice.is_some());

    let (resolved_max, _) = clamp_effort("Max", "gpt-5.4");
    assert_eq!(resolved_max, "xhigh");
}

#[test]
fn resolve_route_and_pure_inputs_match_for_pinned_and_matrix() {
    let db = OsDb::open_in_memory().unwrap();
    let endpoints = vec![
        endpoint("ep_a", "pool_a", &["gpt-5.4"]),
        endpoint("ep_b", "pool_b", &["gpt-5.4"]),
    ];
    let (chain, sub) = resolve_route(
        &db,
        &["pool_a".into()],
        &["pool_b".into()],
        Some("gpt-5.4"),
        &endpoints,
        None,
        None,
        true,
    );
    assert_eq!(chain, vec!["pool_a", "pool_b"]);
    assert_eq!(sub, None);

    let input = ConfigResolutionInput {
        thread: Some(ConfigThreadInput {
            usage_priority: UsagePriority::Pinned {
                pool_id: "pool_a".into(),
            },
            pinned_pool_id: Some("pool_a".into()),
            ..Default::default()
        }),
        combo_hubs: vec![ConfigComboHubInput {
            id: "hub_b".into(),
            primary_track: Some(ExecutionTrack::Native {
                pool_id: "pool_b".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }),
            step_assignments: vec![RoleCombinationSlot {
                role_id: "coder".into(),
                primary_pool_id: "pool_b".into(),
                fallback_pool_ids: vec!["pool_a".into()],
                ..Default::default()
            }],
            param_priority: ParamPriority::Role,
        }],
        request: ConfigRequestInput {
            role_id: "coder".into(),
            studio_id: "code".into(),
            ..Default::default()
        },
        endpoints,
        ..Default::default()
    };
    let plan = resolve_config_from_inputs(&input).unwrap();
    assert_eq!(
        plan.track,
        ExecutionTrack::Native {
            pool_id: "pool_a".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }
    );
}

#[test]
fn resolve_thread_effective_track_keeps_full_chain_while_quota_guard_cools_down() {
    let db = OsDb::open_in_memory().unwrap();
    let guards = QuotaGuardRegistry::new();
    guards.register("pool_s", "pool_b");
    guards.mark_exhausted("pool_s", None, QuotaWindowKind::FiveHour);

    db.insert_workspace(&Workspace {
        id: "ws_1".into(),
        studio_id: "code".into(),
        root_path: "/ws".into(),
        display_name: "WS".into(),
        fingerprint: None,
        created_at_ms: 1,
        last_opened_ms: 1,
    })
    .unwrap();
    db.save_combo_hub(&os_db::ComboHub {
        id: "hub_sb".into(),
        name: "S+B".into(),
        description: String::new(),
        primary_track_json: "null".into(),
        step_assignments_json: serde_json::to_string(&vec![RoleCombinationSlot {
            role_id: "coder".into(),
            primary_pool_id: "pool_s".into(),
            fallback_pool_ids: vec!["pool_b".into()],
            ..Default::default()
        }])
        .unwrap(),
        param_priority: "role".into(),
        is_builtin: false,
        created_at_ms: 1,
        updated_at_ms: 1,
    })
    .unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO threads (id, workspace_id, studio_id, role_id, title, track_json, status, combo_hub_id, usage_priority_json, usage_priority_explicit, archived, created_at_ms, updated_at_ms)
             VALUES ('thr_sb', 'ws_1', 'code', 'coder', 'SB', '{}', 'idle', 'hub_sb', '{\"mode\":\"matrix\"}', 0, 0, 1, 1)",
            [],
        )?;
        Ok(())
    })
    .unwrap();

    let endpoints = vec![
        endpoint("ep_s", "pool_s", &["gpt-5.4"]),
        endpoint("ep_b", "pool_b", &["gpt-5.4"]),
    ];
    let plan = db
        .with_conn(|conn| {
            resolve_thread_effective_track_tx(conn, &endpoints, None, Some(&guards), "thr_sb")
                .map_err(|e| os_db::DbError::InvalidData(e.to_string()))
        })
        .unwrap();
    assert_eq!(
        plan.track,
        ExecutionTrack::Adaptive {
            pool_chain: vec!["pool_s".into(), "pool_b".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        }
    );
    assert!(
        plan.context
            .substituted_from
            .as_deref()
            .is_some_and(|s| s.contains("pool_s -> pool_b"))
    );
}

#[test]
fn unowned_employee_lookup_requires_unique_triplet_match() {
    let db = OsDb::open_in_memory().unwrap();
    db.insert_workspace(&Workspace {
        id: "ws_dup".into(),
        studio_id: "code".into(),
        root_path: "/ws_dup".into(),
        display_name: "WS".into(),
        fingerprint: None,
        created_at_ms: 1,
        last_opened_ms: 1,
    })
    .unwrap();
    db.save_department(&Department {
        id: "dept_dup".into(),
        name: "Dup".into(),
        description: String::new(),
        sort_order: 0,
        created_at_ms: 1,
        updated_at_ms: 1,
    })
    .unwrap();
    for id in ["emp_dup_1", "emp_dup_2"] {
        db.save_employee(&Employee {
            id: id.into(),
            department_id: "dept_dup".into(),
            name: id.into(),
            persona_prompt: String::new(),
            avatar_kind: "orb".into(),
            role_id: "coder".into(),
            method_id: None,
            combo_hub_id: None,
            model_hub_json: "{}".into(),
            workspace_id: Some("ws_dup".into()),
            view_kind: "code".into(),
            status: "idle".into(),
            sort_order: 0,
            created_at_ms: 1,
            updated_at_ms: 1,
        })
        .unwrap();
    }

    let found = db
        .with_conn(|conn| {
            find_employee_for_triplet_conn(conn, None, Some("code"), "ws_dup", "coder")
                .map_err(|e| os_db::DbError::InvalidData(e.to_string()))
        })
        .unwrap();
    assert!(
        found.is_none(),
        "two same-role employees in same studio/workspace must not resolve by LIMIT 1"
    );
}
