use super::*;

fn ancestry(db: &os_db::OsDb, tid: &str) -> Vec<os_db::ThreadNode> {
    let thread = db.thread(tid).unwrap().unwrap();
    db.trace_ancestry(thread.active_leaf_id.as_deref().unwrap())
        .unwrap()
}

fn payloads(db: &os_db::OsDb, tid: &str) -> Vec<Value> {
    ancestry(db, tid)
        .into_iter()
        .map(|node| serde_json::from_str(&node.payload_json).unwrap())
        .collect()
}

#[test]
fn cold_hydration_interrupts_running_queued_and_legacy_turns_once() {
    for thread_status in ["running", "blocked", "idle"] {
        let storage = TestDir::default();
        let config = os_db::DbConfig::file(storage.0.join("restart.sqlite"));
        let scheduler = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
        };
        // Dropping this Tokio runtime stops the worker in the middle of a real turn.
        let (thread, done, running, queued, legacy) = scheduler().block_on(async {
            let f = Fixture::with_db(
                Some(os_db::OsDb::open(&config).unwrap()),
                vec![Ok(chat("saved"))],
                false,
                |_, _, _| {},
            );
            let thread = f.thread(native()).await;
            let mut events = f.rt.subscribe();
            let done = f.rt.send_turn(&thread, input("first")).await.unwrap();
            assert_eq!(
                finish(&mut events, &done).await.1,
                TurnFinishStatus::Completed
            );
            let running = f.rt.send_turn(&thread, input("wait")).await.unwrap();
            while !matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::ContextSnapshot { .. }
            ) {}
            let queued =
                f.rt.enqueue_followup(&thread, input("second"))
                    .await
                    .unwrap();
            let legacy =
                f.rt.enqueue_followup(&thread, input("third"))
                    .await
                    .unwrap();
            let rows = payloads(&f.db, &thread);
            assert_eq!(
                rows.iter()
                    .map(|p| p["status"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["completed", "completed", "running", "queued", "queued"]
            );
            f.db.with_conn(|c| {
                c.execute(
                    "UPDATE threads SET status=?2 WHERE id=?1",
                    (&thread, thread_status),
                )?;
                c.execute(
                    "UPDATE thread_nodes SET payload_json=json_remove(payload_json,'$.status')
                    WHERE payload_json->>'turn_id'=?1",
                    [&legacy],
                )?;
                Ok(())
            })
            .unwrap();
            (thread, done, running, queued, legacy)
        });
        scheduler().block_on(async {
            let mut previous_rows = None;
            for _ in 0..2 {
                let db = os_db::OsDb::open(&config).unwrap();
                let cold = Fixture::with_db(Some(db.clone()), vec![], false, |_, _, _| {});
                let state = cold.rt.thread_snapshot(&thread).await.unwrap();
                assert!(state.active_turn_id.is_none() && state.queued_turn_ids.is_empty());
                assert_eq!(
                    state.last_turn,
                    Some((legacy.clone(), TurnFinishStatus::Interrupted))
                );
                assert_eq!(state.turn_statuses[&done], TurnFinishStatus::Completed);
                let rows = payloads(&db, &thread);
                assert_eq!(rows.len(), 5);
                for (turn, payload) in [&running, &queued, &legacy].into_iter().zip(&rows[2..]) {
                    assert_eq!(state.turn_statuses[turn], TurnFinishStatus::Interrupted);
                    assert_eq!(payload["turn_id"], *turn);
                    assert_eq!(payload["status"], "interrupted");
                    assert_eq!(payload["error"], "turn interrupted by process restart");
                    assert_eq!(
                        cold.rt.turn_error(&thread, turn).unwrap().as_deref(),
                        Some("turn interrupted by process restart")
                    );
                }
                let row = db.thread(&thread).unwrap().unwrap();
                assert_eq!(row.status, "error");
                let persisted = (row, rows);
                if let Some(prior) = previous_rows.replace(persisted.clone()) {
                    assert_eq!(prior, persisted);
                }
            }
        });
    }
}

#[tokio::test]
async fn cold_thread_with_no_selected_leaf_exposes_its_interrupted_turn_and_accepts_new_work() {
    let f = Fixture::new(vec![], false);
    let thread = f.thread(native()).await;
    f.db.with_conn(|c| {
        c.execute(
            "INSERT INTO thread_nodes(id, thread_id, turn_seq, kind, payload_json, created_at_ms)
                   VALUES ('detached', ?1, 1, 'message', ?2, 0)",
            (
                &thread,
                json!({"role":"user","turn_id":"lost","text":"old","status":"queued"}).to_string(),
            ),
        )?;
        Ok(())
    })
    .unwrap();
    let cold = Fixture::with_db(
        Some(f.db.clone()),
        vec![Ok(chat("reply"))],
        false,
        |_, _, _| {},
    );
    let state = cold.rt.thread_snapshot(&thread).await.unwrap();
    assert_eq!(
        state.last_turn,
        Some(("lost".into(), TurnFinishStatus::Interrupted))
    );
    assert_eq!(state.turn_statuses["lost"], TurnFinishStatus::Interrupted);
    assert_eq!(
        cold.rt.turn_error(&thread, "lost").unwrap().as_deref(),
        Some("turn interrupted by process restart")
    );
    assert!(cold.rt.transcript(&thread).unwrap().messages.is_empty());
    let mut events = cold.rt.subscribe();
    let turn = cold.rt.send_turn(&thread, input("continue")).await.unwrap();
    assert_eq!(
        finish(&mut events, &turn).await.1,
        TurnFinishStatus::Completed
    );
    assert_eq!(cold.db.thread(&thread).unwrap().unwrap().status, "done");
}

#[tokio::test]
async fn stale_blocked_thread_with_terminal_assistant_recovers_to_idle() {
    let f = Fixture::new(vec![Ok(chat("saved"))], false);
    let thread = f.thread(native()).await;
    let mut events = f.rt.subscribe();
    let turn = f.rt.send_turn(&thread, input("hello")).await.unwrap();
    finish(&mut events, &turn).await;
    f.db.with_conn(|c| {
        c.execute("UPDATE threads SET status='blocked' WHERE id=?1", [&thread])?;
        // Older databases recorded terminal outcomes on the assistant only.
        c.execute(
            "UPDATE thread_nodes SET payload_json=json_remove(payload_json,'$.status')
            WHERE thread_id=?1 AND payload_json->>'role'='user'",
            [&thread],
        )?;
        Ok(())
    })
    .unwrap();
    let cold = Fixture::with_db(Some(f.db.clone()), vec![], false, |_, _, _| {});
    assert_eq!(cold.rt.turn_error(&thread, &turn).unwrap(), None);
    assert_eq!(
        cold.rt.thread_snapshot(&thread).await.unwrap().last_turn,
        Some((turn, TurnFinishStatus::Completed))
    );
    assert_eq!(cold.db.thread(&thread).unwrap().unwrap().status, "idle");
    assert_eq!(payloads(&cold.db, &thread)[1]["status"], "completed");
}

#[tokio::test]
async fn shutdown_closes_admission_and_joins_workers_after_tool_cleanup_and_persistence() {
    let cleanup = Arc::new(Semaphore::new(0));
    let studio = Arc::new(Studio {
        block_tool: true.into(),
        finish_cancelled_tool: Some(cleanup.clone()),
        ..Default::default()
    });
    let f = Fixture::configured(vec![Ok(tool_stream())], false, |cfg, _, _| {
        cfg.studios.insert("studio".into(), studio.clone());
    });
    let rt = &f.rt;
    let thread = f.thread(native()).await;
    let mut events = rt.subscribe();
    let active = rt
        .send_turn(&thread, input("blocking write"))
        .await
        .unwrap();
    while !matches!(
        events.recv().await.unwrap(),
        RuntimeEvent::ToolCallStarted { .. }
    ) {}
    let queued = rt.enqueue_followup(&thread, input("queued")).await.unwrap();
    let other = f.thread(native()).await;
    let other_active = rt
        .send_turn(&other, input("waiting for transport"))
        .await
        .unwrap();
    while !matches!(events.recv().await.unwrap(), RuntimeEvent::ContextSnapshot {thread_id, ..} if thread_id == other)
    {
    }

    let runtime = rt.clone();
    let mut shutdown = tokio::spawn(async move { runtime.shutdown().await });
    tokio::select! {
        _ = &mut shutdown => panic!("shutdown returned with a live writer"),
        _ = studio.tool_cancelled.cancelled() => {}
    }
    assert!(matches!(
        rt.send_turn(&other, input("closed")).await,
        Err(RuntimeError::Conflict(_))
    ));
    assert!(matches!(
        rt.enqueue_followup(&thread, input("closed")).await,
        Err(RuntimeError::Conflict(_))
    ));
    assert_eq!(payloads(&f.db, &thread)[0]["status"], "running");
    // The writer acknowledged cancellation and cannot finish until we release its permit.
    let short_wait = rt.shutdown_with_timeout(std::time::Duration::from_millis(20));
    tokio::time::timeout(std::time::Duration::from_secs(1), short_wait)
        .await
        .expect("short-budget caller must return while the first is waiting");
    assert!(!shutdown.is_finished());
    shutdown.abort();
    assert!(shutdown.await.unwrap_err().is_cancelled());
    let final_waiter = rt.shutdown();
    tokio::pin!(final_waiter);
    assert!(futures_util::FutureExt::now_or_never(&mut final_waiter).is_none());
    cleanup.add_permits(1);
    tokio::time::timeout(std::time::Duration::from_secs(5), final_waiter)
        .await
        .expect("replacement caller joins workers after cleanup");

    for (tid, turns) in [
        (&thread, vec![active, queued]),
        (&other, vec![other_active]),
    ] {
        let state = f.rt.thread_snapshot(tid).await.unwrap();
        assert!(state.active_turn_id.is_none() && state.queued_turn_ids.is_empty());
        assert_eq!(f.db.thread(tid).unwrap().unwrap().status, "error");
        let rows = payloads(&f.db, tid);
        assert_eq!(rows.len(), 2 * turns.len());
        for (turn, pair) in turns.iter().zip(rows.as_chunks::<2>().0) {
            assert_eq!(state.turn_statuses[turn], TurnFinishStatus::Interrupted);
            for node in pair {
                assert_eq!(node["turn_id"], *turn);
                assert_eq!(node["status"], "interrupted");
                assert_eq!(node["error"], "turn interrupted by runtime shutdown");
            }
        }
    }
    assert_eq!(studio.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn sqlite_contention_on_another_thread_leaves_cancellation_responsive() {
    use std::time::Duration;
    let f = Fixture::new(vec![], false);
    let active = f.thread(native()).await;
    let other = f.thread(native()).await;
    let mut events = f.rt.subscribe();
    let turn = f.rt.send_turn(&active, input("wait")).await.unwrap();
    while !matches!(
        events.recv().await.unwrap(),
        RuntimeEvent::ContextSnapshot { .. }
    ) {}
    let db = f.db.clone();
    let (acquired, locked) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let holder = tokio::task::spawn_blocking(move || {
        db.with_conn(|_| {
            acquired.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5))
                .expect("cancel was blocked by SQLite");
            Ok(())
        })
    });
    locked.await.unwrap();
    let admission = f.rt.send_turn(&other, input("next"));
    tokio::pin!(admission);
    assert!(
        tokio::time::timeout(Duration::from_millis(40), &mut admission)
            .await
            .is_err()
    );
    tokio::time::timeout(Duration::from_millis(500), f.rt.cancel(&active))
        .await
        .unwrap()
        .unwrap();
    release.send(()).unwrap();
    holder.await.unwrap().unwrap();
    admission.await.unwrap();
    assert_eq!(
        finish(&mut events, &turn).await.1,
        TurnFinishStatus::Cancelled
    );
    f.rt.shutdown().await;
}

#[tokio::test]
async fn cold_runtime_resumes_the_database_thread_and_forks_structured_history() {
    let project = TestDir::default();
    std::fs::write(project.0.join("image.png"), b"\x89PNG\r\n\x1a\nimage").unwrap();
    let f = Fixture::new(vec![], false);
    let tid = f.thread(native()).await;
    f.db.relink_workspace("ws", project.0.to_str().unwrap(), now_ms())
        .unwrap();
    f.db.insert_thread_node(&os_db::ThreadNode {
        id: "legacy".into(),
        thread_id: tid.clone(),
        parent_node_id: None,
        turn_seq: 1,
        kind: "message".into(),
        payload_json: json!({"role":"assistant","text":"old reply"}).to_string(),
        created_at_ms: now_ms(),
    })
    .unwrap();
    let resumed = Fixture::with_db(
        Some(f.db.clone()),
        vec![Ok(tool_stream()), Ok(chat("new reply"))],
        false,
        |cfg, _, _| {
            cfg.workspaces.clear();
        },
    );
    let mut rx = resumed.rt.subscribe();
    let mut msg = input("see attachment");
    msg.image_paths.push("image.png".into());
    let turn = resumed.rt.enqueue_followup(&tid, msg).await.unwrap();
    let admitted = f.db.thread(&tid).unwrap().unwrap();
    assert_eq!(admitted.status, "running");
    let user =
        f.db.thread_node(admitted.active_leaf_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
    assert_eq!(user.parent_node_id.as_deref(), Some("legacy"));
    assert_eq!(
        serde_json::from_str::<Value>(&user.payload_json).unwrap()["turn_id"],
        turn
    );

    let (leaf, status) = finish(&mut rx, &turn).await;
    assert_eq!(status, TurnFinishStatus::Completed);
    let saved = f.db.thread(&tid).unwrap().unwrap();
    assert_eq!(saved.active_leaf_id.as_deref(), Some(leaf.as_str()));
    assert_eq!(saved.status, "done");
    let rows = ancestry(&f.db, &tid);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].turn_seq, rows[2].turn_seq);
    let reply = serde_json::from_str::<Value>(&rows[2].payload_json).unwrap();
    assert_eq!(reply["text"], "new reply");
    assert_eq!(reply["status"], "completed");
    assert_eq!(reply["canonical_messages"][1]["role"], "tool");

    let expected = serde_json::to_value(resumed.rt.transcript(&tid).unwrap()).unwrap();
    assert_eq!(expected["messages"][0]["text"], "old reply");
    assert_eq!(expected["messages"][1]["images"][0]["mime"], "image/png");
    let cold = Fixture::with_db(Some(f.db.clone()), vec![], false, |_, _, _| {});
    let fork = cold.rt.fork_thread(&tid, &leaf, None).await.unwrap();
    for id in [&tid, &fork.thread_id] {
        assert_eq!(
            serde_json::to_value(cold.rt.transcript(id).unwrap()).unwrap(),
            expected
        );
        assert!(
            ancestry(&cold.db, id)
                .iter()
                .all(|node| &node.thread_id == id)
        );
    }
    assert_ne!(fork.active_leaf_id, saved.active_leaf_id);
    f.rt.switch_track(&tid, cli()).await.unwrap();
    assert_eq!(
        serde_json::from_str::<ExecutionTrack>(&f.db.thread(&tid).unwrap().unwrap().track_json)
            .unwrap(),
        cli()
    );
    let count: i64 = f
        .db
        .with_conn(|conn| Ok(conn.query_row("SELECT count(*) FROM threads", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(count, 2);
}

#[tokio::test]
async fn plugin_panic_commits_a_failed_turn_then_runs_the_queued_turn() {
    let f = Fixture::new(vec![Ok(chat("recovered"))], false);
    f.studio.panic_next_render.store(true, Ordering::SeqCst);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let first = f.rt.send_turn(&tid, input("first")).await.unwrap();
    let next = f.rt.enqueue_followup(&tid, input("next")).await.unwrap();
    let (failed_id, status) = finish(&mut rx, &first).await;
    assert_eq!(status, TurnFinishStatus::Failed);
    assert!(f.db.thread_node(&failed_id).unwrap().is_some());
    assert_eq!(finish(&mut rx, &next).await.1, TurnFinishStatus::Completed);
    let rows = ancestry(&f.db, &tid);
    assert_eq!(
        rows.iter().map(|n| n.turn_seq).collect::<Vec<_>>(),
        [1, 1, 2, 2]
    );
    assert_eq!(rows[1].id, failed_id);
    assert_eq!(rows[2].parent_node_id.as_deref(), Some(failed_id.as_str()));
    assert_eq!(
        serde_json::from_str::<Value>(&rows[1].payload_json).unwrap()["status"],
        "failed"
    );
    assert!(
        f.rt.thread_snapshot(&tid)
            .await
            .unwrap()
            .active_turn_id
            .is_none()
    );
    assert!(
        f.rt.turn_error(&tid, &first)
            .unwrap()
            .unwrap()
            .contains("panicked")
    );
}

#[tokio::test]
async fn queue_and_steer_backpressure_preserve_all_accepted_turns() {
    let f = Fixture::new(vec![], false);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let active = f.rt.send_turn(&tid, input("wait")).await.unwrap();
    while !matches!(
        rx.recv().await.unwrap(),
        RuntimeEvent::ContextSnapshot { .. }
    ) {}
    let steer = SteerMessage {
        source: "test".into(),
        text: "steer".into(),
    };
    let mut accepted = vec![];
    for i in 0..64 {
        accepted.push(
            f.rt.enqueue_followup(&tid, input(&i.to_string()))
                .await
                .unwrap(),
        );
        f.rt.steer(&tid, steer.clone()).await.unwrap();
    }
    let before = f.db.thread(&tid).unwrap().unwrap();
    assert!(f.rt.send_turn(&tid, input("overflow")).await.is_err());
    assert!(f.rt.steer(&tid, steer).await.is_err());
    assert_eq!(
        before.active_leaf_id,
        f.db.thread(&tid).unwrap().unwrap().active_leaf_id
    );
    assert_eq!(ancestry(&f.db, &tid).len(), 65);
    f.transport
        .responses
        .lock()
        .unwrap()
        .extend((0..64).map(|_| Ok(chat("ok"))));
    f.rt.cancel(&tid).await.unwrap();
    assert_eq!(
        finish(&mut rx, &active).await.1,
        TurnFinishStatus::Cancelled
    );
    for turn in &accepted {
        assert_eq!(finish(&mut rx, turn).await.1, TurnFinishStatus::Completed);
    }
    let rows = ancestry(&f.db, &tid);
    assert_eq!(rows.len(), 130);
    assert!(
        rows.as_chunks::<2>()
            .0
            .iter()
            .all(|pair| pair[0].turn_seq == pair[1].turn_seq)
    );
}

#[tokio::test]
async fn sqlite_rejected_admission_rolls_back_the_user_node() {
    let f = Fixture::new(vec![Ok(chat("accepted"))], false);
    let tid = f.thread(native()).await;
    f.db.with_conn(|c| {
        Ok(c.execute_batch(
            "CREATE TEMP TRIGGER reject_running BEFORE UPDATE OF status ON threads
        WHEN NEW.status='running' BEGIN SELECT RAISE(ABORT,'admission rejected'); END",
        )?)
    })
    .unwrap();
    assert!(f.rt.send_turn(&tid, input("rejected")).await.is_err());
    assert!(f.db.thread(&tid).unwrap().unwrap().active_leaf_id.is_none());
    assert!(f.db.list_branch_leaves(&tid).unwrap().is_empty());
    assert!(f.rt.transcript(&tid).unwrap().messages.is_empty());
    f.db.with_conn(|c| Ok(c.execute_batch("DROP TRIGGER reject_running")?))
        .unwrap();
    let mut rx = f.rt.subscribe();
    let id = f.rt.send_turn(&tid, input("retry")).await.unwrap();
    assert_eq!(finish(&mut rx, &id).await.1, TurnFinishStatus::Completed);
}

#[tokio::test]
async fn late_steer_is_persisted_ahead_of_an_admitted_followup() {
    let f = Fixture::new(
        vec![
            Ok(ev(json!({"error":{"message":"stream interrupted"}}))),
            Ok(chat("steered reply")),
            Ok(chat("queued reply")),
        ],
        false,
    );
    f.transport.paced.store(true, Ordering::SeqCst);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();
    let first = f.rt.send_turn(&tid, input("first")).await.unwrap();
    let queued = f.rt.enqueue_followup(&tid, input("queued")).await.unwrap();
    while !matches!(
        rx.recv().await.unwrap(),
        RuntimeEvent::ContextSnapshot { .. }
    ) {}
    f.rt.steer(
        &tid,
        SteerMessage {
            source: "test".into(),
            text: "late".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(finish(&mut rx, &first).await.1, TurnFinishStatus::Failed);
    let late = loop {
        if let RuntimeEvent::TurnStarted { turn_id, .. } = rx.recv().await.unwrap() {
            break turn_id;
        }
    };
    assert_ne!(late, queued);
    assert_eq!(finish(&mut rx, &late).await.1, TurnFinishStatus::Completed);
    assert_eq!(
        finish(&mut rx, &queued).await.1,
        TurnFinishStatus::Completed
    );
    let rows = ancestry(&f.db, &tid);
    assert_eq!(
        rows.iter().map(|n| n.turn_seq).collect::<Vec<_>>(),
        [1, 1, 2, 2, 3, 3]
    );
    let texts: Vec<_> = rows
        .iter()
        .map(|n| serde_json::from_str::<Value>(&n.payload_json).unwrap()["text"].clone())
        .collect();
    assert_eq!(
        texts,
        [
            "first",
            "",
            "late",
            "steered reply",
            "queued",
            "queued reply"
        ]
    );
}

#[tokio::test]
async fn a_missing_studio_fails_the_hydrated_turn_and_keeps_its_history_readable() {
    let f = Fixture::new(vec![], false);
    let tid = f.thread(native()).await;
    let cold = Fixture::with_db(Some(f.db.clone()), vec![], false, |cfg, _, _| {
        cfg.studios.clear();
    });
    let mut rx = cold.rt.subscribe();
    let id = cold.rt.send_turn(&tid, input("hello")).await.unwrap();
    assert_eq!(finish(&mut rx, &id).await.1, TurnFinishStatus::Failed);
    assert!(
        cold.rt
            .turn_error(&tid, &id)
            .unwrap()
            .unwrap()
            .contains("unknown studio")
    );
    assert_eq!(f.rt.transcript(&tid).unwrap().messages.len(), 1);
    assert_eq!(f.db.thread(&tid).unwrap().unwrap().status, "error");
}

#[tokio::test]
async fn a_rejected_assistant_write_reports_only_the_committed_failure() {
    let f = Fixture::new(vec![Ok(chat("rejected"))], false);
    let tid = f.thread(native()).await;
    f.db.with_conn(|c| {
        Ok(c.execute_batch(
            "CREATE TEMP TRIGGER reject_reply BEFORE INSERT ON thread_nodes
        WHEN json_extract(NEW.payload_json,'$.status')='completed'
        BEGIN SELECT RAISE(ABORT,'assistant rejected'); END",
        )?)
    })
    .unwrap();
    let mut rx = f.rt.subscribe();
    let turn = f.rt.send_turn(&tid, input("ask")).await.unwrap();
    let (node, status) = finish(&mut rx, &turn).await;
    assert_eq!(status, TurnFinishStatus::Failed);
    let rows = ancestry(&f.db, &tid);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].id, node);
    let reply: Value = serde_json::from_str(&rows[1].payload_json).unwrap();
    assert_eq!(reply["status"], "failed");
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("assistant rejected")
    );
    assert!(
        f.rt.thread_snapshot(&tid)
            .await
            .unwrap()
            .active_turn_id
            .is_none()
    );
}

#[tokio::test]
async fn switch_branch_updates_db_and_refreshes_cached_transcript() {
    let f = Fixture::new(vec![Ok(chat("first")), Ok(chat("branch-a"))], false);
    let tid = f.thread(native()).await;
    let mut rx = f.rt.subscribe();

    let t1 = f.rt.send_turn(&tid, input("turn 1")).await.unwrap();
    let (leaf_1, status_1) = finish(&mut rx, &t1).await;
    assert_eq!(status_1, TurnFinishStatus::Completed);

    let t2 = f.rt.send_turn(&tid, input("turn 2")).await.unwrap();
    let (leaf_2, status_2) = finish(&mut rx, &t2).await;
    assert_eq!(status_2, TurnFinishStatus::Completed);

    // Confirm cached transcript has both turns before switching.
    assert_eq!(f.rt.transcript(&tid).unwrap().messages.len(), 4);

    // Create a sibling branch manually under leaf_1 so we can switch between leaves.
    let alt = os_db::ThreadNode {
        id: "alt-leaf".into(),
        thread_id: tid.clone(),
        parent_node_id: Some(leaf_1.clone()),
        turn_seq: 2,
        kind: "message".into(),
        payload_json: json!({"role":"assistant","text":"branch-b"}).to_string(),
        created_at_ms: now_ms(),
    };
    f.db.insert_thread_node(&alt).unwrap();
    let other_tid = f.thread(native()).await;
    let other_node = os_db::ThreadNode {
        id: "other-node".into(),
        thread_id: other_tid,
        parent_node_id: None,
        turn_seq: 1,
        kind: "message".into(),
        payload_json: json!({"role":"assistant","text":"foreign"}).to_string(),
        created_at_ms: now_ms(),
    };
    f.db.insert_thread_node(&other_node).unwrap();

    // Cross-thread switch must fail and leave active_leaf_id untouched.
    assert!(f.rt.switch_branch(&tid, "other-node").await.is_err());

    let switched = f.rt.switch_branch(&tid, &leaf_1).await.unwrap();
    assert_eq!(switched.active_leaf_id.as_deref(), Some(leaf_1.as_str()));
    assert_eq!(
        f.db.thread(&tid)
            .unwrap()
            .unwrap()
            .active_leaf_id
            .as_deref(),
        Some(leaf_1.as_str())
    );
    let transcript = f.rt.transcript(&tid).unwrap();
    assert_eq!(transcript.messages.len(), 2);
    assert!(matches!(
        &transcript.messages[1],
        CanonicalMessage::Assistant { text, .. } if text == "first"
    ));

    let back_to_2 = f.rt.switch_branch(&tid, &leaf_2).await.unwrap();
    assert_eq!(back_to_2.active_leaf_id.as_deref(), Some(leaf_2.as_str()));
    assert_eq!(f.rt.transcript(&tid).unwrap().messages.len(), 4);

    let to_alt = f.rt.switch_branch(&tid, "alt-leaf").await.unwrap();
    assert_eq!(to_alt.active_leaf_id.as_deref(), Some("alt-leaf"));
    let alt_transcript = f.rt.transcript(&tid).unwrap();
    assert_eq!(alt_transcript.messages.len(), 3);
    assert!(matches!(
        &alt_transcript.messages[2],
        CanonicalMessage::Assistant { text, .. } if text == "branch-b"
    ));
}

#[tokio::test]
async fn double_persist_failure_halts_queued_turns_and_reconciles_running_state() {
    let f = Fixture::new(vec![Ok(chat("first")), Ok(chat("should not run"))], false);
    let tid = f.thread(native()).await;
    f.db.with_conn(|c| {
        Ok(c.execute_batch(
            "CREATE TEMP TRIGGER reject_all_assistant_inserts BEFORE INSERT ON thread_nodes
             WHEN NEW.payload_json->>'role' = 'assistant'
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )?)
    })
    .unwrap();

    let mut rx = f.rt.subscribe();
    let first = f.rt.send_turn(&tid, input("turn 1")).await.unwrap();
    let second = f.rt.enqueue_followup(&tid, input("turn 2")).await.unwrap();

    let (node_id, status) = finish(&mut rx, &first).await;
    assert_eq!(status, TurnFinishStatus::Failed);

    // Worker must have halted without advancing to turn 2.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    f.rt.shutdown().await;

    assert_eq!(f.transport.requests.lock().unwrap().len(), 1);
    let snap = f.rt.thread_snapshot(&tid).await.unwrap();
    assert!(snap.active_turn_id.is_none());
    assert!(snap.queued_turn_ids.is_empty());
    assert_eq!(
        snap.turn_statuses.get(&first),
        Some(&TurnFinishStatus::Failed)
    );
    assert_eq!(
        snap.turn_statuses.get(&second),
        Some(&TurnFinishStatus::Failed)
    );

    let row = f.db.thread(&tid).unwrap().unwrap();
    assert_eq!(row.status, "error");
    let nodes = f.db.list_thread_nodes(&tid).unwrap();
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[0].id, node_id);
    for node in &nodes {
        let payload: Value = serde_json::from_str(&node.payload_json).unwrap();
        assert_eq!(payload["status"], "failed");
    }
}
