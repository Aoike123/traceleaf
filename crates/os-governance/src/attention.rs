//! CEO Attention Queue backed by the `attention_queue` table.
//!
//! Pending items are returned in the exact order required by the inbox:
//! `priority DESC, created_at_ms ASC`. Resolution is a conditional SQL update
//! (`status = 'pending'`), so only one resolver can stamp `resolved_at_ms`.

use async_trait::async_trait;
use os_core::OsError;
use os_db::OsDb;
use serde_json::{Value, json};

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

    fn load_stored_item(&self, id: &str) -> Result<Option<(String, String)>, OsError> {
        self.db
            .with_conn(|conn| {
                let mut statement =
                    conn.prepare("SELECT payload_json, status FROM attention_queue WHERE id = ?1")?;
                let mut rows = statement.query((id,))?;
                if let Some(row) = rows.next()? {
                    Ok(Some((row.get(0)?, row.get(1)?)))
                } else {
                    Ok(None)
                }
            })
            .map_err(OsError::from)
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
    thread_id: String,
    kind: String,
    priority: i32,
    summary: String,
    payload_json: String,
    status: String,
    created_at_ms: i64,
}

impl StoredAttentionItem {
    fn into_item(self) -> Result<AttentionItem, OsError> {
        let kind = AttentionKind::from_db_str(&self.kind).ok_or_else(|| {
            OsError::Storage(format!(
                "ATTENTION_KIND_INVALID: unknown kind `{}` for item `{}`",
                self.kind, self.id
            ))
        })?;
        let payload_json = serde_json::from_str::<Value>(&self.payload_json).map_err(|error| {
            OsError::Storage(format!(
                "ATTENTION_PAYLOAD_INVALID: item `{}`: {error}",
                self.id
            ))
        })?;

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

#[async_trait]
impl AttentionQueue for SqliteAttentionQueue {
    async fn enqueue(&self, item: AttentionItem) -> Result<(), OsError> {
        if item.id.trim().is_empty()
            || item.studio_id.trim().is_empty()
            || item.workspace_id.trim().is_empty()
            || item.thread_id.trim().is_empty()
        {
            return Err(OsError::InvalidArgument(
                "attention item id, studio_id, workspace_id and thread_id must not be empty"
                    .to_string(),
            ));
        }

        let status = if item.status.trim().is_empty() {
            ATTENTION_STATUS_PENDING.to_string()
        } else {
            item.status.trim().to_ascii_lowercase()
        };
        let kind = item.kind.as_db_str();
        let payload_json = serde_json::to_string(&item.payload_json)
            .map_err(|error| OsError::InvalidArgument(format!("ATTENTION_PAYLOAD: {error}")))?;

        let changed = self
            .db
            .with_conn(|conn| {
                let changed = conn.execute(
                    INSERT_ATTENTION_SQL,
                    (
                        item.id.as_str(),
                        item.studio_id.as_str(),
                        item.workspace_id.as_str(),
                        item.thread_id.as_str(),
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
            .map_err(|error| {
                let message = error.to_string();
                if message.contains("UNIQUE constraint failed") {
                    OsError::Conflict(format!(
                        "ATTENTION_ITEM_EXISTS: attention item `{}` already exists",
                        item.id
                    ))
                } else {
                    OsError::from(error)
                }
            })?;

        if changed == 0 {
            return Err(OsError::Storage(format!(
                "ATTENTION_STORAGE_CORRUPT: item `{}` was not inserted",
                item.id
            )));
        }
        Ok(())
    }

    async fn resolve(&self, id: &str, resolution: Value) -> Result<(), OsError> {
        if id.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "attention item id must not be empty".to_string(),
            ));
        }

        let Some((payload_json, status)) = self.load_stored_item(id)? else {
            return Err(OsError::NotFound(format!(
                "ATTENTION_ITEM_NOT_FOUND: `{id}`"
            )));
        };

        // Resolution is idempotent: a second resolve never rewrites the first
        // resolution timestamp or payload.
        if status != ATTENTION_STATUS_PENDING {
            return Ok(());
        }

        let resolved_at_ms = now_ms();
        let payload = match serde_json::from_str::<Value>(&payload_json) {
            Ok(payload) => payload,
            Err(_) => json!({ "original_payload": payload_json }),
        };
        let payload = match payload {
            Value::Object(mut map) => {
                map.insert("resolution".to_string(), resolution);
                map.insert("resolved_at_ms".to_string(), json!(resolved_at_ms));
                Value::Object(map)
            }
            other => json!({
                "original_payload": other,
                "resolution": resolution,
                "resolved_at_ms": resolved_at_ms,
            }),
        };

        let payload_json = serde_json::to_string(&payload)
            .map_err(|error| OsError::InvalidArgument(format!("ATTENTION_PAYLOAD: {error}")))?;

        self.db
            .with_conn(|conn| {
                let changed = conn.execute(
                    RESOLVE_ATTENTION_SQL,
                    (payload_json.as_str(), resolved_at_ms, id),
                )?;
                Ok(changed)
            })
            .map_err(OsError::from)?;

        // A concurrent resolver may have won the `status = 'pending'` guard;
        // in that case the first resolution is authoritative.
        Ok(())
    }

    async fn list_pending(&self) -> Result<Vec<AttentionItem>, OsError> {
        let stored = self
            .db
            .with_conn(|conn| {
                let mut statement = conn.prepare(LIST_PENDING_ATTENTION_SQL)?;
                let mut rows = statement.query(())?;
                let mut items = Vec::new();
                while let Some(row) = rows.next()? {
                    items.push(StoredAttentionItem {
                        id: row.get(0)?,
                        studio_id: row.get(1)?,
                        workspace_id: row.get(2)?,
                        thread_id: row.get(3)?,
                        kind: row.get(4)?,
                        priority: row.get(5)?,
                        summary: row.get(6)?,
                        payload_json: row.get(7)?,
                        status: row.get(8)?,
                        created_at_ms: row.get(9)?,
                    });
                }
                Ok(items)
            })
            .map_err(OsError::from)?;

        stored
            .into_iter()
            .map(StoredAttentionItem::into_item)
            .collect()
    }
}
