use super::*;

#[test]
fn strict_state_machine_transitions() {
    let mut t = DeptTicket::new(
        "t-1",
        Department::Research,
        Department::Video,
        "acc-1",
        "Tech 60s",
        2_000,
        1_000,
    );

    // Cannot jump straight to InProgress or Completed
    assert!(matches!(
        t.start(1_100),
        Err(TicketError::InvalidTransition {
            from: TicketState::Open,
            to: TicketState::InProgress
        })
    ));
    assert!(matches!(
        t.complete(None, 1_100),
        Err(TicketError::InvalidTransition {
            from: TicketState::Open,
            to: TicketState::Completed
        })
    ));

    // Claim requires non-empty worker
    assert!(matches!(
        t.claim("   ", 1_100),
        Err(TicketError::MissingField("claimed_by"))
    ));

    t.claim("worker-video-1", 1_100).unwrap();
    assert_eq!(t.state, TicketState::Claimed);
    assert_eq!(t.claimed_by.as_deref(), Some("worker-video-1"));

    // Cannot complete directly from Claimed
    assert!(t.complete(None, 1_200).is_err());

    t.start(1_200).unwrap();
    assert_eq!(t.state, TicketState::InProgress);

    // Block -> InProgress -> Completed
    t.block("waiting render slot", 1_300).unwrap();
    assert_eq!(t.state, TicketState::Blocked);
    t.transition(TicketState::InProgress, None, None, 1_400)
        .unwrap();
    t.complete(Some("rendered".into()), 1_500).unwrap();
    assert_eq!(t.state, TicketState::Completed);

    // Completed is terminal
    assert!(t.escalate("too late", 1_600).is_err());
    assert!(t.transition(TicketState::Open, None, None, 1_600).is_err());
}

#[test]
fn sla_priority_and_atomic_claim_order() {
    let store = InMemoryTicketStore::new();
    let now = 10_000;

    let mut low_overdue = DeptTicket::new(
        "t-overdue-low",
        Department::Research,
        Department::Video,
        "acc-1",
        "Overdue low",
        9_000,
        1_000,
    );
    low_overdue.priority = TicketPriority::Low;

    let mut urgent_future = DeptTicket::new(
        "t-urgent",
        Department::Research,
        Department::Video,
        "acc-1",
        "Urgent future",
        15_000,
        2_000,
    );
    urgent_future.priority = TicketPriority::Urgent;

    let mut normal_earlier = DeptTicket::new(
        "t-normal-1",
        Department::Research,
        Department::Video,
        "acc-1",
        "Normal earlier",
        12_000,
        2_000,
    );
    normal_earlier.priority = TicketPriority::Normal;

    store.insert(normal_earlier).unwrap();
    store.insert(urgent_future).unwrap();
    store.insert(low_overdue).unwrap();

    let first = store
        .claim_next(Department::Video, "w1", now)
        .unwrap()
        .unwrap();
    assert_eq!(first.id, "t-overdue-low");

    let second = store
        .claim_next(Department::Video, "w2", now)
        .unwrap()
        .unwrap();
    assert_eq!(second.id, "t-urgent");

    let third = store
        .claim_next(Department::Video, "w3", now)
        .unwrap()
        .unwrap();
    assert_eq!(third.id, "t-normal-1");

    assert!(
        store
            .claim_next(Department::Video, "w4", now)
            .unwrap()
            .is_none()
    );
}

#[test]
fn cross_department_handoff_envelopes() {
    let r2v = HandoffEnvelope::ResearchToVideo(ResearchProposalHandoff {
        proposal_id: "prop-1".into(),
        title: "AI Chips".into(),
        hook_type: "contrarian".into(),
        angle: "cost per token".into(),
        reference_urls: vec!["https://example.com/rss".into()],
        recommended_method_id: "tech-60s-v3".into(),
        estimated_cost_usd: 1.25,
        dedup_score: 0.12,
    });
    let ticket = r2v
        .into_ticket(
            "tk-r2v",
            "acc-main",
            "Produce AI Chips",
            TicketPriority::High,
            50_000,
            10_000,
        )
        .unwrap();
    assert_eq!(ticket.from_dept, Department::Research);
    assert_eq!(ticket.to_dept, Department::Video);
    assert_eq!(ticket.method_id.as_deref(), Some("tech-60s-v3"));

    assert_eq!(
        HandoffKind::from_departments(Department::Analytics, Department::Research),
        Some(HandoffKind::AnalyticsToResearch)
    );
    assert_eq!(
        HandoffKind::from_departments(Department::Video, Department::Qa),
        Some(HandoffKind::VideoToQa)
    );
    assert_eq!(
        HandoffKind::from_departments(Department::Qa, Department::Ops),
        Some(HandoffKind::QaToOps)
    );
    assert_eq!(
        HandoffKind::from_departments(Department::Research, Department::Ops),
        None
    );
}

#[test]
fn ticket_store_rejects_empty_worker_even_when_empty_and_empty_ids() {
    let store = InMemoryTicketStore::new();
    assert!(matches!(
        store.claim_next(Department::Video, "   ", 1_000),
        Err(TicketError::MissingField("claimed_by"))
    ));

    let empty_id = DeptTicket::new(
        "  ",
        Department::Research,
        Department::Video,
        "acc-1",
        "Title",
        2_000,
        1_000,
    );
    assert!(matches!(
        store.insert(empty_id),
        Err(TicketError::MissingField("id"))
    ));

    let empty_title = DeptTicket::new(
        "tk-1",
        Department::Research,
        Department::Video,
        "acc-1",
        " ",
        2_000,
        1_000,
    );
    assert!(matches!(
        store.insert(empty_title),
        Err(TicketError::MissingField("title"))
    ));
}
