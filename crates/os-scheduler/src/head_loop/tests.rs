use super::*;

#[test]
fn digest_aggregates_all_signals_with_zero_llm_tokens() {
    let now = 100_000;

    let mut blocked = DeptTicket::new(
        "tk-blk",
        Department::Qa,
        Department::Ops,
        "acc-1",
        "Publish clip",
        120_000,
        50_000,
    );
    blocked.claim("ops-1", 51_000).unwrap();
    blocked.start(52_000).unwrap();
    blocked.block("platform captcha handoff", 53_000).unwrap();

    let mut rework_ticket = DeptTicket::new(
        "tk-rw",
        Department::Research,
        Department::Video,
        "acc-2",
        "Render clip",
        120_000,
        50_000,
    );
    rework_ticket.rework_count = 2;

    let overdue_slot = ContentSlot {
        id: "slot-1".into(),
        account_id: "acc-1".into(),
        department: Department::Video,
        topic_title: "Weekly AI Recap".into(),
        topic_hash: "abc123".into(),
        scheduled_at_ms: 90_000,
        deliverable_id: None,
        status: ContentSlotStatus::Planned,
    };

    let published_slot = ContentSlot {
        id: "slot-ok".into(),
        account_id: "acc-1".into(),
        department: Department::Video,
        topic_title: "Published Episode".into(),
        topic_hash: "def456".into(),
        scheduled_at_ms: 80_000,
        deliverable_id: Some("deliv-ok".into()),
        status: ContentSlotStatus::Published,
    };

    let qa_fail = QaFailureSummary {
        deliverable_id: "deliv-bad".into(),
        account_id: Some("acc-2".into()),
        department: Department::Qa,
        method_id: Some("tech-60s".into()),
        score: 48,
        verdict: QaVerdict::EscalateCeo,
        reasons: vec!["Black frame ratio exceeded".into()],
        created_at_ms: 95_000,
    };

    let budget_tripped = AccountBudgetStatus {
        account_id: "acc-3".into(),
        department: Department::Video,
        daily_spend_usd: 15.20,
        daily_budget_usd: 15.00,
        monthly_spend_usd: 120.00,
        monthly_budget_usd: 300.00,
        circuit_broken: true,
        reason: Some("daily cap reached".into()),
    };

    let report = generate_ceo_digest(&DigestInput {
        generated_at_ms: now,
        tickets: vec![blocked, rework_ticket],
        content_slots: vec![overdue_slot, published_slot],
        qa_failures: vec![qa_fail],
        account_budgets: vec![budget_tripped],
    });

    assert_eq!(report.llm_tokens_used, 0);
    assert_eq!(report.attention_items.len(), 5);
    assert_eq!(
        report.attention_items[0].category,
        DigestCategory::BudgetCircuitBreak
    );
    assert_eq!(
        report.attention_items[1].category,
        DigestCategory::QaEscalation
    );
    assert_eq!(
        report.attention_items[2].category,
        DigestCategory::TicketBlocked
    );
    assert_eq!(
        report.attention_items[3].category,
        DigestCategory::ReworkWatchdog
    );
    assert_eq!(
        report.attention_items[4].category,
        DigestCategory::ContentSlotOverdue
    );
    assert!(report.to_markdown().contains("Meridian CEO Digest"));
}

#[test]
fn digest_includes_overdue_slot_and_deterministic_ordering() {
    let input = DigestInput {
        generated_at_ms: 50_000,
        tickets: Vec::new(),
        content_slots: vec![
            ContentSlot {
                id: "slot-b".into(),
                account_id: "acc-1".into(),
                department: Department::Video,
                topic_title: "Slot B".into(),
                topic_hash: "h2".into(),
                scheduled_at_ms: 40_000,
                deliverable_id: None,
                status: ContentSlotStatus::InProduction,
            },
            ContentSlot {
                id: "slot-a".into(),
                account_id: "acc-1".into(),
                department: Department::Video,
                topic_title: "Slot A".into(),
                topic_hash: "h1".into(),
                scheduled_at_ms: 40_000,
                deliverable_id: None,
                status: ContentSlotStatus::Planned,
            },
        ],
        qa_failures: Vec::new(),
        account_budgets: Vec::new(),
    };

    let r1 = generate_ceo_digest(&input);
    let r2 = generate_ceo_digest(&input);
    assert_eq!(r1, r2);
    assert_eq!(r1.attention_items.len(), 2);
    assert_eq!(r1.attention_items[0].source_id, "slot-a");
    assert_eq!(r1.attention_items[1].source_id, "slot-b");
}

#[test]
fn non_finite_account_budget_trips_circuit_break_fail_closed() {
    let report = generate_ceo_digest(&DigestInput {
        generated_at_ms: 50_000,
        tickets: Vec::new(),
        content_slots: Vec::new(),
        qa_failures: Vec::new(),
        account_budgets: vec![AccountBudgetStatus {
            account_id: "acc-nan".into(),
            department: Department::Video,
            daily_spend_usd: f64::NAN,
            daily_budget_usd: 10.0,
            monthly_spend_usd: 0.0,
            monthly_budget_usd: 100.0,
            circuit_broken: false,
            reason: None,
        }],
    });
    assert_eq!(report.attention_items.len(), 1);
    assert_eq!(
        report.attention_items[0].category,
        DigestCategory::BudgetCircuitBreak
    );
}
