//! Per-pool routing strategy serialization and SQLite persistence.

use std::collections::HashMap;

use os_db::{
    DbError, OsDb,
    rusqlite::{
        self, Connection, ToSql,
        types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef},
    },
};
use serde::Deserialize;
use serde::de::IntoDeserializer;

use super::{PoolEndpointStore, storage, write};
use crate::util::now_ms;
use crate::{PoolError, RoutingStrategy};

impl ToSql for RoutingStrategy {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        let name = match self {
            Self::StickyPriority => "sticky_priority",
            Self::MostRemaining => "most_remaining",
            Self::ExpiringSoon => "expiring_soon",
            Self::WeightedRoundRobin => "weighted_round_robin",
            Self::LowestLatency => "lowest_latency",
        };
        Ok(name.into())
    }
}

impl FromSql for RoutingStrategy {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Self::deserialize(value.as_str()?.into_deserializer())
            .map_err(|err: serde::de::value::Error| FromSqlError::Other(Box::new(err)))
    }
}

fn read_pool_strategies(conn: &Connection) -> Result<HashMap<String, RoutingStrategy>, DbError> {
    let mut stmt = conn.prepare("SELECT pool_id, strategy FROM pool_strategies")?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

impl PoolEndpointStore {
    pub fn set_pool_strategy(
        db: &OsDb,
        pool_id: &str,
        strategy: RoutingStrategy,
    ) -> Result<(), PoolError> {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO pool_strategies (pool_id, strategy, updated_at_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT(pool_id) DO UPDATE SET strategy=excluded.strategy, updated_at_ms=excluded.updated_at_ms",
                (pool_id, strategy, now_ms()),
            )?;
            Ok(())
        })
        .map_err(storage)
    }

    pub fn load_pool_strategies(db: &OsDb) -> Result<HashMap<String, RoutingStrategy>, PoolError> {
        db.with_conn(read_pool_strategies).map_err(storage)
    }

    /// On first attachment, persist in-memory settings for pools the database
    /// has never configured and return the resulting snapshot atomically.
    pub(crate) fn seed_pool_strategies(
        db: &OsDb,
        defaults: &HashMap<String, RoutingStrategy>,
    ) -> Result<HashMap<String, RoutingStrategy>, PoolError> {
        write(db, |tx| {
            let mut insert = tx.prepare(
                "INSERT INTO pool_strategies (pool_id, strategy, updated_at_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT(pool_id) DO NOTHING",
            )?;
            let now = now_ms();
            for (pool_id, strategy) in defaults {
                insert.execute((pool_id, strategy, now))?;
            }
            read_pool_strategies(tx)
        })
    }
}
