use super::*;
use os_db::{Department, Employee};

#[test]
fn adaptive_role_routes_round_trip_preserve_track_and_validate_pool_chain() {
    let db = test_db();
    let routes = SqliteRoleRouteTable::new(db.clone());

    let mut route = RoleRoute {
        role_id: "rust_architect".into(),
        studio_id: "code".into(),
        primary_pool_id: "pool-a".into(),
        fallback_pool_ids: vec!["pool-fallback".into()],
    };
    let adaptive = json!({
        "track": "adaptive",
        "pool_chain": ["pool-a", "pool-b"],
        "model": null,
        "reasoning_effort": "high",
        "preferred_cli_backend": "codex"
    });
    routes.upsert_with_track(&route, Some(&adaptive)).unwrap();

    let loaded = routes.get("rust_architect", "code").unwrap().unwrap();
    assert_eq!(loaded.primary_pool_id, "pool-a");
    assert_eq!(loaded.fallback_pool_ids, vec!["pool-fallback"]);
    assert_eq!(
        routes.list_for_studio("code").unwrap()[0].primary_pool_id,
        "pool-a"
    );
    assert_eq!(routes.list_all().unwrap()[0].primary_pool_id, "pool-a");

    // Pool-only upsert with the same pool_chain[0] must preserve the Adaptive track JSON.
    route.fallback_pool_ids.push("pool-extra".into());
    routes.upsert(&route).unwrap();
    let stored_json: Value = serde_json::from_str(
        &db.role_route("rust_architect", "code")
            .unwrap()
            .unwrap()
            .primary_track_json,
    )
    .unwrap();
    assert_eq!(stored_json, adaptive);
    assert_eq!(
        routes
            .get("rust_architect", "code")
            .unwrap()
            .unwrap()
            .fallback_pool_ids,
        vec!["pool-fallback", "pool-extra"]
    );

    // Changing primary_pool_id via pool-only upsert replaces the Adaptive track JSON.
    route.primary_pool_id = "pool-c".into();
    routes.upsert(&route).unwrap();
    let replaced_json: Value = serde_json::from_str(
        &db.role_route("rust_architect", "code")
            .unwrap()
            .unwrap()
            .primary_track_json,
    )
    .unwrap();
    assert_eq!(replaced_json, json!({ "pool_id": "pool-c" }));

    // Invalid Adaptive tracks must be rejected with InvalidArgument.
    for invalid in [
        json!({ "track": "adaptive", "pool_chain": [] }),
        json!({ "track": "adaptive", "pool_chain": ["  ", "pool-b"] }),
        json!({ "track": "adaptive", "pool_chain": ["pool-a", ""] }),
        json!({ "track": "adaptive", "pool_id": "pool-a" }),
    ] {
        assert!(
            matches!(
                routes.upsert_with_track(&route, Some(&invalid)),
                Err(OsError::InvalidArgument(_))
            ),
            "expected InvalidArgument for {invalid}"
        );
    }

    // Legacy / nullable pool_id alongside pool_chain still decodes pool_chain[0]; empty pool_chain fails.
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE role_routes SET primary_track_json = ?1 WHERE role_id = ?2 AND studio_id = ?3",
            (
                r#"{"pool_id":null,"pool_chain":["pool-null-fallback","pool-b"]}"#,
                "rust_architect",
                "code",
            ),
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        routes
            .get("rust_architect", "code")
            .unwrap()
            .unwrap()
            .primary_pool_id,
        "pool-null-fallback"
    );

    db.with_conn(|conn| {
        conn.execute(
            "UPDATE role_routes SET primary_track_json = ?1 WHERE role_id = ?2 AND studio_id = ?3",
            (r#"{"pool_chain":[""]}"#, "rust_architect", "code"),
        )?;
        Ok(())
    })
    .unwrap();
    assert!(matches!(
        routes.get("rust_architect", "code"),
        Err(OsError::Storage(_))
    ));
}

#[test]
fn resolves_0005_controller_roles_and_dynamic_employee_fallback_profiles() {
    let db = test_db();

    for role_id in ["rust_architect", "video_director", "voice_actor"] {
        for tier in ["flagship", "balanced", "budget"] {
            let patch = RoleOverride {
                tier: Some(tier.into()),
                ..Default::default()
            };
            let resolved = resolve_role_binding(
                &db,
                &RoleBindingRequest {
                    role_id,
                    run_override: Some(&patch),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(resolved.role_id, role_id);
            assert_eq!(resolved.tier, tier);
            assert_eq!(resolved.profile_id, format!("{role_id}:{tier}"));
        }
    }

    // Save a dynamic employee in a department; save_employee seeds role_profiles automatically.
    db.save_department(&Department {
        id: "dept-dyn".into(),
        name: "Dynamic".into(),
        description: String::new(),
        sort_order: 0,
        created_at_ms: 1,
        updated_at_ms: 1,
    })
    .unwrap();
    db.save_employee(&Employee {
        id: "emp-dyn".into(),
        department_id: "dept-dyn".into(),
        name: "Motion Designer".into(),
        persona_prompt: String::new(),
        avatar_kind: "bot".into(),
        role_id: "motion_designer".into(),
        method_id: None,
        combo_hub_id: None,
        model_hub_json: "{}".into(),
        workspace_id: None,
        view_kind: "video".into(),
        status: "idle".into(),
        sort_order: 0,
        created_at_ms: 1,
        updated_at_ms: 1,
    })
    .unwrap();

    let seeded = resolve_role_binding(
        &db,
        &RoleBindingRequest {
            role_id: "motion_designer",
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(seeded.profile_id, "motion_designer:balanced");

    // Delete seeded role_profiles to exercise the employee fallback resolver branch.
    db.with_conn(|conn| {
        conn.execute(
            "DELETE FROM role_profiles WHERE role_id = 'motion_designer'",
            [],
        )?;
        Ok(())
    })
    .unwrap();

    let fallback_default = resolve_role_binding(
        &db,
        &RoleBindingRequest {
            role_id: "motion_designer",
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(fallback_default.profile_id, "motion_designer:balanced");
    assert_eq!(fallback_default.model.as_deref(), Some("gpt-5.4-mini"));

    let by_profile_id = RoleOverride {
        profile_id: Some("motion_designer:flagship".into()),
        ..Default::default()
    };
    let fallback_flagship = resolve_role_binding(
        &db,
        &RoleBindingRequest {
            role_id: "motion_designer",
            run_override: Some(&by_profile_id),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(fallback_flagship.tier, "flagship");
    assert_eq!(fallback_flagship.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(fallback_flagship.daily_token_cap, Some(1_000_000));

    let bad_tier = RoleOverride {
        tier: Some("nonexistent".into()),
        ..Default::default()
    };
    assert!(matches!(
        resolve_role_binding(
            &db,
            &RoleBindingRequest {
                role_id: "motion_designer",
                run_override: Some(&bad_tier),
                ..Default::default()
            }
        ),
        Err(OsError::NotFound(_))
    ));

    let wrong_role_profile = RoleOverride {
        profile_id: Some("other_role:budget".into()),
        ..Default::default()
    };
    assert!(matches!(
        resolve_role_binding(
            &db,
            &RoleBindingRequest {
                role_id: "motion_designer",
                run_override: Some(&wrong_role_profile),
                ..Default::default()
            }
        ),
        Err(OsError::NotFound(_))
    ));
}
