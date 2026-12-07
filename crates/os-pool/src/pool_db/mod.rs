//! SQLite storage for endpoints, per-pool strategies and media ambiguity breakers.

mod ambiguities;
mod codec;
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
pub use endpoints::PoolEndpointStore;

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
