//! SQLite storage for endpoints, per-pool strategies and media ambiguity breakers.

mod ambiguities;
mod codec;
mod dispatch;
mod endpoints;
mod strategies;

#[cfg(test)]
mod tests;

use os_db::{
    DbError, OsDb,
    rusqlite::{Transaction, TransactionBehavior},
};

use crate::PoolError;

#[cfg(test)]
use ambiguities::ALERT_BATCH;
pub(crate) use ambiguities::{
    initialize_ambiguities, open_ambiguities, resolution_times, resolve_ambiguities, save_ambiguity,
};
pub(crate) use dispatch::{
    DbClaimResult, claim_dispatch_slot_and_intent, claim_resume_poll_lease, expire_dispatch_lease,
    expiry_detail, is_job_latched_in_ledger, logical_base_request_key, lookup_dispatch_by_job_id,
    lookup_dispatch_by_request_key, lookup_dispatches_by_base_key,
    mark_dispatch_ambiguous_with_lease, mark_dispatch_confirmed_rejected_with_lease,
    mark_dispatch_failed_if_submitting_with_lease, parse_slot_index,
    preserve_late_dispatch_confirmation, record_dispatch_accepted_with_poll_lease,
    record_dispatch_completed_with_lease, record_dispatch_intent_with_options,
    renew_dispatch_lease, transition_to_publishing_with_lease, verify_dispatch_lease_owner,
};
pub use endpoints::PoolEndpointStore;
pub(crate) use endpoints::{
    bump_or_adopt_endpoint_generation, commit_endpoint_enabled, committed_enable_changes,
    retire_endpoint_generation, sync_router_endpoint_generations,
};

pub(super) fn storage(error: DbError) -> PoolError {
    PoolError::Storage(error.to_string())
}

pub(super) fn write<T>(
    db: &OsDb,
    action: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
) -> Result<T, PoolError> {
    db.with_conn(|conn| {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let result = action(&tx)?;
        tx.commit()?;
        Ok(result)
    })
    .map_err(storage)
}
