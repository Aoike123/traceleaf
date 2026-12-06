//! CEO inbox queries and atomic resolution of pending decisions.

use super::{AppState, CommandError, now_ms};
use os_governance::{AttentionItem, AttentionKind};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

fn parse_attention_kind(raw: &str) -> AttentionKind {
    match raw {
        "approval" => AttentionKind::Approval,
        "ask_user" => AttentionKind::AskUser,
        "phase_gate" => AttentionKind::PhaseGate,
        "ambiguous_alert" => AttentionKind::AmbiguousAlert,
        "merge_conflict" => AttentionKind::MergeConflict,
        _ => AttentionKind::Approval,
    }
}

pub fn list_attention_queue_impl(
    state: &AppState,
    include_resolved: Option<bool>,
) -> Result<Vec<AttentionItem>, CommandError> {
    let include_all = include_resolved.unwrap_or(false);
    state
        .db
        .with_conn(|conn| {
            let sql = if include_all {
                "SELECT id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms
                 FROM attention_queue ORDER BY CASE status WHEN 'pending' THEN 0 ELSE 1 END, priority DESC, created_at_ms ASC"
            } else {
                "SELECT id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms
                 FROM attention_queue WHERE status = 'pending' ORDER BY priority DESC, created_at_ms ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], read_attention_item)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .map_err(Into::into)
}

pub(super) fn read_attention_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<AttentionItem> {
    let kind: String = row.get("kind")?;
    let payload: String = row.get("payload_json")?;
    Ok(AttentionItem {
        id: row.get("id")?,
        studio_id: row.get("studio_id")?,
        workspace_id: row.get("workspace_id")?,
        thread_id: row.get("thread_id")?,
        kind: parse_attention_kind(&kind),
        priority: row.get("priority")?,
        summary: row.get("summary")?,
        payload_json: serde_json::from_str(&payload).unwrap_or(Value::Null),
        status: row.get("status")?,
        created_at_ms: row.get("created_at_ms")?,
    })
}

pub(crate) fn take_attention_updates(
    db: &os_db::OsDb,
) -> Result<Vec<AttentionItem>, os_db::DbError> {
    db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let items = tx
            .prepare(
                "SELECT a.* FROM desktop_attention_changes d JOIN attention_queue a ON a.id=d.id
             ORDER BY d.rowid",
            )?
            .query_map([], read_attention_item)?
            .collect::<rusqlite::Result<_>>()?;
        tx.execute("DELETE FROM desktop_attention_changes", [])?;
        tx.commit()?;
        Ok(items)
    })
}

pub fn resolve_attention_item_impl(
    state: &AppState,
    id: &str,
    resolution: Value,
) -> Result<AttentionItem, CommandError> {
    if id.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "attention id must not be empty".into(),
        ));
    }
    let (item, job_id) = state.db.with_conn(|conn| {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let Some(mut item) = tx
            .query_row(
                "SELECT * FROM attention_queue WHERE id=?1",
                [id],
                read_attention_item,
            )
            .optional()?
        else {
            return Ok(Err(CommandError::NotFound(format!(
                "attention item `{id}` not found"
            ))));
        };

        let mut job_id = None;
        if item.kind == AttentionKind::AmbiguousAlert {
            let confirmed = resolution["approved"].is_boolean()
                || matches!(
                    resolution["decision"].as_str(),
                    Some("confirmed_succeeded" | "confirmed_failed" | "confirmed_not_billed")
                );
            if !confirmed {
                return Ok(Err(CommandError::InvalidArgument(
                    "ambiguous alert requires a human decision".into(),
                )));
            }
            if item.status == "pending" {
                let Some(job) = item.payload_json["job_id"]
                    .as_str()
                    .filter(|id| !id.trim().is_empty())
                else {
                    return Ok(Err(CommandError::InvalidArgument(
                        "ambiguous alert is missing its job_id".into(),
                    )));
                };
                job_id = Some(job.to_owned());
            }
        }

        if item.status == "pending" {
            if !item.payload_json.is_object() {
                item.payload_json = json!({"original": item.payload_json});
            }
            item.payload_json["resolution"] = resolution;
            item.status = "resolved".into();
            tx.execute(
                "UPDATE attention_queue SET status='resolved', resolved_at_ms=?2, payload_json=?3
                 WHERE id=?1 AND status='pending'",
                params![id, now_ms(), item.payload_json.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(Ok((item, job_id)))
    })??;

    if let Some(job_id) = job_id {
        state.pool_router.resolve_ambiguous(&job_id);
    }
    Ok(item)
}
