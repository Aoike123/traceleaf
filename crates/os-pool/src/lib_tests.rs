use super::*;

#[tokio::test]
async fn pool_lease_try_new_validates_invariants_and_exposes_accessors() {
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
    let permit = sem.clone().acquire_owned().await.unwrap();
    let valid_ep = PoolEndpoint {
        id: "ep-1".into(),
        pool_id: "pool-1".into(),
        endpoint_kind: EndpointKind::LlmApi {
            protocol: LlmProtocol::OpenaiResponses,
            base_url: "https://api.example.invalid:8443/v1".into(),
        },
        credential_ref: "vault:k".into(),
        models: vec!["gpt-5".into()],
        weight: 100,
        max_concurrency: 2,
        enabled: true,
    };

    let mut bad_id = valid_ep.clone();
    bad_id.id = "  ".into();
    let p_bad_id = sem.clone().acquire_owned().await.unwrap();
    assert!(PoolLease::try_new(bad_id, None, p_bad_id, 1, 1).is_err());

    let p_bad_gen = sem.clone().acquire_owned().await.unwrap();
    assert!(PoolLease::try_new(valid_ep.clone(), None, p_bad_gen, 0, 1).is_err());

    let lease = PoolLease::try_new(
        valid_ep,
        Some(Zeroizing::new("secret-xyz".into())),
        permit,
        3,
        7,
    )
    .unwrap();
    assert_eq!(lease.endpoint_id(), "ep-1");
    assert_eq!(lease.endpoint().pool_id, "pool-1");
    assert_eq!(lease.generation(), 3);
    assert_eq!(lease.endpoint_generation(), 3);
    assert_eq!(lease.attempt_id(), 7);
    assert_eq!(lease.secret_str(), Some("secret-xyz"));
    assert_eq!(lease.secret().map(|s| s.as_str()), Some("secret-xyz"));
    assert_eq!(lease.origin(), Some("https://api.example.invalid:8443"));
    assert!(lease.credential_digest().starts_with("sha256:"));
    assert!(!lease.credential_digest().contains("secret-xyz"));
}

#[test]
fn extensible_protocols_and_agy_isolated_home_preset_contract() {
    let custom = CliProtocol::Custom("vendor_rpc_v2".into());
    let wire = serde_json::to_string(&custom).unwrap();
    assert_eq!(wire, "\"vendor_rpc_v2\"");
    let parsed: CliProtocol = serde_json::from_str(&wire).unwrap();
    assert_eq!(parsed, custom);
    assert!(!parsed.is_builtin());
    assert_eq!(CliProtocol::from_wire_str("acp").unwrap(), CliProtocol::Acp);
    assert!(CliProtocol::from_wire_str("   ").is_err());

    let mut llm_reg = LlmProtocolRegistry::with_builtins();
    assert_eq!(
        llm_reg.descriptors(),
        builtin_llm_protocol_descriptors().as_slice()
    );
    llm_reg
        .try_register(LlmProtocolDescriptor {
            id: "custom_llm".into(),
            display_name: "Custom LLM".into(),
            wire_family: "openai_completions".into(),
            supports_responses: false,
            is_builtin: false,
        })
        .unwrap();
    assert!(llm_reg.contains("custom_llm"));
    assert!(
        llm_reg
            .try_register(LlmProtocolDescriptor {
                id: "custom_llm".into(),
                display_name: "Dup".into(),
                wire_family: "openai_completions".into(),
                supports_responses: false,
                is_builtin: false,
            })
            .is_err()
    );

    let mut cli_reg = CliProtocolRegistry::with_builtins();
    assert_eq!(
        cli_reg.descriptors(),
        builtin_cli_protocol_descriptors().as_slice()
    );
    cli_reg
        .try_register(CliProtocolDescriptor {
            id: "vendor_rpc_v2".into(),
            display_name: "Vendor RPC".into(),
            transport: "stdio_jsonrpc".into(),
            is_builtin: false,
        })
        .unwrap();
    assert!(cli_reg.contains("vendor_rpc_v2"));
    assert!(
        cli_reg
            .try_register(CliProtocolDescriptor {
                id: "".into(),
                display_name: "Bad".into(),
                transport: "stdio".into(),
                is_builtin: false,
            })
            .is_err()
    );

    let presets = builtin_cli_presets();
    let agy = presets
        .iter()
        .find(|p| p.driver_id == "agy")
        .expect("agy preset must exist");
    assert_eq!(agy.auth_mode, CliAuthMode::IsolatedHome);
}
