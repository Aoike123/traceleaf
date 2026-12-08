use super::*;
use crate::{DispatchIntent, DispatchIntentOptions, DispatchSlotDecision, ResumePollLeaseDecision};

fn submit(router: &ManagedPoolRouter, key: &str) {
    router
        .record_dispatch_intent_with_options(
            DispatchIntent {
                job_id: key.into(),
                request_key: Some(key.into()),
                dispatch_epoch: 7,
                pool_id: "pool".into(),
                endpoint_id: "ep".into(),
                endpoint_generation: 1,
                driver_id: "driver".into(),
                output_rel_path: None,
            },
            DispatchIntentOptions {
                owner_lease_id: Some("sender".into()),
                lease_ttl_ms: Some(60_000),
                request_fingerprint: None,
            },
        )
        .unwrap();
}

#[test]
fn publishing_requires_live_owner_and_blocks_poll_takeover() {
    let db = OsDb::open_in_memory().unwrap();
    for router in [
        ManagedPoolRouter::default(),
        ManagedPoolRouter::with_db([], db.clone()).unwrap(),
    ] {
        submit(&router, "job");
        router
            .record_dispatch_accepted_with_lease("job", 7, Some("sender"), "remote")
            .unwrap();
        let ResumePollLeaseDecision::Claimed { entry } =
            router.claim_resume_poll_lease("job", 7, 60_000).unwrap()
        else {
            panic!("poll owner should acquire the expired lease")
        };
        let owner = entry.owner_lease_id().unwrap();
        let epoch = entry.dispatch_epoch;
        assert!(
            !router
                .transition_to_publishing_with_lease("job", 7, "sender", 60_000)
                .unwrap()
        );
        assert!(
            router
                .transition_to_publishing_with_lease("job", epoch, owner, 60_000)
                .unwrap()
        );
        assert!(matches!(
            router
                .claim_resume_poll_lease("job", epoch, 60_000)
                .unwrap(),
            ResumePollLeaseDecision::NotResumable(_)
        ));
        assert!(matches!(
            router.probe_dispatch_slot("job", false, 4).unwrap(),
            DispatchSlotDecision::InProgress { .. }
        ));
        assert!(
            router
                .renew_dispatch_lease("job", epoch, owner, 60_000)
                .unwrap()
        );
        for stale in [None, Some("sender")] {
            assert!(
                !router
                    .verify_dispatch_lease_owner("job", epoch, stale)
                    .unwrap()
            );
            assert!(
                router
                    .record_dispatch_completed_with_lease("job", epoch, stale, Some("old"))
                    .is_err()
            );
        }
        router
            .record_dispatch_completed_with_lease("job", epoch, Some(owner), Some("output"))
            .unwrap();
    }
}

#[test]
fn unconfirmed_rejection_freezes_and_confirmed_unbilled_releases_slot() {
    let router = ManagedPoolRouter::with_db([], OsDb::open_in_memory().unwrap()).unwrap();
    submit(&router, "uncertain");
    router
        .try_record_outcome_for_dispatch_with_lease(
            "uncertain",
            7,
            Some("sender"),
            EndpointOutcome::ServerError { status: 400 },
        )
        .unwrap();
    assert!(
        router
            .preserve_late_dispatch_confirmation("uncertain", 7, "remote")
            .unwrap()
    );
    assert!(matches!(
        router.probe_dispatch_slot("uncertain", true, 4).unwrap(),
        DispatchSlotDecision::FrozenAmbiguous { .. }
    ));
    let row = router
        .lookup_dispatch_by_job_id("uncertain")
        .unwrap()
        .unwrap();
    assert_eq!(row.remote_job_id.as_deref(), Some("remote"));
    assert!(!row.upstream_unbilled_proof());
    submit(&router, "unbilled");
    assert!(
        !router
            .mark_dispatch_confirmed_rejected_with_lease("unbilled", 7, "other")
            .unwrap()
    );
    assert!(
        router
            .mark_dispatch_confirmed_rejected_with_lease("unbilled", 7, "sender")
            .unwrap()
    );
    assert!(
        router
            .lookup_dispatch_by_job_id("unbilled")
            .unwrap()
            .unwrap()
            .upstream_unbilled_proof()
    );
    assert!(matches!(
        router.probe_dispatch_slot("unbilled", true, 4).unwrap(),
        DispatchSlotDecision::Fresh {
            attempt_index: 1,
            ..
        }
    ));
}

#[test]
fn alert_failure_rolls_back_ledger_and_telemetry_and_restart_repairs_legacy_orphan() {
    let db = OsDb::open_in_memory().unwrap();
    let router = ManagedPoolRouter::with_db([], db.clone()).unwrap();
    submit(&router, "job");
    db.with_conn(|c| {
        Ok(c.execute_batch(
            "CREATE TRIGGER reject_alert BEFORE INSERT ON attention_queue
        BEGIN SELECT RAISE(ABORT, 'injected failure'); END",
        )?)
    })
    .unwrap();
    let ambiguous = || {
        router.try_record_outcome_for_dispatch_with_lease(
            "job",
            7,
            Some("sender"),
            EndpointOutcome::Ambiguous {
                job_id: "job".into(),
                detail: "timeout".into(),
            },
        )
    };
    assert!(ambiguous().is_err());
    assert_eq!(
        router
            .lookup_dispatch_by_job_id("job")
            .unwrap()
            .unwrap()
            .status,
        "submitting"
    );
    assert_eq!(
        db.with_conn(|c| Ok(c.query_row(
            "SELECT count(*) FROM telemetry_media_jobs",
            [],
            |r| r.get::<_, i64>(0)
        )?))
        .unwrap(),
        0
    );
    db.with_conn(|c| {
        Ok(c.execute_batch(
            "DROP TRIGGER reject_alert; UPDATE job_dispatch_ledger SET status='ambiguous'",
        )?)
    })
    .unwrap();
    let restored = ManagedPoolRouter::with_db([], db.clone()).unwrap();
    assert_eq!(restored.ambiguous_alerts().unwrap().len(), 1);
    ambiguous().unwrap();
    ambiguous().unwrap();
    let restarted = ManagedPoolRouter::with_db([], db.clone()).unwrap();
    assert_eq!(restarted.ambiguous_alerts().unwrap().len(), 1);
    assert_eq!(db.pending_attention("video").unwrap().len(), 1);
}

#[tokio::test]
async fn admission_observes_committed_toggle_when_catalog_publisher_is_cancelled() {
    let db = OsDb::open_in_memory().unwrap();
    let ep = endpoint("ep", "pool", 1);
    PoolEndpointStore::upsert_endpoint(&db, &ep).unwrap();
    let router = ManagedPoolRouter::with_db([ep], db.clone()).unwrap();
    let original = router.endpoint_generation("ep").unwrap();
    let request = request("pool", RoutingStrategy::StickyPriority);
    db.with_conn(|c| Ok(c.execute_batch("UPDATE pool_endpoints SET enabled=0 WHERE id='ep'")?))
        .unwrap();
    assert!(matches!(
        router.acquire(request.clone(), token()).await,
        Err(PoolError::NoHealthyEndpoint(_))
    ));
    assert!(router.endpoint_generation("ep").unwrap() > original);
    db.with_conn(|c| Ok(c.execute_batch("UPDATE pool_endpoints SET enabled=1 WHERE id='ep'")?))
        .unwrap();
    assert!(router.acquire(request, token()).await.is_ok());
}

#[test]
fn expired_publisher_cannot_renew_or_commit_and_poller_cannot_take_over() {
    let db = OsDb::open_in_memory().unwrap();
    let router = ManagedPoolRouter::with_db([], db.clone()).unwrap();
    submit(&router, "job");
    assert!(
        router
            .transition_to_publishing_with_lease("job", 7, "sender", 60_000)
            .unwrap()
    );
    db.with_conn(|c| Ok(c.execute_batch("UPDATE job_dispatch_ledger SET lease_expires_at_ms=0")?))
        .unwrap();
    assert!(
        !router
            .renew_dispatch_lease("job", 7, "sender", 60_000)
            .unwrap()
    );
    assert!(
        !router
            .verify_dispatch_lease_owner("job", 7, Some("sender"))
            .unwrap()
    );
    assert!(
        router
            .record_dispatch_completed_with_lease("job", 7, Some("sender"), Some("stale"))
            .is_err()
    );
    assert!(matches!(
        router.claim_resume_poll_lease("job", 7, 60_000).unwrap(),
        ResumePollLeaseDecision::NotResumable(_)
    ));
    let row = router.lookup_dispatch_by_job_id("job").unwrap().unwrap();
    assert_eq!(row.status, "publishing");
    assert!(row.output_rel_path.is_none());
    assert!(matches!(
        router.probe_dispatch_slot("job", false, 4).unwrap(),
        DispatchSlotDecision::FrozenAmbiguous { .. }
    ));
    assert_eq!(db.pending_attention("video").unwrap().len(), 1);
}
