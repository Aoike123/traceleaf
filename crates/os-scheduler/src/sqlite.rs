//! Persistence for the scheduler using the connection and migrations owned by os-db.

mod digest;
mod qa;
mod tickets;

pub use qa::QaRun;
pub use tickets::SqliteTicketStore;

use os_core::OsError;
use os_db::rusqlite::{self, Connection, Params, Row, params};
use os_db::{OsDb, ScheduledJob};

use crate::CronExpr;

#[derive(Clone)]
pub struct SqliteScheduler {
    db: OsDb,
}

impl SqliteScheduler {
    pub fn new(db: OsDb) -> Self {
        Self { db }
    }

    pub fn tickets(&self) -> SqliteTicketStore {
        SqliteTicketStore::new(self.db.clone())
    }

    /// Anchor an enabled schedule at the first UTC cron tick strictly after `after_ms`.
    pub fn schedule_job(&self, mut job: ScheduledJob, after_ms: i64) -> Result<(), OsError> {
        let next = next_tick(&job.cron_expr, after_ms)?;
        job.next_run_at = job.enabled.then_some(next);
        Ok(self.db.save_scheduled_job(&job)?)
    }

    /// Claim one due occurrence. Missed ticks coalesce into one dispatch. The returned
    /// occurrence retains its scheduled time, and the database advances past `now_ms`.
    pub fn claim_due_job(&self, now_ms: i64) -> Result<Option<ScheduledJob>, OsError> {
        for job in self.db.due_scheduled_jobs(now_ms)? {
            if let Some(account) = &job.account_id {
                match os_governance::check_account_budget_at(&self.db, account, now_ms) {
                    Ok(()) => {}
                    Err(OsError::Conflict(_)) => continue,
                    Err(error) => return Err(error),
                }
            }
            let next = next_tick(&job.cron_expr, now_ms)?;
            // Compare the observed occurrence and configuration. Recheck the budget under
            // the writer lock in case another connection charged the account after our check.
            let claimed = self.db.with_conn(|conn| {
                Ok(conn.execute(
                    "UPDATE scheduled_jobs SET last_run_at=?1, next_run_at=?2
                     WHERE job_id=?3 AND enabled=1 AND next_run_at=?4 AND cron_expr=?5
                       AND account_id IS ?6 AND method_id IS ?7 AND dept=?8 AND name=?9
                       AND (account_id IS NULL OR EXISTS (SELECT 1 FROM accounts a
                            WHERE a.account_id=scheduled_jobs.account_id AND a.circuit_broken=0
                              AND a.spent_today_usd<a.daily_budget_usd
                              AND a.spent_month_usd<a.monthly_budget_usd))",
                    params![
                        now_ms,
                        next,
                        job.job_id,
                        job.next_run_at,
                        job.cron_expr,
                        job.account_id,
                        job.method_id,
                        job.dept,
                        job.name
                    ],
                )? == 1)
            })?;
            if claimed {
                return Ok(Some(job));
            }
        }
        Ok(None)
    }
}

fn next_tick(expr: &str, after_ms: i64) -> Result<i64, OsError> {
    CronExpr::parse(expr)
        .map_err(|e| OsError::InvalidArgument(e.to_string()))?
        .next_after_ms(after_ms)
        .ok_or_else(|| OsError::InvalidArgument(format!("no future UTC tick for {expr}")))
}

fn rows<T>(
    conn: &Connection,
    sql: &str,
    args: impl Params,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    conn.prepare(sql)?.query_map(args, read)?.collect()
}

fn invalid_column(row: &Row<'_>, name: &str, message: impl std::fmt::Display) -> rusqlite::Error {
    let column_index = row.as_ref().column_index(name).unwrap_or(0);
    let data_type = row
        .get_ref(name)
        .map_or(rusqlite::types::Type::Null, |value| value.data_type());
    rusqlite::Error::FromSqlConversionFailure(
        column_index,
        data_type,
        format!("invalid {name}: {message}").into(),
    )
}

#[cfg(test)]
mod tests;
