use super::*;
use os_db::{
    DbError,
    rusqlite::{Transaction, TransactionBehavior, params},
};
use serde_json::json;

#[derive(serde::Deserialize)]
struct StoredMessage {
    role: Option<String>,
    text: Option<String>,
    canonical_messages: Option<Vec<CanonicalMessage>>,
    turn_id: Option<String>,
    status: Option<TurnFinishStatus>,
    error: Option<String>,
}

pub(super) fn hydrate(db: &OsDb, tid: &str) -> Result<Thread, RuntimeError> {
    let row = db
        .thread(tid)
        .map_err(error)?
        .ok_or_else(|| RuntimeError::ThreadNotFound(tid.into()))?;
    let mut parent = row.parent_thread_id.clone();
    let mut seen = HashSet::from([tid.to_owned()]);
    let mut depth = 0u8;
    while let Some(id) = parent {
        if !seen.insert(id.clone()) {
            return Err(error("cycle in parent threads"));
        }
        parent = db
            .thread(&id)
            .map_err(error)?
            .ok_or(RuntimeError::ThreadNotFound(id))?
            .parent_thread_id;
        depth = depth.saturating_add(1);
    }
    let mut thread = Thread {
        spec: CreateThreadSpec {
            workspace_id: row.workspace_id,
            studio_id: row.studio_id,
            role_id: row.role_id,
            title: row.title,
            track: serde_json::from_str(&row.track_json).map_err(error)?,
            parent_thread_id: row.parent_thread_id,
        },
        depth,
        workspace: None,
        active: None,
        queue: VecDeque::new(),
        nodes: vec![],
        failures: HashMap::new(),
        last_turn: None,
        turn_statuses: HashMap::new(),
    };
    if let Some(leaf) = row.active_leaf_id {
        for node in db.trace_ancestry(&leaf).map_err(error)? {
            if node.thread_id != tid {
                return Err(error("active leaf belongs to another thread"));
            }
            let stored: StoredMessage = serde_json::from_str(&node.payload_json).map_err(error)?;
            let messages = stored.canonical_messages.unwrap_or_else(|| {
                let text = stored.text.unwrap_or_default();
                match stored.role.as_deref() {
                    Some("user") => vec![CanonicalMessage::User {
                        text,
                        images: vec![],
                    }],
                    Some("assistant") => vec![CanonicalMessage::Assistant {
                        text,
                        calls: vec![],
                        native: None,
                    }],
                    _ => vec![],
                }
            });
            if let (Some(turn), Some(status)) = (stored.turn_id, stored.status) {
                thread.turn_statuses.insert(turn.clone(), status.clone());
                if let Some(reason) = stored.error {
                    thread.failures.insert(turn.clone(), reason);
                }
                thread.last_turn = Some((turn, status));
            }
            thread.nodes.push(Node {
                id: node.id,
                messages,
            });
        }
    }
    Ok(thread)
}

fn user_payload(job: &Job, redactor: &Redactor) -> String {
    let mut focus = json!(job.input.focus_json);
    redactor.value(&mut focus);
    let paths: Vec<_> = job
        .input
        .image_paths
        .iter()
        .map(|p| redactor.text(p))
        .collect();
    json!({
        "role": "user", "turn_id": job.id, "text": job.input.text,
        "image_paths": paths, "focus_json": focus,
    })
    .to_string()
}

fn insert_message(
    tx: &Transaction<'_>,
    tid: &str,
    id: &str,
    parent: Option<&str>,
    seq: i64,
    payload: &str,
    at: i64,
) -> Result<(), DbError> {
    let changed = tx.execute(
        "INSERT INTO thread_nodes
             (id, thread_id, parent_node_id, turn_seq, kind, payload_json, created_at_ms)
         SELECT ?1, id, ?3, ?4, 'message', ?5, ?6 FROM threads
         WHERE id=?2 AND archived=0",
        params![id, tid, parent, seq, payload, at],
    )?;
    if changed != 1 {
        return Err(DbError::Conflict(format!(
            "thread `{tid}` was archived or deleted"
        )));
    }
    Ok(())
}

// Selecting a stale in-memory branch would orphan already accepted work.
fn select_leaf(
    tx: &Transaction<'_>,
    tid: &str,
    previous: Option<&str>,
    leaf: &str,
    status: &str,
    at: i64,
) -> Result<(), DbError> {
    let changed = tx.execute(
        "UPDATE threads SET active_leaf_id=?1, status=?2, updated_at_ms=max(updated_at_ms,?3)
        WHERE id=?4 AND archived=0 AND active_leaf_id IS ?5",
        params![leaf, status, at, tid, previous],
    )?;
    if changed != 1 {
        return Err(DbError::Conflict(format!(
            "thread `{tid}` was archived or its leaf changed during turn"
        )));
    }
    Ok(())
}

pub(super) fn admit(
    db: &OsDb,
    tid: &str,
    parent: Option<&str>,
    job: &Job,
    redactor: &Redactor,
) -> Result<(), RuntimeError> {
    let payload = user_payload(job, redactor);
    db.with_conn(|conn| {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let seq = tx.query_row(
            "SELECT COALESCE(MAX(turn_seq),0)+1 FROM thread_nodes WHERE thread_id=?1",
            [tid],
            |r| r.get(0),
        )?;
        let at = now_ms();
        insert_message(&tx, tid, &job.user_node_id, parent, seq, &payload, at)?;
        select_leaf(&tx, tid, parent, &job.user_node_id, "running", at)?;
        Ok(tx.commit()?)
    })
    .map_err(|err| match err {
        DbError::Conflict(message) => RuntimeError::Conflict(message),
        other => error(other),
    })
}

pub(super) struct FinishedTurn {
    pub user_node_index: usize,
    pub user: CanonicalMessage,
    pub assistant: Node,
    pub status: TurnFinishStatus,
    pub failure: Option<String>,
}

impl FinishedTurn {
    pub fn persist(
        &self,
        db: &OsDb,
        thread: &Thread,
        turn: &Turn,
        late: Option<&Job>,
    ) -> Result<(), RuntimeError> {
        let tid = &turn.ctx.thread_id;
        let user_id = &thread.nodes[self.user_node_index].id;
        let CanonicalMessage::User {
            text: user_text, ..
        } = &self.user
        else {
            return Err(error("expected admitted user message"));
        };
        let user_messages = serde_json::to_string(&[&self.user]).map_err(error)?;
        let text: String = self
            .assistant
            .messages
            .iter()
            .filter_map(|m| match m {
                CanonicalMessage::Assistant { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let payload = json!({
            "role": "assistant", "turn_id": turn.id, "text": text, "status": self.status,
            "canonical_messages": self.assistant.messages, "error": self.failure,
        })
        .to_string();
        let late_payload = late.map(|job| (job, user_payload(job, &turn.redactor)));
        db.with_conn(|conn| {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let at = now_ms();
            let seq: i64 = tx.query_row(
                "UPDATE thread_nodes
                 SET payload_json=json_set(payload_json, '$.text', ?1, '$.canonical_messages', json(?2))
                 WHERE id=?3 AND thread_id=?4 RETURNING turn_seq",
                params![user_text, user_messages, user_id, tid],
                |r| r.get(0),
            )?;
            let mut tail = self.assistant.id.as_str();
            insert_message(&tx, tid, tail, Some(user_id), seq, &payload, at)?;
            if let Some((job, payload)) = late_payload {
                // Late steering precedes explicit followups that already have a reserved turn_seq.
                for pending in &thread.queue {
                    tx.execute(
                        "UPDATE thread_nodes SET turn_seq=turn_seq+1 WHERE id=?1 AND thread_id=?2",
                        params![pending.user_node_id, tid],
                    )?;
                }
                insert_message(&tx, tid, &job.user_node_id, Some(tail), seq + 1, &payload, at)?;
                tail = &job.user_node_id;
            }
            let mut status = match self.status {
                TurnFinishStatus::Completed => "done",
                TurnFinishStatus::Cancelled => "idle",
                TurnFinishStatus::Failed => "error",
            };
            if let Some(next) = thread.queue.front() {
                let changed = tx.execute(
                    "UPDATE thread_nodes SET parent_node_id=?1
                     WHERE id=?2 AND thread_id=?3 AND parent_node_id=?4",
                    params![tail, next.user_node_id, tid, user_id],
                )?;
                if changed != 1 {
                    return Err(DbError::Conflict("queued turn parent changed".into()));
                }
                tail = thread.leaf().expect("queued user node");
            }
            if late.is_some() || !thread.queue.is_empty() {
                status = "running";
            }
            select_leaf(&tx, tid, thread.leaf(), tail, status, at)?;
            Ok(tx.commit()?)
        }).map_err(error)
    }
}
