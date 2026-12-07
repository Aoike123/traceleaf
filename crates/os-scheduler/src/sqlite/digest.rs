use os_core::OsError;
use os_db::rusqlite::{self, Row};
use serde_json::Value;

use super::{SqliteScheduler, invalid_column, rows, tickets::read_ticket};
use crate::{
    AccountBudgetStatus, CeoDigestReport, ContentSlot, ContentSlotStatus, Department, DigestInput,
    QaFailureSummary, QaVerdict, generate_ceo_digest,
};

impl SqliteScheduler {
    /// Materialize all four inputs from a single SQLite read snapshot.
    pub fn ceo_digest(&self, now_ms: i64) -> Result<CeoDigestReport, OsError> {
        let input = self.db.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let input = DigestInput {
                generated_at_ms: now_ms,
                tickets: rows(&tx, "SELECT * FROM dept_tickets ORDER BY ticket_id", [], read_ticket)?,
                content_slots: rows(&tx,
                    "SELECT c.*, coalesce(m.studio_id, w.studio_id) AS dept FROM content_calendar c
                     LEFT JOIN sop_methods m ON m.id=c.method_id JOIN accounts a ON a.account_id=c.account_id
                     LEFT JOIN workspaces w ON w.id=a.workspace_id", [], read_slot)?,
                qa_failures: rows(&tx,
                    "WITH reports AS (SELECT *, row_number() OVER (
                        PARTITION BY run_id, account_id, method_id, coalesce(json_extract(rubric_json,'$.deliverable_id'),run_id)
                        ORDER BY created_at DESC, rowid DESC) AS revision FROM qa_reports)
                     SELECT * FROM reports WHERE revision=1 AND verdict!='pass' ORDER BY created_at, report_id",
                    [], read_failure)?,
                account_budgets: rows(&tx, "SELECT * FROM accounts", [], |row| Ok(AccountBudgetStatus {
                    account_id: row.get("account_id")?, department: Department::Ops,
                    daily_spend_usd: row.get("spent_today_usd")?, daily_budget_usd: row.get("daily_budget_usd")?,
                    monthly_spend_usd: row.get("spent_month_usd")?, monthly_budget_usd: row.get("monthly_budget_usd")?,
                    circuit_broken: row.get("circuit_broken")?, reason: row.get("circuit_reason")?,
                }))?,
            };
            tx.commit()?;
            Ok(input)
        })?;
        Ok(generate_ceo_digest(&input))
    }
}

fn read_slot(row: &Row<'_>) -> rusqlite::Result<ContentSlot> {
    let status: String = row.get("status")?;
    let status = match status.as_str() {
        "planned" | "scheduled" | "queued" => ContentSlotStatus::Planned,
        "in_production" | "in_progress" => ContentSlotStatus::InProduction,
        "ready_for_qa" => ContentSlotStatus::ReadyForQa,
        "published" => ContentSlotStatus::Published,
        "cancelled" | "canceled" => ContentSlotStatus::Cancelled,
        "skipped" => ContentSlotStatus::Skipped,
        _ => return Err(invalid_column(row, "status", status)),
    };
    Ok(ContentSlot {
        id: row.get("slot_id")?,
        account_id: row.get("account_id")?,
        department: row
            .get::<_, Option<String>>("dept")?
            .as_deref()
            .and_then(Department::from_db_str)
            .unwrap_or(Department::Video),
        topic_title: row.get("title")?,
        topic_hash: String::new(),
        scheduled_at_ms: row.get("scheduled_for")?,
        deliverable_id: None,
        status,
    })
}

fn read_failure(row: &Row<'_>) -> rusqlite::Result<QaFailureSummary> {
    let raw: String = row.get("rubric_json")?;
    let rubric: Value =
        serde_json::from_str(&raw).map_err(|e| invalid_column(row, "rubric_json", e))?;
    let verdict: String = row.get("verdict")?;
    let verdict = match verdict.as_str() {
        "needs_revision" | "needs_review" | "fail" => QaVerdict::NeedsRevision,
        "escalate_ceo" => QaVerdict::EscalateCeo,
        _ => return Err(invalid_column(row, "verdict", verdict)),
    };
    let raw_score: f64 = row.get("score")?;
    let score = if raw_score.is_finite() {
        raw_score.round().clamp(0.0, 100.0) as u8
    } else {
        0
    };
    Ok(QaFailureSummary {
        deliverable_id: rubric
            .get("deliverable_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or(row.get("run_id")?),
        account_id: row.get("account_id")?,
        method_id: row.get("method_id")?,
        department: Department::Qa,
        score,
        verdict,
        reasons: rubric["failure_reasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["message"].as_str().map(str::to_owned))
            .collect(),
        created_at_ms: row.get("created_at")?,
    })
}
