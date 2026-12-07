//! Account budgets, scheduling and publishing records share the OS database writer lock.

use crate::{
    Account, ContentCalendarSlot, DbError, DeptTicket, OsDb, PublishMetric, QaReport, ScheduledJob,
};
use rusqlite::{OptionalExtension, Transaction, params};

/// A budget transition writes both counters and latches the circuit when a reason is present.
#[derive(Clone, Debug, PartialEq)]
pub struct AccountBudgetUpdate {
    pub spent_today_usd: f64,
    pub spent_month_usd: f64,
    pub circuit_reason: Option<String>,
}

impl Account {
    pub fn budget_limit_reason(&self, today: f64, month: f64) -> Option<String> {
        let limit = match (
            today >= self.daily_budget_usd,
            month >= self.monthly_budget_usd,
        ) {
            (true, true) => "daily and monthly",
            (true, false) => "daily",
            (false, true) => "monthly",
            (false, false) => return None,
        };
        Some(format!(
            "{limit} budget reached for account {}",
            self.account_id
        ))
    }

    pub fn has_budget_freeze(&self) -> bool {
        self.circuit_broken
            && self.circuit_reason.as_ref().is_some_and(|reason| {
                reason.starts_with("budget:")
                    || *reason == format!("budget circuit open for account {}", self.account_id)
                    || ["daily", "monthly", "daily and monthly"]
                        .iter()
                        .any(|period| {
                            *reason
                                == format!(
                                    "{period} budget reached for account {}",
                                    self.account_id
                                )
                        })
            })
    }
}

// Use SQLite's UTC calendar for both single-account writes and dashboard refreshes.
const PERIOD_ACCOUNTS: &str = "SELECT *, date(updated_at/1000.0,'unixepoch') < date(?1/1000.0,'unixepoch') AS new_day,
    strftime('%Y-%m',updated_at/1000.0,'unixepoch') < strftime('%Y-%m',?1/1000.0,'unixepoch') AS new_month FROM accounts";

fn period_account(row: &rusqlite::Row<'_>, now: i64) -> rusqlite::Result<(Account, bool)> {
    let mut account = Account::read(row)?;
    let new_day = row.get("new_day")?;
    let new_month: bool = row.get("new_month")?;
    if new_day {
        account.spent_today_usd = 0.0;
        if new_month {
            account.spent_month_usd = 0.0;
        }
        if account.has_budget_freeze() {
            account.circuit_reason =
                account.budget_limit_reason(account.spent_today_usd, account.spent_month_usd);
            account.circuit_broken = account.circuit_reason.is_some();
        }
        account.updated_at = now;
    }
    Ok((account, new_day))
}

fn save_budgets(tx: &Transaction<'_>, accounts: &[&Account]) -> rusqlite::Result<()> {
    use rusqlite::{ToSql, params_from_iter};
    // Six parameters per account, below SQLite's 999-variable compatibility limit.
    for batch in accounts.chunks(160) {
        let rows = std::iter::repeat_n("(?,?,?,?,?,?)", batch.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "WITH changes(id,today,month,broken,reason,stamp) AS (VALUES {rows})
            UPDATE accounts AS a SET spent_today_usd=c.today, spent_month_usd=c.month,
                circuit_broken=c.broken, circuit_reason=c.reason, updated_at=c.stamp
            FROM changes AS c WHERE a.account_id=c.id"
        );
        let values = batch.iter().flat_map(|a| {
            [
                &a.account_id as &dyn ToSql,
                &a.spent_today_usd,
                &a.spent_month_usd,
                &a.circuit_broken,
                &a.circuit_reason,
                &a.updated_at,
            ]
        });
        tx.prepare_cached(&sql)?.execute(params_from_iter(values))?;
    }
    Ok(())
}

/// Roll the ledger before any writer advances the account's period timestamp.
fn account_for_period(
    tx: &Transaction<'_>,
    id: &str,
    now: i64,
) -> Result<Option<Account>, DbError> {
    let sql = format!("{PERIOD_ACCOUNTS} WHERE account_id=?2");
    let row = tx
        .prepare_cached(&sql)?
        .query_row(params![now, id], |r| period_account(r, now))
        .optional()?;
    if let Some((account, true)) = &row {
        save_budgets(tx, &[account])?;
    }
    Ok(row.map(|(account, _)| account))
}

impl OsDb {
    insert!(insert_account, Account);
    lookup!(account, Account, account_id: &str);

    pub fn list_accounts(&self, workspace_id: Option<&str>) -> Result<Vec<Account>, DbError> {
        self.select(
            "SELECT * FROM accounts WHERE ?1 IS NULL OR workspace_id=?1 ORDER BY name, account_id",
            [workspace_id],
            Account::read,
        )
    }

    /// Editing an account must preserve any spend recorded since the settings form was loaded.
    pub fn update_account_settings(&self, account: &Account) -> Result<bool, DbError> {
        self.write_transaction(|tx| {
            let changed = tx.execute(
                "UPDATE accounts SET name=?2, platform=?3, workspace_id=?4, profile_tier=?5,
                 daily_budget_usd=?6, monthly_budget_usd=?7, status=?8
                 WHERE account_id=?1",
                params![
                    account.account_id,
                    account.name,
                    account.platform,
                    account.workspace_id,
                    account.profile_tier,
                    account.daily_budget_usd,
                    account.monthly_budget_usd,
                    account.status,
                ],
            )? == 1;
            if changed {
                account_for_period(tx, &account.account_id, account.updated_at)?;
                tx.execute(
                    "UPDATE accounts SET updated_at=max(updated_at,?2) WHERE account_id=?1",
                    params![account.account_id, account.updated_at],
                )?;
            }
            Ok(changed)
        })
    }

    /// Refresh a dashboard snapshot in name order under one writer lock.
    /// Only period rollovers and policy transitions update an account row.
    pub fn refresh_account_budgets(
        &self,
        now: i64,
        policy: impl Fn(&Account) -> Option<AccountBudgetUpdate>,
    ) -> Result<Vec<Account>, DbError> {
        self.write_transaction(|tx| {
            let sql = format!("{PERIOD_ACCOUNTS} ORDER BY name, account_id");
            let mut rows = tx
                .prepare_cached(&sql)?
                .query_map([now], |r| period_account(r, now))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (account, changed) in &mut rows {
                if let Some(update) = policy(account) {
                    account.spent_today_usd = update.spent_today_usd;
                    account.spent_month_usd = update.spent_month_usd;
                    account.circuit_broken = update.circuit_reason.is_some();
                    account.circuit_reason = update.circuit_reason;
                    account.updated_at = account.updated_at.max(now);
                    *changed = true;
                }
            }
            let dirty: Vec<_> = rows
                .iter()
                .filter(|(_, changed)| *changed)
                .map(|(a, _)| a)
                .collect();
            save_budgets(tx, &dirty)?;
            Ok(rows.into_iter().map(|(account, _)| account).collect())
        })
    }

    /// Evaluate a policy under the SQLite writer lock. Returning None leaves the ledger intact.
    pub fn update_account_budget(
        &self,
        id: &str,
        now: i64,
        update: impl FnOnce(&Account) -> Option<AccountBudgetUpdate>,
    ) -> Result<Option<Account>, DbError> {
        self.write_transaction(|tx| {
            let current = account_for_period(tx, id, now)?;
            let Some(account) = current else {
                return Ok(None);
            };
            let Some(change) = update(&account) else {
                return Ok(Some(account));
            };
            let saved = tx.query_row(
                "UPDATE accounts SET spent_today_usd=?2, spent_month_usd=?3, circuit_broken=?4,
                 circuit_reason=?5, updated_at=max(updated_at,?6) WHERE account_id=?1 RETURNING *",
                params![
                    id,
                    change.spent_today_usd,
                    change.spent_month_usd,
                    change.circuit_reason.is_some(),
                    change.circuit_reason,
                    now,
                ],
                Account::read,
            )?;
            Ok(Some(saved))
        })
    }

    lookup!(content_slot, ContentCalendarSlot, slot_id: &str);
    pub fn save_content_slot(&self, slot: &ContentCalendarSlot) -> Result<(), DbError> {
        self.with_conn(|conn| {
            slot.write(conn, "ON CONFLICT(slot_id) DO UPDATE SET account_id=excluded.account_id,
                method_id=excluded.method_id, title=excluded.title, scheduled_for=excluded.scheduled_for,
                status=excluded.status, thread_id=excluded.thread_id, updated_at=excluded.updated_at")?;
            Ok(())
        })
    }

    pub fn list_content_calendar(
        &self,
        account_id: &str,
    ) -> Result<Vec<ContentCalendarSlot>, DbError> {
        self.select(
            "SELECT * FROM content_calendar WHERE account_id=?1 ORDER BY scheduled_for, slot_id",
            [account_id],
            ContentCalendarSlot::read,
        )
    }

    lookup!(dept_ticket, DeptTicket, ticket_id: &str);
    /// Pass None to insert, or the status and timestamp observed before editing.
    /// Return the committed timestamp, including for two writes in one millisecond.
    pub fn save_dept_ticket(
        &self,
        ticket: &DeptTicket,
        expected: Option<(&str, i64)>,
    ) -> Result<i64, DbError> {
        self.write_transaction(|tx| {
            let (changed, timestamp) = if let Some((status, observed)) = expected {
                let next = observed
                    .checked_add(1)
                    .ok_or_else(|| DbError::Conflict("ticket timestamp exhausted".into()))?
                    .max(ticket.updated_at);
                let changed = tx.execute(
                    "UPDATE dept_tickets SET source_dept=?2, target_dept=?3, account_id=?4,
                     title=?5, payload_json=?6, priority=?7, status=?8, assigned_thread_id=?9,
                     updated_at=?10 WHERE ticket_id=?1 AND status=?11 AND updated_at=?12",
                    params![
                        ticket.ticket_id,
                        ticket.source_dept,
                        ticket.target_dept,
                        ticket.account_id,
                        ticket.title,
                        ticket.payload_json,
                        ticket.priority,
                        ticket.status,
                        ticket.assigned_thread_id,
                        next,
                        status,
                        observed
                    ],
                )?;
                (changed, next)
            } else {
                (
                    ticket.write(tx, "ON CONFLICT(ticket_id) DO NOTHING")?,
                    ticket.updated_at,
                )
            };
            if changed != 1 {
                return Err(DbError::Conflict(format!(
                    "ticket {} changed",
                    ticket.ticket_id
                )));
            }
            Ok(timestamp)
        })
    }

    pub fn list_dept_tickets(
        &self,
        target_dept: &str,
        status: &str,
    ) -> Result<Vec<DeptTicket>, DbError> {
        self.select(
            "SELECT * FROM dept_tickets WHERE target_dept=?1 AND status=?2
             ORDER BY priority DESC, created_at, ticket_id",
            [target_dept, status],
            DeptTicket::read,
        )
    }

    lookup!(scheduled_job, ScheduledJob, job_id: &str);
    pub fn save_scheduled_job(&self, job: &ScheduledJob) -> Result<(), DbError> {
        self.with_conn(|conn| {
            job.write(conn, "ON CONFLICT(job_id) DO UPDATE SET name=excluded.name, dept=excluded.dept,
                cron_expr=excluded.cron_expr, method_id=excluded.method_id, account_id=excluded.account_id,
                enabled=excluded.enabled, last_run_at=excluded.last_run_at, next_run_at=excluded.next_run_at")?;
            Ok(())
        })
    }

    pub fn due_scheduled_jobs(&self, now: i64) -> Result<Vec<ScheduledJob>, DbError> {
        self.select(
            "SELECT * FROM scheduled_jobs WHERE enabled=1 AND next_run_at<=?1 ORDER BY next_run_at, job_id",
            [now],
            ScheduledJob::read,
        )
    }

    insert!(insert_qa_report, QaReport);
    lookup!(qa_report, QaReport, report_id: &str);
    pub fn qa_reports_for_run(&self, run_id: &str) -> Result<Vec<QaReport>, DbError> {
        self.select(
            "SELECT * FROM qa_reports WHERE run_id=?1 ORDER BY created_at, report_id",
            [run_id],
            QaReport::read,
        )
    }

    insert!(insert_publish_metric, PublishMetric);
    lookup!(publish_metric, PublishMetric, metric_id: &str);
    pub fn publish_metrics_for_content(
        &self,
        account_id: &str,
        content_id: &str,
    ) -> Result<Vec<PublishMetric>, DbError> {
        self.select(
            "SELECT * FROM publish_metrics WHERE account_id=?1 AND content_id=?2
             ORDER BY recorded_at, metric_id",
            [account_id, content_id],
            PublishMetric::read,
        )
    }
}
