use crate::{AttentionItem, DbError, OsDb, ResourceLease, select_rows};
use rusqlite::{Transaction, TransactionBehavior, params};

impl OsDb {
    lookup!(resource_lease, ResourceLease, lease_key: &str);

    /// Use acquired_at_ms as the caller's current time. A live lease wins even
    /// against another acquisition by the same thread. Heartbeats renew it separately.
    pub fn try_acquire_lease(&self, lease: &ResourceLease) -> Result<bool, DbError> {
        if lease.heartbeat_at_ms != lease.acquired_at_ms
            || lease.expires_at_ms <= lease.acquired_at_ms
        {
            return Err(DbError::InvalidData(
                "invalid initial lease interval".into(),
            ));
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

    /// Peeks pending outbox rows in ascending sequence order without deleting them.
    ///
    /// # Errors
    /// Returns [`DbError`] if the connection lock is poisoned or the SQLite query/decoding fails.
    pub fn peek_attention_outbox(
        &self,
        limit: usize,
    ) -> Result<Vec<(i64, String, Option<AttentionItem>)>, DbError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT o.seq AS outbox_seq, o.attention_id AS outbox_attention_id,
                        a.id, a.studio_id, a.workspace_id, a.thread_id, a.kind,
                        a.priority, a.summary, a.payload_json, a.status,
                        a.created_at_ms, a.resolved_at_ms
                 FROM attention_outbox o
                 LEFT JOIN attention_queue a ON a.id = o.attention_id
                 ORDER BY o.seq ASC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map([limit_i64], |row| {
                let seq: i64 = row.get("outbox_seq")?;
                let attention_id: String = row.get("outbox_attention_id")?;
                let item_id: Option<String> = row.get("id")?;
                let item = if item_id.is_some() {
                    Some(AttentionItem::read(row)?)
                } else {
                    None
                };
                Ok((seq, attention_id, item))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Deletes strictly the acknowledged outbox sequence numbers inside an immediate transaction.
    ///
    /// # Errors
    /// Returns [`DbError`] if the transaction fails or the connection lock is poisoned.
    pub fn ack_attention_outbox(&self, seqs: &[i64]) -> Result<usize, DbError> {
        if seqs.is_empty() {
            return Ok(0);
        }
        self.write_transaction(|tx| {
            let mut stmt = tx.prepare("DELETE FROM attention_outbox WHERE seq = ?1")?;
            let mut deleted = 0_usize;
            for &seq in seqs {
                deleted = deleted.saturating_add(stmt.execute([seq])?);
            }
            Ok(deleted)
        })
    }

    /// Moves a poisoned outbox entry into `attention_outbox_quarantine` and removes it from `attention_outbox`.
    ///
    /// # Errors
    /// Returns [`DbError`] if the immediate transaction fails or the connection lock is poisoned.
    pub fn quarantine_attention_outbox(
        &self,
        seq: i64,
        attention_id: &str,
        error_message: &str,
        now_ms: i64,
    ) -> Result<(), DbError> {
        self.write_transaction(|tx| {
            tx.execute(
                "INSERT INTO attention_outbox_quarantine (
                     seq, attention_id, error_message, quarantined_at_ms
                 ) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(seq) DO UPDATE SET
                     attention_id = excluded.attention_id,
                     error_message = excluded.error_message,
                     quarantined_at_ms = excluded.quarantined_at_ms",
                params![seq, attention_id, error_message, now_ms],
            )?;
            tx.execute("DELETE FROM attention_outbox WHERE seq = ?1", [seq])?;
            Ok(())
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
        self.write_transaction(|tx| {
            Ok(tx.execute(
                "UPDATE attention_queue SET status='resolved', resolved_at_ms=?2
            WHERE id=?1 AND status='pending'",
                params![id, resolved_at_ms],
            )? == 1)
        })
    }
}
