use os_core::time::now_ms;
use os_db::rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use os_governance::{AttentionItem, diff_method_versions};
use serde_json::json;
use uuid::Uuid;

use super::catalog::method_by_id;
use crate::{
    MeridianApp, dto::RolloutAction, error::AppError, governance::attention::row_to_attention_item,
};

impl MeridianApp {
    pub async fn request_method_change(
        &self,
        method_id: &str,
        action: RolloutAction,
        version: i64,
    ) -> Result<AttentionItem, AppError> {
        let app = self.clone();
        let mid = method_id.to_owned();
        tokio::task::spawn_blocking(move || -> Result<AttentionItem, AppError> {
            let method = method_by_id(&app, &mid)?;
            if !method.versions.iter().any(|v| v["version"] == version) {
                return Err(AppError::NotFound(format!("SOP {mid} v{version}")));
            }
            let valid = match action {
                RolloutAction::Canary => version > method.active_version && method.canary.is_none(),
                RolloutAction::Rollback => {
                    version < method.active_version
                        || (version == method.active_version && method.canary.is_some())
                }
            };
            if !valid {
                return Err(AppError::Conflict(
                    "requested version is not eligible for this rollout".into(),
                ));
            }
            let from = method.canary.map_or(method.active_version, |c| c.version);
            let diff = diff_method_versions(&app.db, &mid, from, version)?;
            let action_name = match action {
                RolloutAction::Canary => "canary",
                RolloutAction::Rollback => "rollback",
            };
            let summary = format!("{} · {action_name} v{version}", method.title);
            let payload = json!({
                "gate": "sop",
                "method_id": mid,
                "action": action,
                "version": version,
                "reason": format!("Request {action_name} from v{from} to v{version}"),
                "diff": diff
                    .iter()
                    .map(|d| format!("{:?} {}", d.change, d.step_id))
                    .collect::<Vec<_>>()
                    .join("\n"),
            });
            let inserted = app.db.with_conn(|conn| {
                let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
                let thread = tx
                    .query_row(
                        "SELECT id, workspace_id, studio_id FROM threads WHERE (studio_id=?1 OR ?1='general')
                         AND archived=0 ORDER BY updated_at_ms DESC, id LIMIT 1",
                        [&method.scope],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
                    )
                    .optional()?;
                let Some((thread, workspace, studio)) = thread else {
                    return Ok(Err(AppError::NotFound(format!(
                        "no open {} thread for approval",
                        method.scope
                    ))));
                };
                let item = tx
                    .query_row(
                        "INSERT INTO attention_queue
                         (id,studio_id,workspace_id,thread_id,kind,priority,summary,payload_json,status,created_at_ms)
                         SELECT ?1,?2,?3,?4,'approval',8,?5,?6,'pending',?7
                         WHERE EXISTS(SELECT 1 FROM sop_methods WHERE id=?8 AND version=?9)
                           AND NOT EXISTS (SELECT 1 FROM archived_sop_methods WHERE method_id = ?8)
                           AND NOT EXISTS(SELECT 1 FROM attention_queue WHERE status='pending'
                             AND json_extract(payload_json,'$.gate')='sop' AND json_extract(payload_json,'$.method_id')=?8)
                         RETURNING *",
                        params![
                            Uuid::new_v4().to_string(),
                            studio,
                            workspace,
                            thread,
                            summary,
                            payload.to_string(),
                            now_ms(),
                            mid,
                            method.active_version
                        ],
                        row_to_attention_item,
                    )
                    .optional()?;
                tx.commit()?;
                Ok(item.ok_or_else(|| {
                    AppError::Conflict("method changed or already has a pending approval".into())
                }))
            })??;
            app.db.notify_attention_wakeup();
            Ok(inserted)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("request method change failed: {e}")))?
    }
}
