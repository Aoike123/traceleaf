use super::*;

#[test]
fn builtin_catalog_covers_all_requested_families_and_preview_fallbacks() {
    let catalog = PricingCatalog::builtin();
    for id in [
        "claude-sonnet-4-6",
        "gemini-3.1-pro",
        "gpt-5.4",
        "deepseek-reasoner",
        "minimax-m2",
        "glm-4.6",
    ] {
        assert!(catalog.price_for(id).is_some(), "missing {id}");
    }
    let preview = catalog
        .resolve("vendor/orchestrator-sonnet-preview")
        .unwrap();
    assert!(preview.estimated);
    assert_eq!(preview.matched_model, "claude-sonnet-4-6");
    let version = catalog
        .resolve("anthropic/claude-sonnet-4-6-2026-01-01")
        .unwrap();
    assert_eq!(version.matched_model, "claude-sonnet-4-6");
}

#[test]
fn long_context_tier_uses_prompt_input_plus_cache_read() {
    let catalog = PricingCatalog::builtin();
    let base = catalog
        .cost("gemini-3.1-pro", 100_000, 0, 0, 10_000, 0)
        .unwrap();
    assert!(!base.long_context_applied);
    assert!((base.input_cost_usd - 0.2).abs() < 1e-12);
    assert!((base.output_cost_usd - 0.12).abs() < 1e-12);

    let tiered = catalog
        .cost("gemini-3.1-pro", 199_000, 2_000, 0, 10_000, 0)
        .unwrap();
    assert!(tiered.long_context_applied);
    assert!((tiered.input_cost_usd - 0.796).abs() < 1e-12);
    assert!((tiered.output_cost_usd - 0.18).abs() < 1e-12);

    let forced = catalog
        .cost_with_options(
            &CostRequest::new("gemini-3.1-pro")
                .with_usage(10, 0, 0, 100, 0)
                .with_pool("pool"),
        )
        .unwrap();
    assert!(!forced.long_context_applied);
    let mut req = CostRequest::new("gemini-3.1-pro").with_usage(10, 0, 0, 100, 0);
    req.long_context = Some(true);
    assert!(
        catalog
            .cost_with_options(&req)
            .unwrap()
            .long_context_applied
    );
}

#[test]
fn exit_gate_3_output_and_reasoning_are_billed_and_summed_separately() {
    let mut catalog = PricingCatalog::empty();
    catalog.insert_model(
        "test-model",
        ModelPricing::new(1.0, 10.0, 0.1).with_cache_write(1.25),
    );
    let cost = catalog
        .cost("test-model", 1_000_000, 200_000, 100_000, 100_000, 50_000)
        .unwrap();

    assert_eq!(cost.output_tokens, 100_000);
    assert_eq!(cost.reasoning_tokens, 50_000);
    assert!((cost.output_cost_usd - 1.0).abs() < 1e-12);
    assert!((cost.reasoning_cost_usd - 0.5).abs() < 1e-12);
    assert!((cost.input_cost_usd - 1.0).abs() < 1e-12);
    assert!((cost.cache_read_cost_usd - 0.02).abs() < 1e-12);
    assert!((cost.cache_write_cost_usd - 0.125).abs() < 1e-12);
    assert!((cost.total_usd - 2.645).abs() < 1e-12);
    // The total equals the sum of the *five* independent component lines.
    assert!((cost.total_usd - cost.component_sum_usd()).abs() < 1e-12);
    assert!((cost.total_usd - (1.0 + 1.0 + 0.5 + 0.02 + 0.125)).abs() < 1e-12);
}

#[test]
fn pool_discount_multiplier_applies_to_every_separate_line_item() {
    let mut catalog = PricingCatalog::empty();
    catalog.insert_model("m", ModelPricing::new(2.0, 20.0, 0.2));
    catalog.set_pool_discount("sub_pool", 0.5);
    let cost = catalog
        .cost_with_options(
            &CostRequest::new("m")
                .with_usage(1_000_000, 0, 0, 100_000, 40_000)
                .with_pool("sub_pool"),
        )
        .unwrap();
    assert_eq!(cost.pool_discount_multiplier, 0.5);
    assert!((cost.output_cost_usd - 1.0).abs() < 1e-12);
    assert!((cost.reasoning_cost_usd - 0.4).abs() < 1e-12);
    assert!((cost.total_usd - 2.4).abs() < 1e-12);
    assert!((cost.total_usd - cost.component_sum_usd()).abs() < 1e-12);
}

#[test]
fn cache_multipliers_are_derived_from_input_rate() {
    let price = ModelPricing::new(4.0, 20.0, 0.2);
    assert!((price.cache_read_multiplier() - 0.05).abs() < 1e-12);
    assert!((price.cache_write_multiplier() - 1.25).abs() < 1e-12);
}

#[test]
fn catalog_normalizes_keys_preserves_wire_roundtrip_and_rejects_invalid_rates() {
    let mut catalog = PricingCatalog::empty();
    catalog.insert_model("  Claude-Sonnet-4-6 ", ModelPricing::new(3.0, 15.0, 0.3));
    catalog.set_pool_discount("neg_pool", -0.5);
    catalog.set_pool_discount("nan_pool", f64::NAN);

    assert_eq!(catalog.pool_discount(Some("neg_pool")), 1.0);
    assert_eq!(catalog.pool_discount(Some("nan_pool")), 1.0);
    assert!(catalog.resolve("claude-sonnet-4-6").is_some());

    let json = serde_json::to_string(&catalog).unwrap();
    let decoded: PricingCatalog = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, catalog);

    let invalid_json = r#"{
        "models": {
            "bad-model": {
                "input": -1.0,
                "output": 2.0,
                "cache_read": 0.1,
                "cache_write": 1.25,
                "long_context": null
            }
        },
        "pool_discounts": {}
    }"#;
    assert!(serde_json::from_str::<PricingCatalog>(invalid_json).is_err());

    let err = catalog
        .try_insert_model("bad", ModelPricing::new(f64::NAN, 1.0, 0.1))
        .unwrap_err();
    assert!(matches!(err, PricingError::InvalidRate(_)));
    assert!(catalog.models().contains_key("claude-sonnet-4-6"));
    assert_eq!(catalog.pool_discounts().get("neg_pool"), Some(&1.0));
}

#[test]
fn high_token_counts_preserve_precision_and_reject_overflowing_cost() {
    let mut catalog = PricingCatalog::empty();
    catalog.insert_model("m", ModelPricing::new(1.0, 2.0, 0.1));
    let cost = catalog
        .cost(
            "m",
            1_000_000_000,
            500_000_000,
            250_000_000,
            300_000_000,
            700_000_000,
        )
        .unwrap();
    assert_eq!(cost.output_tokens, 300_000_000);
    assert_eq!(cost.reasoning_tokens, 700_000_000);
    assert!((cost.output_cost_usd - 600.0).abs() < 1e-9);
    assert!((cost.reasoning_cost_usd - 1_400.0).abs() < 1e-9);
    assert!((cost.total_usd - cost.component_sum_usd()).abs() < 1e-9);
    assert!(cost.total_usd >= 0.0 && cost.total_usd.is_finite());

    catalog.insert_model("huge", ModelPricing::new(f64::MAX, 1.0, 0.1));
    assert!(matches!(
        catalog.cost("huge", 10_000_000, 0, 0, 0, 0),
        Err(PricingError::InvalidRate(_))
    ));
}
