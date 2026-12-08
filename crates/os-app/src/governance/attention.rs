use os_core::time::now_ms;
use os_db::{
    AttentionItem as DbAttentionItem, OsDb,
    rusqlite::{self, types::Type},
};
use os_governance::{
    AttentionItem, AttentionKind, attention::resolve_attention_with_proof,
    resolve_attention_and_apply,
};
use serde_json::Value;

use crate::{MeridianApp, error::AppError};

/// Maximum number of `attention_outbox` rows returned by a single [`MeridianApp::peek_attention_updates`] call.
///
/// Bounding each peek keeps desktop event forwarding responsive on bursty queues while still
/// draining typical notification batches in one pass.
const ATTENTION_PEEK_LIMIT: usize = 1024;

/// Single non-destructive entry peeked from `attention_outbox` with per-row decode outcome.
#[derive(Clone, Debug)]
pub struct AttentionOutboxEntry {
    pub seq: i64,
    pub attention_id: String,
    pub item: Result<AttentionItem, String>,
}

fn parse_attention_kind(raw: &str) -> Result<AttentionKind, String> {
    match raw {
        "approval" => Ok(AttentionKind::Approval),
        "ask_user" => Ok(AttentionKind::AskUser),
        "phase_gate" => Ok(AttentionKind::PhaseGate),
        "ambiguous_alert" => Ok(AttentionKind::AmbiguousAlert),
        "merge_conflict" => Ok(AttentionKind::MergeConflict),
        other => Err(format!("invalid attention_queue.kind: {other}")),
    }
}

fn sql_conversion_err(
    row: &rusqlite::Row<'_>,
    column: &str,
    err: Box<dyn std::error::Error + Send + Sync>,
) -> rusqlite::Error {
    let idx = row.as_ref().column_index(column).unwrap_or(0);
    rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, err)
}

pub(super) fn row_to_attention_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<AttentionItem> {
    let kind_raw: String = row.get("kind")?;
    let kind = parse_attention_kind(&kind_raw)
        .map_err(|msg| sql_conversion_err(row, "kind", msg.into()))?;
    let payload: String = row.get("payload_json")?;
    let payload_json: Value = serde_json::from_str(&payload)
        .map_err(|err| sql_conversion_err(row, "payload_json", Box::new(err)))?;
    Ok(AttentionItem {
        id: row.get("id")?,
        studio_id: row.get("studio_id")?,
        workspace_id: row.get("workspace_id")?,
        thread_id: row.get("thread_id")?,
        kind,
        priority: row.get("priority")?,
        summary: row.get("summary")?,
        payload_json,
        status: row.get("status")?,
        created_at_ms: row.get("created_at_ms")?,
    })
}

fn db_to_domain_attention(row: DbAttentionItem) -> Result<AttentionItem, AppError> {
    let kind = parse_attention_kind(&row.kind).map_err(AppError::Database)?;
    let priority = i32::try_from(row.priority).map_err(|_| {
        AppError::Database(format!("attention priority out of range: {}", row.priority))
    })?;
    let payload_json = serde_json::from_str(&row.payload_json)
        .map_err(|err| AppError::Database(format!("invalid attention payload_json: {err}")))?;
    Ok(AttentionItem {
        id: row.id,
        studio_id: row.studio_id,
        workspace_id: row.workspace_id,
        thread_id: row.thread_id,
        kind,
        priority,
        summary: row.summary,
        payload_json,
        status: row.status,
        created_at_ms: row.created_at_ms,
    })
}

pub(super) fn list_attention_queue_sync(
    db: &OsDb,
    include_resolved: Option<bool>,
) -> Result<Vec<AttentionItem>, AppError> {
    let include_all = include_resolved.unwrap_or(false);
    db.with_conn(|conn| {
        let sql = if include_all {
            "SELECT id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms
             FROM attention_queue ORDER BY CASE status WHEN 'pending' THEN 0 ELSE 1 END, priority DESC, created_at_ms ASC"
        } else {
            "SELECT id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms
             FROM attention_queue WHERE status = 'pending' ORDER BY priority DESC, created_at_ms ASC"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], row_to_attention_item)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .map_err(AppError::from)
}

impl MeridianApp {
    pub async fn list_attention_queue(
        &self,
        include_resolved: Option<bool>,
    ) -> Result<Vec<AttentionItem>, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || list_attention_queue_sync(&db, include_resolved))
            .await
            .map_err(|e| AppError::Runtime(format!("list attention queue failed: {e}")))?
    }

    pub async fn take_attention_updates(&self) -> Result<Vec<AttentionItem>, AppError> {
        let db = self.db.clone();
        let rows = tokio::task::spawn_blocking(move || db.drain_attention_outbox())
            .await
            .map_err(|e| AppError::Runtime(format!("drain attention outbox failed: {e}")))??;
        rows.into_iter().map(db_to_domain_attention).collect()
    }

    /// Peeks pending attention outbox rows in sequence order without deleting them.
    ///
    /// Outbox rows whose underlying `attention_queue` entry was already deleted are acked cleanly
    /// while surviving rows yield per-row [`Result<AttentionItem, String>`] so a single corrupt
    /// payload never blocks sibling notifications.
    ///
    /// # Errors
    /// Returns [`AppError::Runtime`] if the blocking task fails to join, or [`AppError::Database`]
    /// if querying the outbox fails.
    pub async fn peek_attention_updates(&self) -> Result<Vec<AttentionOutboxEntry>, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let rows = db.peek_attention_outbox(ATTENTION_PEEK_LIMIT)?;
            let mut orphaned_seqs = Vec::new();
            let mut entries = Vec::with_capacity(rows.len());
            for (seq, attention_id, maybe_row) in rows {
                let Some(row) = maybe_row else {
                    orphaned_seqs.push(seq);
                    continue;
                };
                let item = db_to_domain_attention(row).map_err(|err| err.to_string());
                entries.push(AttentionOutboxEntry {
                    seq,
                    attention_id,
                    item,
                });
            }
            if !orphaned_seqs.is_empty() {
                db.ack_attention_outbox(&orphaned_seqs)?;
            }
            Ok::<_, AppError>(entries)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("peek attention outbox failed: {e}")))?
    }

    /// Acknowledges delivered `attention_outbox` sequence numbers so they are removed from the queue.
    ///
    /// # Errors
    /// Returns [`AppError::Runtime`] if the blocking task fails to join, or [`AppError::Database`]
    /// if deleting the acknowledged sequence numbers fails.
    pub async fn ack_attention_updates(&self, seqs: &[i64]) -> Result<(), AppError> {
        if seqs.is_empty() {
            return Ok(());
        }
        let db = self.db.clone();
        let owned = seqs.to_vec();
        tokio::task::spawn_blocking(move || db.ack_attention_outbox(&owned))
            .await
            .map_err(|e| AppError::Runtime(format!("ack attention outbox failed: {e}")))??;
        Ok(())
    }

    /// Quarantines a poisoned `attention_outbox` row so it no longer blocks sibling notifications.
    ///
    /// # Errors
    /// Returns [`AppError::Runtime`] if the blocking task fails to join, or [`AppError::Database`]
    /// if moving the entry into `attention_outbox_quarantine` fails.
    pub async fn quarantine_attention_update(
        &self,
        seq: i64,
        attention_id: &str,
        error_message: &str,
    ) -> Result<(), AppError> {
        let db = self.db.clone();
        let aid = attention_id.to_owned();
        let msg = error_message.to_owned();
        let ts = now_ms();
        tokio::task::spawn_blocking(move || db.quarantine_attention_outbox(seq, &aid, &msg, ts))
            .await
            .map_err(|e| AppError::Runtime(format!("quarantine attention outbox failed: {e}")))??;
        Ok(())
    }

    pub async fn resolve_attention_item(
        &self,
        id: &str,
        mut resolution: Value,
    ) -> Result<AttentionItem, AppError> {
        if id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "attention id must not be empty".into(),
            ));
        }
        if let Some(obj) = resolution.as_object_mut()
            && !obj.get("proof").is_some_and(|val| !val.is_null())
            && let Some(alias) = obj.get("resolution_proof").cloned()
        {
            obj.insert("proof".into(), alias);
        }
        let db = self.db.clone();
        let id_owned = id.to_owned();
        let (item, job_id) = tokio::task::spawn_blocking(move || {
            resolve_attention_and_apply(&db, &id_owned, resolution)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("resolve attention failed: {e}")))??;

        if let Some(job_id) = job_id {
            self.pool_router.resolve_ambiguous(&job_id);
        }
        Ok(item)
    }

    /// Resolves an attention item while propagating optional remote job and unbilled proof data.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::InvalidArgument`] when `id` is empty or proof metadata is malformed,
    /// [`AppError::NotFound`] when the attention item does not exist, or [`AppError::Database`] on
    /// persistence failures.
    pub async fn resolve_attention_item_with_proof(
        &self,
        id: &str,
        mut resolution: Value,
        remote_job_id: Option<&str>,
        upstream_unbilled_proof: bool,
        proof: Option<Value>,
    ) -> Result<AttentionItem, AppError> {
        if id.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "attention id must not be empty".into(),
            ));
        }
        let normalized_proof = match proof {
            Some(val) if !val.is_null() => Some(val),
            _ => resolution
                .as_object_mut()
                .and_then(|obj| obj.get("resolution_proof").cloned())
                .filter(|val| !val.is_null()),
        };
        let db = self.db.clone();
        let id_owned = id.to_owned();
        let remote_owned = remote_job_id.map(str::to_owned);
        let (item, job_id) = tokio::task::spawn_blocking(move || {
            resolve_attention_with_proof(
                &db,
                &id_owned,
                resolution,
                remote_owned.as_deref(),
                upstream_unbilled_proof,
                normalized_proof,
            )
        })
        .await
        .map_err(|e| AppError::Runtime(format!("resolve attention failed: {e}")))??;

        if let Some(job_id) = job_id {
            self.pool_router.resolve_ambiguous(&job_id);
        }
        Ok(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use os_runtime::{CreateThreadSpec, ExecutionTrack};

    #[tokio::test]
    async fn peek_ack_and_quarantine_isolate_corrupt_rows_and_retry_failed_emits() {
        let app = MeridianApp::in_memory().unwrap();
        let ws_root =
            std::env::temp_dir().join(format!("meridian-attn-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&ws_root).unwrap();
        app.register_workspace("video", ws_root.to_str().unwrap(), None)
            .await
            .unwrap();
        let ws_id = app.get_bootstrap_state().await.unwrap().workspaces[0]
            .id
            .clone();
        let thr = app
            .create_thread(CreateThreadSpec {
                workspace_id: ws_id.clone(),
                studio_id: "video".into(),
                role_id: "director".into(),
                title: "Outbox test".into(),
                employee_id: None,
                parent_thread_id: None,
                track: ExecutionTrack::Native {
                    pool_id: "api".into(),
                    model: "gpt-5.4".into(),
                    reasoning_effort: None,
                },
                combo_hub_id: None,
                usage_priority: None,
                usage_priority_explicit: None,
                pinned_pool_id: None,
            })
            .await
            .unwrap();

        let tid = thr.thread_id.clone();
        app.db()
            .write_async(move |tx| {
                for (id, payload) in [
                    ("att-valid-1", r#"{"ok":1}"#),
                    ("att-corrupt", "{not-json"),
                    ("att-valid-2", r#"{"ok":2}"#),
                ] {
                    tx.execute(
                        "INSERT INTO attention_queue
                         (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
                         VALUES (?1, 'video', ?2, ?3, 'approval', 1, ?1, ?4, 'pending', 100)",
                        os_db::rusqlite::params![id, ws_id, tid, payload],
                    )?;
                }
                Ok(())
            })
            .await
            .unwrap();

        // First pass: valid-1 succeeds and is acked, corrupt is quarantined, valid-2 simulates emit failure (not acked).
        let peek1 = app.peek_attention_updates().await.unwrap();
        assert_eq!(peek1.len(), 3);
        assert!(peek1[0].item.is_ok());
        assert!(peek1[1].item.is_err());
        assert!(peek1[2].item.is_ok());

        app.ack_attention_updates(&[peek1[0].seq]).await.unwrap();
        let err_msg = peek1[1].item.as_ref().unwrap_err();
        app.quarantine_attention_update(peek1[1].seq, &peek1[1].attention_id, err_msg)
            .await
            .unwrap();

        // Second pass: valid-2 was un-acked so it retries cleanly while valid-1 and corrupt are gone from outbox.
        let peek2 = app.peek_attention_updates().await.unwrap();
        assert_eq!(peek2.len(), 1);
        assert_eq!(peek2[0].attention_id, "att-valid-2");
        assert!(peek2[0].item.is_ok());

        app.ack_attention_updates(&[peek2[0].seq]).await.unwrap();
        assert!(app.peek_attention_updates().await.unwrap().is_empty());

        let q_count: i64 = app
            .db()
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM attention_outbox_quarantine WHERE attention_id = 'att-corrupt'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(q_count, 1);

        let _ = app.shutdown().await;
        let _ = std::fs::remove_dir_all(&ws_root);
    }
}
