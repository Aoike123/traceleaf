use super::{
    thread_cache::{Node, Thread},
    turn::{Job, Turn},
};
use crate::{
    CanonicalMessage, CreateThreadSpec, RuntimeError, TurnFinishStatus, error, now_ms,
    redaction::Redactor,
};
use os_db::{
    DbError, OsDb,
    rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params},
};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredStatus {
    Queued,
    Running,
    #[serde(untagged)]
    Finished(TurnFinishStatus),
}

#[derive(serde::Deserialize)]
struct StoredMessage {
    role: Option<String>,
    text: Option<String>,
    canonical_messages: Option<Vec<CanonicalMessage>>,
    turn_id: Option<String>,
    status: Option<StoredStatus>,
    error: Option<String>,
}

pub(super) const MAX_CACHED_TURN_OUTCOMES: usize = 256;

// Only the first load of a thread in this runtime may interrupt its admitted turns.
// Recovery and the history exposed to callers use one SQLite snapshot.
pub(super) fn hydrate(conn: &Connection, tid: &str) -> Result<Thread, RuntimeError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(error)?;
    let interrupted = tx
        .execute(
            "UPDATE thread_nodes SET payload_json=json_set(payload_json,
             '$.status','interrupted', '$.error','turn interrupted by process restart')
         WHERE thread_id=?1 AND kind='message' AND payload_json->>'role'='user'
           AND (payload_json->>'status' IS NOT 'interrupted' OR payload_json->>'error' IS NULL)
           AND payload_json->>'turn_id' IS NOT NULL
           AND payload_json->>'turn_id' NOT IN (
             SELECT payload_json->>'turn_id' FROM thread_nodes WHERE thread_id=?1
             AND kind='message' AND payload_json->>'role'='assistant'
             AND payload_json->>'turn_id' IS NOT NULL
             AND payload_json->>'status' IN ('completed','cancelled','failed','interrupted'))",
            [tid],
        )
        .map_err(error)?;
    tx.execute(
        "UPDATE threads SET status=?2, updated_at_ms=max(updated_at_ms,?3)
         WHERE id=?1 AND (status IN ('running','blocked') OR ?4)",
        params![
            tid,
            if interrupted > 0 { "error" } else { "idle" },
            now_ms(),
            interrupted > 0
        ],
    )
    .map_err(error)?;
    let thread = read_thread(&tx, tid)?;
    tx.commit().map_err(error)?;
    Ok(thread)
}

pub(super) fn read_thread(conn: &Connection, tid: &str) -> Result<Thread, RuntimeError> {
    let mut select = conn.prepare_cached(
        "SELECT workspace_id, studio_id, role_id, title, parent_thread_id, employee_id, track_json, active_leaf_id,
                combo_hub_id, usage_priority_json, usage_priority_explicit, pinned_pool_id
         FROM threads WHERE id=?1"
    ).map_err(error)?;
    let (
        workspace_id,
        studio_id,
        role_id,
        title,
        parent_thread_id,
        employee_id,
        track,
        mut leaf,
        combo_hub_id,
        usage_priority_json,
        usage_priority_explicit,
        pinned_pool_id,
    ) = select
        .query_row([tid], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, bool>(10)?,
                row.get::<_, Option<String>>(11)?,
            ))
        })
        .optional()
        .map_err(error)?
        .ok_or_else(|| RuntimeError::ThreadNotFound(tid.into()))?;
    let usage_priority: Option<crate::UsagePriority> =
        serde_json::from_str(&usage_priority_json).map_err(error)?;
    let spec = CreateThreadSpec {
        workspace_id,
        studio_id,
        role_id,
        title,
        parent_thread_id,
        employee_id,
        track: serde_json::from_str(&track).map_err(error)?,
        combo_hub_id,
        usage_priority,
        usage_priority_explicit: Some(usage_priority_explicit),
        pinned_pool_id,
    };
    let mut parent = spec.parent_thread_id.clone();
    let mut seen = HashSet::from([tid.to_owned()]);
    let mut depth = 0u8;
    while let Some(id) = parent {
        if !seen.insert(id.clone()) {
            return Err(error("cycle in parent threads"));
        }
        parent = conn
            .query_row(
                "SELECT parent_thread_id FROM threads WHERE id=?1",
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(error)?
            .ok_or(RuntimeError::ThreadNotFound(id))?;
        depth = depth.saturating_add(1);
    }
    let mut thread = Thread {
        config_version: OsDb::get_config_version_conn(conn)?,
        spec,
        depth,
        workspace: None,
        active: None,
        queue: VecDeque::new(),
        nodes: vec![],
        failures: HashMap::new(),
        last_turn: None,
        turn_statuses: HashMap::new(),
        turn_order: VecDeque::new(),
        last_endpoint_id: None,
    };
    let mut lookup = conn
        .prepare_cached(
            "SELECT parent_node_id, payload_json FROM thread_nodes WHERE id=?1 AND thread_id=?2",
        )
        .map_err(error)?;
    seen.clear();
    // Walk from the selected leaf. The first terminal outcome is the most recent.
    while let Some(node_id) = leaf {
        if !seen.insert(node_id.clone()) {
            return Err(error("cycle in thread ancestry"));
        }
        let (parent, payload) = lookup
            .query_row(params![node_id, tid], |r| {
                Ok((r.get(0)?, r.get::<_, String>(1)?))
            })
            .map_err(error)?;
        leaf = parent;
        let stored: StoredMessage = serde_json::from_str(&payload).map_err(error)?;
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
        if let (Some(turn), Some(StoredStatus::Finished(status))) = (stored.turn_id, stored.status)
        {
            thread.restore_outcome(turn, status, stored.error);
        }
        thread.nodes.push(Node {
            id: node_id,
            messages,
        });
    }
    thread.nodes.reverse();
    // A stale or absent active_leaf_id can leave admitted turns outside the selected
    // ancestry. Their outcomes remain queryable across subsequent cold loads.
    let mut interrupted = conn
        .prepare_cached(
            "SELECT payload_json->>'turn_id', payload_json->>'error' FROM thread_nodes
         WHERE thread_id=?1 AND kind='message' AND payload_json->>'role'='user'
           AND payload_json->>'status'='interrupted' AND payload_json->>'turn_id' IS NOT NULL
         ORDER BY turn_seq DESC, created_at_ms DESC, id DESC",
        )
        .map_err(error)?;
    let rows = interrupted
        .query_map([tid], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .map_err(error)?;
    for row in rows {
        let (turn, reason) = row.map_err(error)?;
        thread.restore_outcome(turn, TurnFinishStatus::Interrupted, reason);
    }
    Ok(thread)
}

pub(super) fn switch_branch(
    conn: &Connection,
    tid: &str,
    leaf: &str,
) -> Result<Thread, RuntimeError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(error)?;
    tx.execute(
        "UPDATE threads SET active_leaf_id=?2 WHERE id=?1",
        (tid, leaf),
    )
    .map_err(error)?;
    // Reading through every parent in this transaction validates membership and cycles.
    let thread = read_thread(&tx, tid)?;
    tx.commit().map_err(error)?;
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
        "role": "user", "turn_id": job.id, "text": job.input.text, "status": "queued",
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

pub(super) async fn admit(
    db: &OsDb,
    tid: &str,
    parent: Option<&str>,
    job: &Job,
    redactor: &Redactor,
    cached_version: i64,
) -> Result<Option<(i64, crate::CreateThreadSpec)>, RuntimeError> {
    let payload = user_payload(job, redactor);
    let tid = tid.to_owned();
    let parent = parent.map(str::to_owned);
    let user_id = job.user_node_id.clone();
    db.write_async(move |tx| {
        let version = OsDb::get_config_version_conn(tx)?;
        let config = if cached_version == version {
            None
        } else {
            let spec = super::thread_cache::read_thread_spec_conn(tx, &tid)
                .map_err(|err| DbError::InvalidData(err.to_string()))?;
            Some((version, spec))
        };
        let seq = tx.query_row(
            "SELECT COALESCE(MAX(turn_seq),0)+1 FROM thread_nodes WHERE thread_id=?1",
            [&tid],
            |r| r.get(0),
        )?;
        let at = now_ms();
        insert_message(tx, &tid, &user_id, parent.as_deref(), seq, &payload, at)?;
        select_leaf(tx, &tid, parent.as_deref(), &user_id, "running", at)?;
        Ok(config)
    })
    .await
    .map_err(|err| match err {
        DbError::Conflict(message) => RuntimeError::Conflict(message),
        other => error(other),
    })
}

pub(super) async fn mark_running(db: &OsDb, user_id: String) -> Result<(), RuntimeError> {
    db.write_async(move |tx| {
        let changed = tx.execute(
            "UPDATE thread_nodes SET payload_json=json_set(payload_json, '$.status','running')
             WHERE id=?1 AND payload_json->>'status'='queued'",
            [&user_id],
        )?;
        if changed != 1 {
            return Err(DbError::Conflict(format!(
                "user node {user_id} is no longer queued"
            )));
        }
        Ok(())
    })
    .await
    .map_err(error)
}

pub(super) struct FinishedTurn {
    pub(super) user_node_index: usize,
    pub(super) user: CanonicalMessage,
    pub(super) assistant: Node,
    pub(super) status: TurnFinishStatus,
    pub(super) failure: Option<String>,
}

impl FinishedTurn {
    pub(super) async fn persist(
        &self,
        db: &OsDb,
        thread: &Thread,
        turn: &Turn,
        late: Option<&Job>,
    ) -> Result<(), RuntimeError> {
        let tid = turn.ctx.thread_id.clone();
        let user_id = thread
            .nodes
            .get(self.user_node_index)
            .map(|node| node.id.clone())
            .ok_or_else(|| error("missing admitted user node"))?;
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
        let late_payload =
            late.map(|job| (job.user_node_id.clone(), user_payload(job, &turn.redactor)));
        let assistant_id = self.assistant.id.clone();
        let user_text = user_text.clone();
        let status = self.status.clone();
        let failure = self.failure.clone();
        let leaf = thread.leaf().map(str::to_owned);
        let queue: Vec<_> = thread
            .queue
            .iter()
            .map(|job| job.user_node_id.clone())
            .collect();
        db.write_async(move |tx| {
            let at = now_ms();
            let seq: i64 = tx.query_row(
                "UPDATE thread_nodes
                 SET payload_json=json_set(payload_json, '$.text', ?1, '$.canonical_messages', json(?2),
                                           '$.status', ?5, '$.error', ?6)
                 WHERE id=?3 AND thread_id=?4 RETURNING turn_seq",
                params![user_text, user_messages, user_id, tid, status.as_str(), failure],
                |r| r.get(0),
            )?;
            let mut tail = assistant_id.as_str();
            insert_message(tx, &tid, tail, Some(&user_id), seq, &payload, at)?;
            if let Some((late_id, payload)) = &late_payload {
                // Late steering precedes explicit followups that already have a reserved turn_seq.
                for pending in &queue {
                    tx.execute(
                        "UPDATE thread_nodes SET turn_seq=turn_seq+1 WHERE id=?1 AND thread_id=?2",
                        params![pending, tid],
                    )?;
                }
                insert_message(tx, &tid, late_id, Some(tail), seq + 1, payload, at)?;
                tail = late_id;
            }
            let mut thread_status = match status {
                TurnFinishStatus::Completed => "done",
                TurnFinishStatus::Cancelled => "idle",
                TurnFinishStatus::Failed | TurnFinishStatus::Interrupted => "error",
            };
            if let Some(next) = queue.first() {
                let changed = tx.execute(
                    "UPDATE thread_nodes SET parent_node_id=?1
                     WHERE id=?2 AND thread_id=?3 AND parent_node_id=?4",
                    params![tail, next, tid, user_id],
                )?;
                if changed != 1 {
                    return Err(DbError::Conflict("queued turn parent changed".into()));
                }
                tail = leaf
                    .as_deref()
                    .ok_or_else(|| DbError::Conflict("missing queued user node leaf".into()))?;
            }
            if late_payload.is_some() || !queue.is_empty() {
                thread_status = "running";
            }
            select_leaf(tx, &tid, leaf.as_deref(), tail, thread_status, at)
        }).await.map_err(error)
    }
}

/// Reconciles active and queued SQLite turn state when both primary and fallback
/// `FinishedTurn::persist` calls fail so no node remains stuck in `running`/`queued`.
pub(super) async fn reconcile_persist_failure(
    db: &OsDb,
    tid: &str,
    user_node_id: &str,
    halted_node_ids: &[String],
    failure: &str,
) -> Result<(), RuntimeError> {
    let tid = tid.to_owned();
    let user_node_id = user_node_id.to_owned();
    let halted_node_ids = halted_node_ids.to_vec();
    let failure = failure.to_owned();
    db.write_async(move |tx| {
        let at = now_ms();
        tx.execute(
            "UPDATE thread_nodes
             SET payload_json = json_set(payload_json, '$.status', 'failed', '$.error', ?1)
             WHERE id = ?2 AND thread_id = ?3
               AND payload_json->>'status' IN ('running', 'queued')",
            params![failure, user_node_id, tid],
        )?;
        for queued_id in &halted_node_ids {
            tx.execute(
                "UPDATE thread_nodes
                 SET payload_json = json_set(
                     payload_json,
                     '$.status', 'failed',
                     '$.error', 'halted after previous turn persistence failure'
                 )
                 WHERE id = ?1 AND thread_id = ?2
                   AND payload_json->>'status' IN ('running', 'queued')",
                params![queued_id, tid],
            )?;
        }
        tx.execute(
            "UPDATE threads
             SET status = 'error', updated_at_ms = max(updated_at_ms, ?2)
             WHERE id = ?1 AND status = 'running'",
            params![tid, at],
        )?;
        Ok(())
    })
    .await
    .map_err(error)
}
