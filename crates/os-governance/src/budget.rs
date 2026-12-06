//! Evaluate spending caps after UTC rollover while the account is locked for update.

use crate::now_ms;
use os_core::OsError;
use os_db::{Account, AccountBudgetUpdate, OsDb};

fn add_usd(spent: f64, charge: f64) -> f64 {
    // Decimal charges such as ten $0.10 calls must trip a $1 limit. Add exact
    // integer nanodollars when both inputs round-trip; preserve finer charges.
    const SCALE: f64 = 1_000_000_000.0;
    let a = (spent * SCALE).round();
    let b = (charge * SCALE).round();
    if a / SCALE == spent && b / SCALE == charge && a + b < (1_u64 << 53) as f64 {
        (a + b) / SCALE
    } else {
        // Beyond SQLite REAL's range every finite cap has necessarily been hit.
        (spent + charge).min(f64::MAX)
    }
}

fn budget_change(account: &Account, charge: f64) -> Option<AccountBudgetUpdate> {
    let today = add_usd(account.spent_today_usd, charge);
    let month = add_usd(account.spent_month_usd, charge);
    let recheck_limit = charge == 0.0 && account.has_budget_freeze();
    let reason = if account.circuit_broken && !recheck_limit {
        Some(
            account
                .circuit_reason
                .clone()
                .unwrap_or_else(|| "manual: existing freeze".into()),
        )
    } else {
        account.budget_limit_reason(today, month)
    };
    if charge == 0.0
        && account.circuit_broken == reason.is_some()
        && account.circuit_reason == reason
    {
        return None;
    }
    Some(AccountBudgetUpdate {
        spent_today_usd: today,
        spent_month_usd: month,
        circuit_reason: reason,
    })
}

fn apply_charge(db: &OsDb, account_id: &str, charge: f64, at: i64) -> Result<Account, OsError> {
    db.update_account_budget(account_id, at, |account| budget_change(account, charge))?
        .ok_or_else(|| OsError::NotFound(format!("account {account_id}")))
}

fn dispatch_allowed(account: Account) -> Result<(), OsError> {
    // Report the block after the transaction commits, so the latch survives the error.
    if account.circuit_broken {
        let reason = account
            .circuit_reason
            .unwrap_or_else(|| format!("budget circuit open for account {}", account.account_id));
        return Err(OsError::Conflict(reason));
    }
    Ok(())
}

/// Roll all budgets at one instant, preserving manual freezes and rechecking spending caps.
pub fn account_budgets_at(db: &OsDb, at: i64) -> Result<Vec<Account>, OsError> {
    Ok(db.refresh_account_budgets(at, |account| budget_change(account, 0.0))?)
}

pub fn account_budget_at(db: &OsDb, account_id: &str, at: i64) -> Result<Account, OsError> {
    apply_charge(db, account_id, 0.0, at)
}

/// Check immediately before dispatch, using the same UTC instant as the scheduler.
pub fn check_account_budget_at(db: &OsDb, account_id: &str, at: i64) -> Result<(), OsError> {
    dispatch_allowed(account_budget_at(db, account_id, at)?)
}

pub fn check_account_budget(db: &OsDb, account_id: &str) -> Result<(), OsError> {
    check_account_budget_at(db, account_id, now_ms())
}

/// Book every incurred cost. Conflict signals that further dispatch is blocked.
pub fn record_account_spend(db: &OsDb, account_id: &str, amount_usd: f64) -> Result<(), OsError> {
    if !amount_usd.is_finite() || amount_usd < 0.0 {
        return Err(OsError::InvalidArgument(
            "spend must be finite and nonnegative".into(),
        ));
    }
    dispatch_allowed(apply_charge(db, account_id, amount_usd, now_ms())?)
}

pub fn set_account_circuit_breaker(db: &OsDb, id: &str, frozen: bool) -> Result<Account, OsError> {
    let account = db
        .update_account_budget(id, now_ms(), |account| {
            let limit =
                account.budget_limit_reason(account.spent_today_usd, account.spent_month_usd);
            let reason = if (frozen || limit.is_some())
                && account.circuit_broken
                && !account.has_budget_freeze()
            {
                account
                    .circuit_reason
                    .clone()
                    .or_else(|| Some("manual: existing freeze".into()))
            } else if frozen {
                Some("manual: administrator freeze".into())
            } else {
                limit
            };
            Some(AccountBudgetUpdate {
                spent_today_usd: account.spent_today_usd,
                spent_month_usd: account.spent_month_usd,
                circuit_reason: reason,
            })
        })?
        .ok_or_else(|| OsError::NotFound(format!("account {id}")))?;
    if !frozen
        && let Some(limit) =
            account.budget_limit_reason(account.spent_today_usd, account.spent_month_usd)
    {
        return Err(OsError::Conflict(limit));
    }
    Ok(account)
}
