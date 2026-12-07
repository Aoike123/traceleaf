//! CEO Attention Queue backed by the `attention_queue` table.
//!
//! Pending items are returned in the exact order required by the inbox:
//! `priority DESC, created_at_ms ASC`. Resolution is a conditional SQL update
//! (`status = 'pending'`), so only one resolver can stamp `resolved_at_ms`.

use async_trait::async_trait;
use os_core::OsError;
use os_db::{
    DbError, OsDb,
    rusqlite::{self, Connection, OptionalExtension, Row, Transaction, TransactionBehavior},
};
use serde_json::{Value, json};

use crate::playbooks::{
    activate_method_version_on, rollback_method_version_on, start_canary_version_on,
};
use crate::util::now_ms;
use crate::{AttentionItem, AttentionKind, AttentionQueue};

pub const ATTENTION_STATUS_PENDING: &str = "pending";
pub const ATTENTION_STATUS_RESOLVED: &str = "resolved";

const INSERT_ATTENTION_SQL: &str = r#"
INSERT INTO attention_queue
    (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
VALUES
    (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
"#;

const LIST_PENDING_ATTENTION_SQL: &str = r#"
SELECT id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms
  FROM attention_queue
 WHERE status = 'pending'
 ORDER BY priority DESC, created_at_ms ASC, id ASC
"#;

const RESOLVE_ATTENTION_SQL: &str = r#"
UPDATE attention_queue
   SET payload_json = ?1,
       status = 'resolved',
       resolved_at_ms = ?2
 WHERE id = ?3
   AND status = 'pending'
"#;

#[derive(Clone)]
pub struct SqliteAttentionQueue {
    db: OsDb,
}

impl SqliteAttentionQueue {
    pub fn new(db: OsDb) -> Self {
        Self { db }
    }

    pub fn open(db: OsDb) -> Self {
        Self::new(db)
    }

    pub fn db(&self) -> &OsDb {
        &self.db
    }
}

impl AttentionKind {
    pub fn as_db_str(&self) -> &'static str {
        match self {
            AttentionKind::Approval => "approval",
            AttentionKind::AskUser => "ask_user",
            AttentionKind::PhaseGate => "phase_gate",
            AttentionKind::AmbiguousAlert => "ambiguous_alert",
            AttentionKind::MergeConflict => "merge_conflict",
        }
    }

    pub fn as_str(&self) -> &'static str {
        self.as_db_str()
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "approval" => Some(AttentionKind::Approval),
            "ask_user" => Some(AttentionKind::AskUser),
            "phase_gate" => Some(AttentionKind::PhaseGate),
            "ambiguous_alert" => Some(AttentionKind::AmbiguousAlert),
            "merge_conflict" => Some(AttentionKind::MergeConflict),
            _ => None,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::from_db_str(raw)
    }
}

#[derive(Debug)]
struct StoredAttentionItem {
    id: String,
    studio_id: String,
    workspace_id: String,
    thread_id: Option<String>,
    kind: String,
    priority: i32,
    summary: String,
    payload_json: String,
    status: String,
    created_at_ms: i64,
}

impl StoredAttentionItem {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            studio_id: row.get("studio_id")?,
            workspace_id: row.get("workspace_id")?,
            thread_id: row.get("thread_id")?,
            kind: row.get("kind")?,
            priority: row.get("priority")?,
            summary: row.get("summary")?,
            payload_json: row.get("payload_json")?,
            status: row.get("status")?,
            created_at_ms: row.get("created_at_ms")?,
        })
    }

    fn into_item(self, preserve_invalid_payload: bool) -> Result<AttentionItem, OsError> {
        let kind = AttentionKind::from_db_str(&self.kind).ok_or_else(|| {
            OsError::Storage(format!(
                "ATTENTION_KIND_INVALID: unknown kind `{}` for item `{}`",
                self.kind, self.id
            ))
        })?;
        let payload_json = match serde_json::from_str(&self.payload_json) {
            Ok(payload) => payload,
            Err(_) if preserve_invalid_payload => json!({"original_payload": self.payload_json}),
            Err(error) => {
                return Err(OsError::Storage(format!(
                    "ATTENTION_PAYLOAD_INVALID: item `{}`: {error}",
                    self.id
                )));
            }
        };

        Ok(AttentionItem {
            id: self.id,
            studio_id: self.studio_id,
            workspace_id: self.workspace_id,
            thread_id: self.thread_id,
            kind,
            priority: self.priority,
            summary: self.summary,
            payload_json,
            status: self.status,
            created_at_ms: self.created_at_ms,
        })
    }
}

/// Resolve an attention item and apply its approved SOP change in one transaction.
/// The job id is returned only when a pending ambiguity alert was resolved.
pub fn resolve_attention_and_apply(
    db: &OsDb,
    id: &str,
    resolution: Value,
) -> Result<(AttentionItem, Option<String>), OsError> {
    validate_resolution_id(id)?;
    db.with_conn(|conn| resolve_on(conn, db, id, resolution))?
}

fn validate_resolution_id(id: &str) -> Result<(), OsError> {
    if id.trim().is_empty() {
        return Err(OsError::InvalidArgument(
            "attention item id must not be empty".into(),
        ));
    }
    Ok(())
}

fn resolve_on(
    conn: &Connection,
    db: &OsDb,
    id: &str,
    resolution: Value,
) -> Result<Result<(AttentionItem, Option<String>), OsError>, DbError> {
    // OsDb holds the connection mutex but exposes a shared connection reference.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let result = apply_resolution(&tx, id, resolution);
    if result.is_ok() {
        tx.commit()?;
        db.notify_attention_wakeup();
    }
    Ok(result)
}

fn apply_resolution(
    tx: &Transaction<'_>,
    id: &str,
    resolution: Value,
) -> Result<(AttentionItem, Option<String>), OsError> {
    let stored = tx
        .query_row(
            "SELECT * FROM attention_queue WHERE id = ?1",
            [id],
            StoredAttentionItem::read,
        )
        .optional()
        .map_err(DbError::from)?
        .ok_or_else(|| OsError::NotFound(format!("ATTENTION_ITEM_NOT_FOUND: `{id}`")))?;
    let mut item = stored.into_item(true)?;
    let ambiguous = item.kind == AttentionKind::AmbiguousAlert;
    let has_valid_decision = resolution["approved"].is_boolean()
        || resolution["verified"].is_boolean()
        || matches!(
            resolution["outcome"].as_str(),
            Some("billed" | "not_billed" | "succeeded" | "failed")
        )
        || matches!(
            resolution["decision"].as_str(),
            Some("confirmed_succeeded" | "confirmed_failed" | "confirmed_not_billed")
        );
    if ambiguous && !has_valid_decision {
        return Err(OsError::InvalidArgument(
            "ambiguous alert requires a human decision".into(),
        ));
    }

    // A retry returns the first resolution without reapplying its effects.
    if item.status != ATTENTION_STATUS_PENDING {
        return Ok((item, None));
    }
    let job_id = if ambiguous {
        Some(
            item.payload_json["job_id"]
                .as_str()
                .filter(|job| !job.trim().is_empty())
                .ok_or_else(|| {
                    OsError::InvalidArgument("ambiguous alert is missing its job_id".into())
                })?
                .to_owned(),
        )
    } else {
        None
    };

    if item.payload_json["gate"] == "sop" && resolution["approved"].as_bool() == Some(true) {
        apply_sop_approval(tx, &item.payload_json)?;
    }
    let resolved_at_ms = now_ms();
    if !item.payload_json.is_object() {
        item.payload_json = json!({"original_payload": item.payload_json});
    }
    item.payload_json["resolution"] = resolution;
    item.payload_json["resolved_at_ms"] = json!(resolved_at_ms);
    let changed = tx
        .execute(
            RESOLVE_ATTENTION_SQL,
            (item.payload_json.to_string(), resolved_at_ms, id),
        )
        .map_err(DbError::from)?;
    if changed != 1 {
        return Err(OsError::Conflict(format!(
            "ATTENTION_RESOLUTION_CONFLICT: `{id}`"
        )));
    }
    item.status = ATTENTION_STATUS_RESOLVED.into();
    Ok((item, job_id))
}

fn apply_sop_approval(tx: &Transaction<'_>, payload: &Value) -> Result<(), OsError> {
    let method_id = payload["method_id"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| OsError::InvalidArgument("SOP approval requires a method_id".into()))?;
    let version = payload["version"]
        .as_i64()
        .filter(|version| *version > 0)
        .ok_or_else(|| {
            OsError::InvalidArgument("SOP approval requires a positive version".into())
        })?;
    match payload["action"].as_str() {
        Some("rollback") => {
            rollback_method_version_on(tx, method_id, version, "human_reviewer").map(|_| ())
        }
        Some("publish") => activate_method_version_on(tx, method_id, version, "human_reviewer"),
        Some("canary") => start_canary_version_on(tx, method_id, version, "human_reviewer"),
        _ => Err(OsError::InvalidArgument(
            "SOP approval requires a canary, rollback or publish action".into(),
        )),
    }
}

#[async_trait]
impl AttentionQueue for SqliteAttentionQueue {
    async fn enqueue(&self, item: AttentionItem) -> Result<(), OsError> {
        if item.id.trim().is_empty()
            || item.studio_id.trim().is_empty()
            || item.workspace_id.trim().is_empty()
        {
            return Err(OsError::InvalidArgument(
                "attention item id, studio_id, and workspace_id must not be empty".to_string(),
            ));
        }
        let normalized_thread_id = match item.thread_id.as_deref().map(str::trim) {
            Some("") => {
                return Err(OsError::InvalidArgument(
                    "attention item thread_id must not be empty when present".to_string(),
                ));
            }
            Some(tid) => Some(tid.to_owned()),
            None if item.kind == AttentionKind::AmbiguousAlert => None,
            None => {
                return Err(OsError::InvalidArgument(
                    "non-ambiguous attention item requires a non-empty thread_id".to_string(),
                ));
            }
        };

        let status = if item.status.trim().is_empty() {
            ATTENTION_STATUS_PENDING.to_string()
        } else {
            let normalized = item.status.trim().to_ascii_lowercase();
            if normalized != ATTENTION_STATUS_PENDING && normalized != ATTENTION_STATUS_RESOLVED {
                return Err(OsError::InvalidArgument(format!(
                    "attention item status must be `pending` or `resolved`, got `{}`",
                    item.status
                )));
            }
            normalized
        };
        let kind = item.kind.as_db_str();
        let payload_json = serde_json::to_string(&item.payload_json)
            .map_err(|error| OsError::InvalidArgument(format!("ATTENTION_PAYLOAD: {error}")))?;

        let id = item.id.clone();
        let changed = self
            .db
            .write_async(move |tx| {
                let changed = tx.execute(
                    INSERT_ATTENTION_SQL,
                    (
                        item.id.as_str(),
                        item.studio_id.as_str(),
                        item.workspace_id.as_str(),
                        normalized_thread_id.as_deref(),
                        kind,
                        item.priority,
                        item.summary.as_str(),
                        payload_json.as_str(),
                        status.as_str(),
                        item.created_at_ms,
                    ),
                )?;
                Ok(changed)
            })
            .await
            .map_err(|error| {
                let message = error.to_string();
                if message.contains("UNIQUE constraint failed") {
                    OsError::Conflict(format!(
                        "ATTENTION_ITEM_EXISTS: attention item `{}` already exists",
                        id
                    ))
                } else {
                    OsError::from(error)
                }
            })?;

        if changed == 0 {
            return Err(OsError::Storage(format!(
                "ATTENTION_STORAGE_CORRUPT: item `{}` was not inserted",
                id
            )));
        }
        Ok(())
    }

    async fn resolve(&self, id: &str, resolution: Value) -> Result<(), OsError> {
        validate_resolution_id(id)?;
        let id = id.to_owned();
        let db = self.db.clone();
        self.db
            .run(move |conn| resolve_on(conn, &db, &id, resolution))
            .await??;
        Ok(())
    }

    async fn list_pending(&self) -> Result<Vec<AttentionItem>, OsError> {
        let stored = self
            .db
            .run(|conn| {
                let mut statement = conn.prepare(LIST_PENDING_ATTENTION_SQL)?;
                let rows = statement.query_map([], StoredAttentionItem::read)?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?;

        stored
            .into_iter()
            .map(|item| item.into_item(false))
            .collect()
    }
}
