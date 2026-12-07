use os_core::time::now_ms;
use os_db::rusqlite::{OptionalExtension, params};
use os_runtime::TurnGuardrails;

use crate::{
    MeridianApp,
    dto::{BrowserPolicy, ExecutionGuardrails},
    error::AppError,
};

fn row_to_guardrails(
    row: &os_db::rusqlite::Row<'_>,
) -> Result<ExecutionGuardrails, os_db::rusqlite::Error> {
    let bp_raw: String = row.get("browser_policy")?;
    let browser_policy = BrowserPolicy::from_str_checked(&bp_raw).ok_or_else(|| {
        os_db::rusqlite::Error::FromSqlConversionFailure(
            0,
            os_db::rusqlite::types::Type::Text,
            format!("invalid browser_policy: {bp_raw}").into(),
        )
    })?;
    let turn = TurnGuardrails::from_row(row)?;
    Ok(ExecutionGuardrails {
        browser_policy,
        subagent_policy: turn.subagent_policy,
        timeout_seconds: turn.timeout_seconds,
        codex_network_access: turn.codex_network_access,
        auto_substitute: turn.auto_substitute,
        execution_baseline: row.get("execution_baseline")?,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

impl MeridianApp {
    pub async fn get_execution_guardrails(&self) -> Result<ExecutionGuardrails, AppError> {
        let row = self
            .db
            .run(|conn| {
                conn.query_row(
                    "SELECT * FROM execution_guardrails WHERE id = 1",
                    [],
                    row_to_guardrails,
                )
                .map_err(os_db::DbError::from)
            })
            .await?;
        Ok(row)
    }

    pub async fn update_execution_guardrails(
        &self,
        guardrails: ExecutionGuardrails,
    ) -> Result<ExecutionGuardrails, AppError> {
        if !(30..=7200).contains(&guardrails.timeout_seconds) {
            return Err(AppError::InvalidArgument(
                "超时秒数必须在 30 到 7200 之间".into(),
            ));
        }
        let saved = self
            .db
            .write_async(move |tx| {
                tx.query_row(
                    "UPDATE execution_guardrails SET browser_policy = ?1, subagent_policy = ?2,
                        timeout_seconds = ?3, codex_network_access = ?4, auto_substitute = ?5,
                        execution_baseline = ?6, updated_at_ms = MAX(updated_at_ms + 1, ?7)
                     WHERE id = 1 AND updated_at_ms = ?8 RETURNING *",
                    params![
                        guardrails.browser_policy.as_str(),
                        guardrails.subagent_policy.as_str(),
                        i64::from(guardrails.timeout_seconds),
                        i64::from(guardrails.codex_network_access),
                        i64::from(guardrails.auto_substitute),
                        guardrails.execution_baseline,
                        now_ms(),
                        guardrails.updated_at_ms,
                    ],
                    row_to_guardrails,
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?;
        saved.ok_or_else(|| AppError::Conflict("执行护栏已更新，请刷新后再保存".into()))
    }
}
