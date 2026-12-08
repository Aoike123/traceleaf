use super::*;

#[test]
fn attention_orders_pending_by_priority_then_age_and_resolves_once() -> Result<(), DbError> {
    let db = database()?;
    let low = attention("low", 1, 1);
    let early = attention("early", 3, 2);
    let late = attention("late", 3, 3);
    for item in [&low, &late, &early] {
        db.insert_attention(item)?;
    }
    assert_eq!(
        db.pending_attention("s")?,
        vec![early, late.clone(), low.clone()]
    );
    assert!(db.resolve_attention("early", 5)?);
    assert!(!db.resolve_attention("early", 9)?);
    let item = db.attention_item("early")?.unwrap();
    assert_eq!(item.status, "resolved");
    assert_eq!(item.resolved_at_ms, Some(5));
    assert_eq!(db.pending_attention("s")?, vec![late, low]);
    assert!(db.pending_attention("other")?.is_empty());
    Ok(())
}

#[test]
fn attention_outbox_drains_trigger_events_in_sequence_order() -> Result<(), DbError> {
    let db = database()?;
    let mut first = attention("z", 1, 30);
    let second = attention("a", 1, 20);
    let removed = attention("removed", 1, 10);
    db.insert_attention(&first)?;
    db.with_conn(|conn| {
        second.write(conn, "")?;
        removed.write(conn, "")?;
        conn.execute("DELETE FROM attention_queue WHERE id='removed'", [])?;
        conn.execute(
            "UPDATE attention_queue SET summary='Updated' WHERE id='z'",
            [],
        )?;
        Ok(())
    })?;
    first.summary = "Updated".into();
    assert_eq!(
        db.drain_attention_outbox()?,
        [first.clone(), second, first.clone()]
    );
    assert!(db.drain_attention_outbox()?.is_empty());
    assert_eq!(
        db.with_conn(|conn| Ok(conn.query_row(
            "SELECT count(*) FROM attention_outbox",
            [],
            |row| row.get::<_, i64>(0)
        )?))?,
        0
    );

    assert!(db.resolve_attention(&first.id, 40)?);
    first.status = "resolved".into();
    first.resolved_at_ms = Some(40);
    assert_eq!(db.drain_attention_outbox()?, [first]);
    Ok(())
}

#[tokio::test]
async fn async_db_operations_use_blocking_threads_and_wake_after_commit() -> Result<(), DbError> {
    use std::time::Duration;
    use tokio::time::timeout;

    let db = database()?;
    let wakeup = db.clone().subscribe_attention_wakeup();
    let wait = Duration::from_secs(1);
    // Initial migration and non-attention writes must not emit spurious wakeups.
    db.write_async(|tx| {
        tx.execute(
            "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
             VALUES ('ws-quiet', 'video', '/tmp/ws-quiet', 'Quiet', 1, 1)",
            [],
        )?;
        Ok(())
    })
    .await?;
    tokio::select! {
        biased;
        _ = wakeup.notified() => panic!("unexpected wakeup for non-attention write"),
        _ = std::future::ready(()) => {},
    }
    let runtime_thread = std::thread::current().id();
    let (read_thread, title) = db
        .run(|conn| {
            let title: String =
                conn.query_row("SELECT title FROM threads WHERE id='a'", [], |row| {
                    row.get(0)
                })?;
            Ok((std::thread::current().id(), title))
        })
        .await?;
    assert_ne!(read_thread, runtime_thread);
    assert_eq!(title, "a");

    let first = attention("first", 1, 10);
    db.insert_attention(&first)?;
    timeout(wait, wakeup.notified()).await.unwrap();
    assert_eq!(db.drain_attention_outbox()?, [first]);

    let rolled_back = db
        .write_async(|tx| -> Result<(), DbError> {
            attention("rolled-back", 1, 20).write(tx, "")?;
            Err(DbError::Conflict("rollback".into()))
        })
        .await;
    assert!(matches!(rolled_back, Err(DbError::Conflict(_))));
    assert!(db.attention_item("rolled-back")?.is_none());
    assert!(db.drain_attention_outbox()?.is_empty());
    tokio::select! {
        biased;
        _ = wakeup.notified() => panic!("unexpected wakeup after rollback or drain"),
        _ = std::future::ready(()) => {},
    }

    let committed = attention("committed", 1, 30);
    let item = committed.clone();
    let write_thread = db
        .write_async(move |tx| {
            item.write(tx, "")?;
            Ok(std::thread::current().id())
        })
        .await?;
    assert_ne!(write_thread, runtime_thread);
    timeout(wait, wakeup.notified()).await.unwrap();
    assert_eq!(db.drain_attention_outbox()?, [committed]);
    Ok(())
}

#[test]
fn expired_lease_has_one_winner_across_independent_connections() -> Result<(), DbError> {
    let temp = TempDb::new()?;
    let config = DbConfig::file(temp.0.join("db.sqlite"));
    let db = OsDb::open(&config)?;
    seed(&db)?;
    let first = lease("a", 10);
    assert!(db.try_acquire_lease(&first)?);
    assert!(db.renew_lease(&first, 35, 65)?);
    assert!(!db.try_acquire_lease(&lease("b", 64))?);
    let other = OsDb::open(&config)?;
    let barrier = Barrier::new(2);
    let outcomes = std::thread::scope(|scope| {
        let competing = scope.spawn(|| {
            barrier.wait();
            other.try_acquire_lease(&lease("a", 65))
        });
        barrier.wait();
        (
            db.try_acquire_lease(&lease("b", 65)),
            competing.join().unwrap(),
        )
    });
    let won_b = outcomes.0?;
    assert_ne!(won_b, outcomes.1?);
    assert!(!db.release_lease(&first)?);
    assert!(!db.renew_lease(&first, 66, 100)?);
    let winner = lease(if won_b { "b" } else { "a" }, 65);
    assert_eq!(db.resource_lease("renderer")?, Some(winner.clone()));
    assert!(db.release_lease(&winner)?);
    Ok(())
}

#[test]
fn workspace_and_quota_deletion_cascade_through_foreign_keys() -> Result<(), DbError> {
    let db = database()?;
    let cycle = QuotaCycle {
        id: "cycle".into(),
        pool_id: "p".into(),
        endpoint_id: "e".into(),
        window_kind: "month".into(),
        cycle_start_ms: None,
        resets_at_ms: 100,
        ended_at_ms: None,
        peak_used_fraction: 0.2,
        external_used_fraction: 0.1,
        implied_value_usd: None,
        calibration_json: None,
        frozen: false,
    };
    db.save_quota_cycle(&cycle)?;
    assert_eq!(db.quota_cycle("cycle")?, Some(cycle));
    let obs = db.append_quota_observation("cycle", 9, 0.5, false)?;
    assert_eq!(db.quota_observation(obs)?.unwrap().used_fraction, 0.5);
    assert!(db.append_quota_observation("cycle", 9, 0.9, false).is_err());
    assert!(
        db.append_quota_observation("missing", 9, 0.5, false)
            .is_err()
    );
    db.with_conn(|c| Ok(c.execute("DELETE FROM quota_cycles WHERE id='cycle'", [])?))?;
    assert!(db.quota_observation(obs)?.is_none());

    db.insert_thread_node(&node("root", None, 1))?;
    db.insert_deduped(&call())?;
    db.try_acquire_lease(&lease("a", 10))?;
    db.insert_attention(&attention("review", 1, 10))?;
    db.delete_workspace("w")?;
    assert!(db.thread("a")?.is_none());
    assert!(db.thread_node("root")?.is_none());
    assert!(db.llm_call("call")?.is_none());
    assert!(db.resource_lease("renderer")?.is_none());
    assert!(db.attention_item("review")?.is_none());
    Ok(())
}

#[tokio::test]
async fn selective_attention_wakeup_ignores_unrelated_and_noop_writes() -> Result<(), DbError> {
    use std::time::Duration;
    use tokio::time::timeout;

    let db = database()?;
    let wakeup = db.subscribe_attention_wakeup();

    // Resolving a non-existent attention item must return false and emit no wakeup.
    assert!(!db.resolve_attention("missing-id", 10)?);
    tokio::select! {
        biased;
        _ = wakeup.notified() => panic!("unexpected wakeup for missing attention resolve"),
        _ = std::future::ready(()) => {},
    }

    // Non-attention write_transaction must not wake attention consumer.
    db.write_transaction(|tx| {
        tx.execute("UPDATE threads SET title='updated-title' WHERE id='a'", [])?;
        Ok(())
    })?;
    tokio::select! {
        biased;
        _ = wakeup.notified() => panic!("unexpected wakeup for non-attention write_transaction"),
        _ = std::future::ready(()) => {},
    }

    // Inserting attention wakes once, and resolving wakes once; duplicate resolve does not wake.
    let item = attention("selective-1", 2, 10);
    db.insert_attention(&item)?;
    timeout(Duration::from_secs(1), wakeup.notified())
        .await
        .expect("insert_attention must wake subscriber");
    assert_eq!(db.drain_attention_outbox()?, std::slice::from_ref(&item));

    assert!(db.resolve_attention(&item.id, 20)?);
    timeout(Duration::from_secs(1), wakeup.notified())
        .await
        .expect("pending resolve_attention must wake subscriber");
    let drained = db.drain_attention_outbox()?;
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].status, "resolved");

    assert!(!db.resolve_attention(&item.id, 30)?);
    tokio::select! {
        biased;
        _ = wakeup.notified() => panic!("unexpected wakeup for already-resolved attention"),
        _ = std::future::ready(()) => {},
    }
    Ok(())
}

#[test]
fn attention_outbox_peek_ack_and_quarantine_preserve_siblings() -> Result<(), DbError> {
    let db = database()?;
    let first = attention("att-1", 1, 10);
    let second = attention("att-2", 2, 20);
    db.insert_attention(&first)?;
    db.insert_attention(&second)?;

    // Deleted attention row yields None item while preserving outbox sequence entry.
    let deleted = attention("att-deleted", 1, 30);
    db.with_conn(|conn| {
        deleted.write(conn, "")?;
        conn.execute("DELETE FROM attention_queue WHERE id = 'att-deleted'", [])?;
        Ok(())
    })?;

    let peeked = db.peek_attention_outbox(10)?;
    assert_eq!(peeked.len(), 3);
    assert_eq!(peeked[0].1, "att-1");
    assert_eq!(peeked[0].2.as_ref(), Some(&first));
    assert_eq!(peeked[1].1, "att-2");
    assert_eq!(peeked[1].2.as_ref(), Some(&second));
    assert_eq!(peeked[2].1, "att-deleted");
    assert_eq!(peeked[2].2, None);

    // Non-destructive peek leaves all rows intact.
    assert_eq!(db.peek_attention_outbox(10)?.len(), 3);

    // Quarantine entry 2 and ack entry 3; entry 1 remains pending for retry.
    db.quarantine_attention_outbox(peeked[1].0, &peeked[1].1, "simulated corrupt payload", 999)?;
    assert_eq!(db.ack_attention_outbox(&[peeked[2].0])?, 1);

    let remaining = db.peek_attention_outbox(10)?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, peeked[0].0);

    let quarantined: (String, String, i64) = db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT attention_id, error_message, quarantined_at_ms FROM attention_outbox_quarantine WHERE seq = ?1",
            [peeked[1].0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?)
    })?;
    assert_eq!(
        quarantined,
        (
            "att-2".to_owned(),
            "simulated corrupt payload".to_owned(),
            999
        )
    );

    assert_eq!(db.ack_attention_outbox(&[peeked[0].0])?, 1);
    assert!(db.peek_attention_outbox(10)?.is_empty());
    Ok(())
}
