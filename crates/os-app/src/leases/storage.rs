use super::*;

pub(super) fn claim_single_lease_sync(
    db: &OsDb,
    scoped_key: &str,
    holder: &str,
    studio: &str,
    now: i64,
    ttl: i64,
    require_unarchived_thread: bool,
) -> Result<(os_db::ResourceLease, u64), OsError> {
    let lease = os_db::ResourceLease {
        lease_key: scoped_key.to_owned(),
        holder_thread: holder.to_owned(),
        studio_id: studio.to_owned(),
        acquired_at_ms: now,
        heartbeat_at_ms: now,
        expires_at_ms: now.saturating_add(ttl),
    };
    let scoped_owned = scoped_key.to_owned();
    let holder_owned = holder.to_owned();
    let attempt = lease;
    db.write_transaction(move |tx| {
        ensure_lease_generation_schema(tx)?;
        if require_unarchived_thread {
            let archived: Option<bool> = tx
                .query_row(
                    "SELECT archived FROM threads WHERE id = ?1",
                    [&holder_owned],
                    |r| r.get(0),
                )
                .optional()?;
            match archived {
                None => {
                    return Ok(Err(OsError::NotFound(format!(
                        "thread `{holder_owned}` not found"
                    ))));
                }
                Some(true) => {
                    return Ok(Err(OsError::Conflict(format!(
                        "thread `{holder_owned}` is archived"
                    ))));
                }
                Some(false) => {}
            }
        }
        let existing: Option<(String, i64)> = tx
            .query_row(
                "SELECT holder_thread, expires_at_ms FROM resource_leases WHERE lease_key = ?1",
                [&scoped_owned],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if existing
            .as_ref()
            .is_some_and(|(owner, exp)| owner == &holder_owned && *exp > now)
        {
            return Ok(Err(OsError::Conflict(format!(
                "LEASE_CONFLICT: {scoped_owned} is already in use by {holder_owned}"
            ))));
        }
        let generation = allocate_lease_generation_tx(tx, &attempt.lease_key)?;
        if os_db::lease_generation::upsert_lease_with_generation(
            tx,
            &attempt,
            generation_to_i64(generation),
        )? {
            Ok(Ok((attempt, generation)))
        } else {
            Ok(Err(OsError::Conflict(format!(
                "LEASE_CONFLICT: resource `{scoped_owned}` is locked by another thread"
            ))))
        }
    })?
}

#[async_trait::async_trait]
pub(super) trait DbLeaseAsyncExt {
    async fn renew_lease_with_generation_async(
        &self,
        lease: &os_db::ResourceLease,
        generation: u64,
        now_ms: i64,
        expires_at_ms: i64,
    ) -> Result<bool, os_db::DbError>;
    async fn release_lease_with_generation_async(
        &self,
        lease: os_db::ResourceLease,
        generation: u64,
    ) -> Result<bool, os_db::DbError>;
}

#[async_trait::async_trait]
impl DbLeaseAsyncExt for OsDb {
    async fn renew_lease_with_generation_async(
        &self,
        lease: &os_db::ResourceLease,
        generation: u64,
        now_ms: i64,
        expires_at_ms: i64,
    ) -> Result<bool, os_db::DbError> {
        let lease = lease.clone();
        self.run(move |conn| {
            ensure_lease_generation_schema(conn)?;
            os_db::lease_generation::renew_lease_with_generation(
                conn,
                &lease,
                generation_to_i64(generation),
                now_ms,
                expires_at_ms,
            )
        })
        .await
    }

    async fn release_lease_with_generation_async(
        &self,
        lease: os_db::ResourceLease,
        generation: u64,
    ) -> Result<bool, os_db::DbError> {
        self.run(move |conn| {
            ensure_lease_generation_schema(conn)?;
            let changed = conn.execute(
                "DELETE FROM resource_leases
                 WHERE lease_key=?1 AND holder_thread=?2 AND acquired_at_ms=?3 AND lease_generation=?4",
                os_db::rusqlite::params![
                    lease.lease_key,
                    lease.holder_thread,
                    lease.acquired_at_ms,
                    generation_to_i64(generation),
                ],
            )?;
            Ok(changed == 1)
        })
        .await
    }
}
