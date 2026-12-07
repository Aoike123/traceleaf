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

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SchedulerDispatch {
    pub dispatch_id: String,
    pub job_id: String,
    pub occurrence_ms: i64,
    pub status: String,
    pub claimed_at_ms: i64,
    pub acked_at_ms: Option<i64>,
}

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
    /// occurrence retains its scheduled time, and the database advances past `now_ms`
    /// while atomically recording a `pending` row in `scheduler_dispatches`.
    pub fn claim_due_job(&self, now_ms: i64) -> Result<Option<ScheduledJob>, OsError> {
        Ok(self.claim_due_dispatch(now_ms)?.map(|(job, _)| job))
    }

    /// Claim one due occurrence and return both the job and its durable `pending` dispatch record.
    ///
    /// # Errors
    ///
    /// Returns [`OsError`] if governance budget evaluation, cron parsing, or SQLite persistence fails.
    pub fn claim_due_dispatch(
        &self,
        now_ms: i64,
    ) -> Result<Option<(ScheduledJob, SchedulerDispatch)>, OsError> {
        for job in self.db.due_scheduled_jobs(now_ms)? {
            if let Some(account) = &job.account_id {
                match os_governance::check_account_budget_at(&self.db, account, now_ms) {
                    Ok(()) => {}
                    Err(OsError::Conflict(_)) => continue,
                    Err(error) => return Err(error),
                }
            }
            let next = next_tick(&job.cron_expr, now_ms)?;
            let occurrence_ms = job.next_run_at.unwrap_or(now_ms);
            let dispatch_id = format!("sdisp:{}:{occurrence_ms}", job.job_id);
            // Compare the observed occurrence and configuration. Recheck the budget and
            // insert the pending dispatch row inside the same writer transaction so a
            // crash between claim and worker acknowledgement is recoverable.
            let claimed = self.db.write_transaction(|tx| {
                let updated = tx.execute(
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
                )?;
                if updated != 1 {
                    return Ok(None);
                }
                tx.execute(
                    "INSERT INTO scheduler_dispatches
                        (dispatch_id, job_id, occurrence_ms, status, claimed_at_ms, acked_at_ms)
                     VALUES (?1, ?2, ?3, 'pending', ?4, NULL)",
                    params![dispatch_id, job.job_id, occurrence_ms, now_ms],
                )?;
                Ok(Some(SchedulerDispatch {
                    dispatch_id: dispatch_id.clone(),
                    job_id: job.job_id.clone(),
                    occurrence_ms,
                    status: "pending".to_owned(),
                    claimed_at_ms: now_ms,
                    acked_at_ms: None,
                }))
            })?;
            if let Some(dispatch) = claimed {
                return Ok(Some((job, dispatch)));
            }
        }
        Ok(None)
    }

    /// Marks a pending scheduler dispatch as acknowledged (`acked`).
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidArgument`] if `dispatch_id` is empty or [`OsError::Storage`] on DB failure.
    pub fn ack_dispatched_job(&self, dispatch_id: &str) -> Result<bool, OsError> {
        self.ack_dispatched_job_at(dispatch_id, os_core::time::now_ms())
    }

    /// Marks a pending scheduler dispatch as acknowledged (`acked`) at explicit timestamp `now_ms`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidArgument`] if `dispatch_id` is empty or [`OsError::Storage`] on DB failure.
    pub fn ack_dispatched_job_at(&self, dispatch_id: &str, now_ms: i64) -> Result<bool, OsError> {
        if dispatch_id.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "dispatch_id must not be empty".into(),
            ));
        }
        let changed = self.db.write_transaction(|tx| {
            Ok(tx.execute(
                "UPDATE scheduler_dispatches
                 SET status = 'acked', acked_at_ms = ?1
                 WHERE dispatch_id = ?2 AND status = 'pending'",
                params![now_ms, dispatch_id],
            )?)
        })?;
        Ok(changed == 1)
    }

    /// Marks a pending scheduler dispatch as failed (`failed`) at `now_ms`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidArgument`] if `dispatch_id` is empty or [`OsError::Storage`] on DB failure.
    pub fn fail_dispatched_job(&self, dispatch_id: &str, now_ms: i64) -> Result<bool, OsError> {
        if dispatch_id.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "dispatch_id must not be empty".into(),
            ));
        }
        let changed = self.db.write_transaction(|tx| {
            Ok(tx.execute(
                "UPDATE scheduler_dispatches
                 SET status = 'failed', acked_at_ms = ?1
                 WHERE dispatch_id = ?2 AND status = 'pending'",
                params![now_ms, dispatch_id],
            )?)
        })?;
        Ok(changed == 1)
    }

    /// Lists all unacknowledged (`status = 'pending'`) scheduler dispatches for crash recovery.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::Storage`] if the SQLite query fails.
    pub fn list_unacked_dispatches(&self) -> Result<Vec<SchedulerDispatch>, OsError> {
        let dispatches = self.db.with_conn(|conn| {
            Ok(rows(
                conn,
                "SELECT dispatch_id, job_id, occurrence_ms, status, claimed_at_ms, acked_at_ms
                 FROM scheduler_dispatches
                 WHERE status = 'pending'
                 ORDER BY claimed_at_ms ASC, dispatch_id ASC",
                [],
                |row| {
                    Ok(SchedulerDispatch {
                        dispatch_id: row.get(0)?,
                        job_id: row.get(1)?,
                        occurrence_ms: row.get(2)?,
                        status: row.get(3)?,
                        claimed_at_ms: row.get(4)?,
                        acked_at_ms: row.get(5)?,
                    })
                },
            )?)
        })?;
        Ok(dispatches)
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
