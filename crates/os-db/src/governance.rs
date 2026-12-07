use crate::{AttentionItem, DbError, OsDb, ResourceLease, select_rows};
use rusqlite::{Transaction, TransactionBehavior, params};
use std::io::{Error, ErrorKind};

impl OsDb {
    lookup!(resource_lease, ResourceLease, lease_key: &str);

    /// Use acquired_at_ms as the caller's current time. A live lease wins even
    /// against another acquisition by the same thread. Heartbeats renew it separately.
    pub fn try_acquire_lease(&self, lease: &ResourceLease) -> Result<bool, DbError> {
        if lease.heartbeat_at_ms != lease.acquired_at_ms
            || lease.expires_at_ms <= lease.acquired_at_ms
        {
            return Err(
                Error::new(ErrorKind::InvalidInput, "invalid initial lease interval").into(),
            );
        }
        self.with_conn(|conn| Ok(lease.write(conn, "ON CONFLICT(lease_key) DO UPDATE SET
            holder_thread=excluded.holder_thread, studio_id=excluded.studio_id,
            acquired_at_ms=excluded.acquired_at_ms, heartbeat_at_ms=excluded.heartbeat_at_ms,
            expires_at_ms=excluded.expires_at_ms WHERE resource_leases.expires_at_ms <= excluded.acquired_at_ms")? == 1))
    }

    pub fn renew_lease(
        &self,
        lease: &ResourceLease,
        now_ms: i64,
        expires_at_ms: i64,
    ) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            Ok(conn.execute(
                "UPDATE resource_leases SET heartbeat_at_ms=?4, expires_at_ms=?5
            WHERE lease_key=?1 AND holder_thread=?2 AND acquired_at_ms=?3
            AND heartbeat_at_ms<=?4 AND expires_at_ms>?4 AND ?5>?4 AND ?5>=expires_at_ms",
                params![
                    lease.lease_key,
                    lease.holder_thread,
                    lease.acquired_at_ms,
                    now_ms,
                    expires_at_ms
                ],
            )? == 1)
        })
    }

    pub fn release_lease(&self, lease: &ResourceLease) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            Ok(conn.execute(
                "DELETE FROM resource_leases
            WHERE lease_key=?1 AND holder_thread=?2 AND acquired_at_ms=?3",
                params![lease.lease_key, lease.holder_thread, lease.acquired_at_ms],
            )? == 1)
        })
    }

    pub fn insert_attention(&self, item: &AttentionItem) -> Result<(), DbError> {
        self.write_transaction(|tx| {
            item.write(tx, "")?;
            Ok(())
        })
    }

    lookup!(attention_item, AttentionItem, id: &str);

    /// Drain changes in sequence order, returning the current row for each event.
    pub fn drain_attention_outbox(&self) -> Result<Vec<AttentionItem>, DbError> {
        self.with_conn(|conn| {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let items = select_rows(
                &tx,
                "SELECT a.* FROM attention_outbox o
                 JOIN attention_queue a ON a.id=o.attention_id ORDER BY o.seq",
                [],
                AttentionItem::read,
            )?;
            // The write lock excludes new events until commit. Discard entries for deleted rows too.
            tx.execute("DELETE FROM attention_outbox", [])?;
            tx.commit()?;
            Ok(items)
        })
    }

    pub fn pending_attention(&self, studio_id: &str) -> Result<Vec<AttentionItem>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT * FROM attention_queue WHERE studio_id=?1 AND status='pending'
                ORDER BY priority DESC, created_at_ms ASC, id",
            )?;
            Ok(stmt
                .query_map([studio_id], AttentionItem::read)?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn resolve_attention(&self, id: &str, resolved_at_ms: i64) -> Result<bool, DbError> {
        let resolved = self.with_conn(|conn| {
            Ok(conn.execute(
                "UPDATE attention_queue SET status='resolved', resolved_at_ms=?2
            WHERE id=?1 AND status='pending'",
                params![id, resolved_at_ms],
            )? == 1)
        })?;
        if resolved {
            self.notify_attention_wakeup();
        }
        Ok(resolved)
    }
}
