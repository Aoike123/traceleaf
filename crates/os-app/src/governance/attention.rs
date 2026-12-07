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
