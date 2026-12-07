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

/// Resolve an attention item while attaching optional remote job recovery or unbilled proof metadata.
///
/// # Errors
///
/// Returns [`OsError::InvalidArgument`] if `id` is empty, `remote_job_id` is blank, or
/// `upstream_unbilled_proof` is `true` without non-empty `proof` metadata.
pub fn resolve_attention_with_proof(
    db: &OsDb,
    id: &str,
    mut resolution: Value,
    remote_job_id: Option<&str>,
    upstream_unbilled_proof: bool,
    proof: Option<Value>,
) -> Result<(AttentionItem, Option<String>), OsError> {
    let Some(obj) = resolution.as_object_mut() else {
        return Err(OsError::InvalidArgument(
            "attention resolution must be a JSON object".into(),
        ));
    };
    if let Some(rid) = remote_job_id {
        obj.insert("remote_job_id".into(), Value::String(rid.to_owned()));
    }
    if upstream_unbilled_proof {
        obj.insert("upstream_unbilled_proof".into(), Value::Bool(true));
    }
    if let Some(proof_val) = proof {
        obj.insert("proof".into(), proof_val);
    }
    resolve_attention_and_apply(db, id, resolution)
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
    mut resolution: Value,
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
    if ambiguous {
        validate_ambiguous_resolution_proof(&mut resolution)?;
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

fn validate_ambiguous_resolution_proof(resolution: &mut Value) -> Result<(), OsError> {
    if let Some(remote_id) = resolution.get("remote_job_id").filter(|v| !v.is_null()) {
        let Some(raw) = remote_id.as_str() else {
            return Err(OsError::InvalidArgument(
                "resolution.remote_job_id must be a string".into(),
            ));
        };
        let trimmed = raw.trim().to_owned();
        if trimmed.is_empty() {
            return Err(OsError::InvalidArgument(
                "resolution.remote_job_id must not be blank".into(),
            ));
        }
        if let Some(obj) = resolution.as_object_mut() {
            obj.insert("remote_job_id".into(), Value::String(trimmed));
        }
    }

    let claims_unbilled = match resolution.get("upstream_unbilled_proof") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) if n.as_i64() == Some(1) => true,
        Some(Value::Number(n)) if n.as_i64() == Some(0) => false,
        Some(_) => {
            return Err(OsError::InvalidArgument(
                "resolution.upstream_unbilled_proof must be a boolean or 0/1".into(),
            ));
        }
    };
    if claims_unbilled {
        let has_proof = match resolution.get("proof") {
            Some(Value::Object(map)) => !map.is_empty(),
            Some(Value::String(s)) => !s.trim().is_empty(),
            Some(Value::Array(arr)) => !arr.is_empty(),
            _ => false,
        };
        if !has_proof {
            return Err(OsError::InvalidArgument(
                "resolution.upstream_unbilled_proof requires verifiable proof metadata in resolution.proof".into(),
            ));
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_resolution_requires_proof_for_unbilled_and_propagates_to_dispatch_ledger() {
        let db = OsDb::open_in_memory().unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws-1', 'video', '/tmp/ws-1', 'WS', 1, 1)",
                [],
            )?;
            conn.execute(
                "INSERT INTO job_dispatch_ledger
                 (job_id, request_key, dispatch_epoch, pool_id, endpoint_id, endpoint_generation, driver_id, status, ambiguous_ever, created_at_ms, updated_at_ms)
                 VALUES ('job-p1', 'rk-p1', 1, 'media', 'ep-1', 1, 'fal', 'ambiguous', 1, 10, 10),
                        ('job-p2', 'rk-p2', 1, 'media', 'ep-1', 1, 'fal', 'ambiguous', 1, 10, 10)",
                [],
            )?;
            conn.execute(
                "INSERT INTO attention_queue
                 (id, studio_id, workspace_id, thread_id, kind, priority, summary, payload_json, status, created_at_ms)
                 VALUES ('alert-p1', 'video', 'ws-1', NULL, 'ambiguous_alert', 3, 'Ambiguous 1', json_object('job_id', 'job-p1'), 'pending', 10),
                        ('alert-p2', 'video', 'ws-1', NULL, 'ambiguous_alert', 3, 'Ambiguous 2', json_object('job_id', 'job-p2'), 'pending', 10)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

        // Claiming upstream_unbilled_proof without proof must fail validation.
        let err = resolve_attention_with_proof(
            &db,
            "alert-p1",
            json!({"decision": "confirmed_not_billed"}),
            None,
            true,
            None,
        )
        .expect_err("unbilled proof flag without proof payload must fail");
        assert!(matches!(err, OsError::InvalidArgument(_)));

        // Blank remote_job_id must fail validation.
        let blank_err = resolve_attention_with_proof(
            &db,
            "alert-p1",
            json!({"decision": "confirmed_succeeded"}),
            Some("   "),
            false,
            None,
        )
        .expect_err("blank remote_job_id must fail");
        assert!(matches!(blank_err, OsError::InvalidArgument(_)));

        // Resolving with verifiable proof sets upstream_unbilled_proof=1 and resolution_proof_json via 0008 trigger.
        resolve_attention_with_proof(
            &db,
            "alert-p1",
            json!({"decision": "confirmed_not_billed"}),
            None,
            true,
            Some(json!({"provider_status": "not_found", "checked_at": 123})),
        )
        .unwrap();

        let (status1, unbilled1, proof1): (String, i64, Option<String>) = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT status, upstream_unbilled_proof, resolution_proof_json FROM job_dispatch_ledger WHERE job_id='job-p1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?)
            })
            .unwrap();
        assert_eq!(status1, "resolved");
        assert_eq!(unbilled1, 1);
        assert!(proof1.as_deref().is_some_and(|p| p.contains("not_found")));

        // Resolving with remote_job_id populates remote_job_id via 0008 trigger.
        resolve_attention_with_proof(
            &db,
            "alert-p2",
            json!({"decision": "confirmed_succeeded"}),
            Some("  remote-42  "),
            false,
            None,
        )
        .unwrap();
        let (status2, remote2, unbilled2): (String, Option<String>, i64) = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT status, remote_job_id, upstream_unbilled_proof FROM job_dispatch_ledger WHERE job_id='job-p2'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?)
            })
            .unwrap();
        assert_eq!(status2, "resolved");
        assert_eq!(remote2.as_deref(), Some("remote-42"));
        assert_eq!(unbilled2, 0);
    }
}
