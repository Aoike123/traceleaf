use super::*;

#[tokio::test]
async fn updated_subagent_policy_changes_the_tools_offered_to_the_next_turn() {
    let f = Fixture::configured(
        vec![Ok(chat("first")), Ok(chat("second"))],
        false,
        |cfg, _, _| {
            cfg.delegation_resolver = Some(Arc::new(StaticResolver {
                default_track: native(),
                by_pool: HashMap::new(),
            }));
            cfg.delegation_policy.enabled_roles.insert("editor".into());
        },
    );
    let thread = f.thread(native()).await;
    let mut events = f.rt.subscribe();
    for policy in ["always", "off"] {
        f.db.with_conn(|conn| {
            conn.execute(
                "UPDATE execution_guardrails SET subagent_policy=?1 WHERE id=1",
                [policy],
            )?;
            Ok(())
        })
        .unwrap();
        let turn = f.rt.send_turn(&thread, input("work")).await.unwrap();
        assert_eq!(
            finish(&mut events, &turn).await.1,
            TurnFinishStatus::Completed
        );
    }
    let requests = f.transport.requests.lock().unwrap();
    let has_delegate = |body: &Value| {
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == "os_delegate_start")
    };
    assert!(has_delegate(&requests[0].1));
    assert!(!has_delegate(&requests[1].1));
}
#[tokio::test]
async fn cancelling_parent_propagates_to_delegated_child_and_releases_leases() {
    let cleanup_studio = Arc::new(Studio {
        block_tool: true.into(),
        ..Default::default()
    });
    let leases = Arc::new(Leases::default());
    let delegate_stream = ev(json!({"choices":[{
        "delta":{"tool_calls":[{"index":0, "id":"delegate",
            "function":{"name":"os_delegate","arguments":json!({"role_id":"worker","prompt":"wait"}).to_string()}
        }]},
        "finish_reason":"tool_calls"
    }]}))
        + "data: [DONE]\n\n";
    let child_tool_stream = tool_stream();
    let f = Fixture::configured(
        vec![Ok(delegate_stream), Ok(child_tool_stream)],
        false,
        |cfg, cli, _| {
            cfg.studios.insert("studio".into(), cleanup_studio.clone());
            cli.leases = leases.clone();
            cfg.delegation_resolver = Some(Arc::new(StaticResolver {
                default_track: native(),
                by_pool: HashMap::new(),
            }));
            cfg.delegation_policy.enabled_roles.insert("editor".into());
        },
    );
    let parent = f.thread(native()).await;
    let mut events = f.rt.subscribe();
    let parent_turn = f.rt.send_turn(&parent, input("delegate")).await.unwrap();
    let child = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let RuntimeEvent::ToolCallStarted { thread_id, .. } = events.recv().await.unwrap()
                && thread_id != parent
            {
                break thread_id;
            }
        }
    })
    .await
    .unwrap();
    assert!(leases.held.lock().unwrap().contains("resource:a"));

    f.rt.cancel(&parent).await.unwrap();
    let mut parent_status = None;
    let mut child_status = None;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while parent_status.is_none() || child_status.is_none() {
            if let RuntimeEvent::TurnCompleted {
                thread_id,
                turn_id,
                status,
                ..
            } = events.recv().await.unwrap()
            {
                if thread_id == parent && turn_id == parent_turn {
                    parent_status = Some(status);
                } else if thread_id == child {
                    child_status = Some(status);
                }
            }
        }
    })
    .await
    .expect("both parent and child turns must complete with cancellation");
    assert_eq!(parent_status, Some(TurnFinishStatus::Cancelled));
    assert_eq!(child_status, Some(TurnFinishStatus::Cancelled));
    assert!(
        f.rt.thread_snapshot(&child)
            .await
            .unwrap()
            .active_turn_id
            .is_none()
    );
    assert!(leases.held.lock().unwrap().is_empty());
    f.rt.shutdown().await;
}
#[tokio::test]
async fn sync_delegate_completes_on_one_endpoint_with_one_permit() {
    let delegate = ev(json!({"choices":[{
        "delta":{"tool_calls":[{"index":0,"id":"delegate","function":{
            "name":"os_delegate","arguments":json!({"role_id":"worker","prompt":"child"}).to_string()
        }}]},
        "finish_reason":"tool_calls"
    }]}))
        + "data: [DONE]\n\n";
    let f = Fixture::configured(
        vec![
            Ok(delegate),
            Ok(chat("child finished")),
            Ok(chat("parent finished")),
        ],
        false,
        |cfg, cli, _| {
            cfg.delegation_resolver = Some(Arc::new(StaticResolver {
                default_track: native(),
                by_pool: HashMap::new(),
            }));
            cli.pool = Arc::new(os_pool::ManagedPoolRouter::new([PoolEndpoint {
                id: "only".into(),
                pool_id: "api".into(),
                endpoint_kind: EndpointKind::LlmApi {
                    protocol: LlmProtocol::OpenaiCompletions,
                    base_url: "https://only.example".into(),
                },
                credential_ref: String::new(),
                models: vec!["m".into()],
                weight: 1,
                max_concurrency: 1,
                enabled: true,
            }]));
        },
    );
    let parent =
        f.rt.create_thread(CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "studio".into(),
            role_id: "orchestrator".into(),
            title: "single endpoint".into(),
            track: native(),
            employee_id: None,
            parent_thread_id: None,
            combo_hub_id: None,
            usage_priority: None,
            usage_priority_explicit: None,
            pinned_pool_id: None,
        })
        .await
        .unwrap();
    let mut events = f.rt.subscribe();
    let turn =
        f.rt.send_turn(&parent.thread_id, input("delegate"))
            .await
            .unwrap();
    let (_, status) = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        finish_turn(&mut events, &turn),
    )
    .await
    .expect("synchronous delegation held the only endpoint permit");
    assert_eq!(status, TurnFinishStatus::Completed);
    assert!(f.rt.transcript(&parent.thread_id).unwrap().messages.iter().any(|m|
        matches!(m, CanonicalMessage::Tool { result, .. } if result.ok && result.content[0]["text"] == "child finished")
    ));
}
