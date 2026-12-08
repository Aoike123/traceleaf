use super::*;

struct ActiveWriterGuard {
    scoped_keys: Vec<String>,
    active_writers: ActiveWriterMap,
    exit_tx: Option<watch::Sender<bool>>,
}

impl ActiveWriterGuard {
    fn register(scoped_keys: Vec<String>, active_writers: ActiveWriterMap) -> Self {
        let (exit_tx, exit_rx) = watch::channel(false);
        {
            let mut map = lock_state(&active_writers);
            for key in &scoped_keys {
                let list = map.entry(key.clone()).or_default();
                list.retain(|rx| !*rx.borrow());
                list.push(exit_rx.clone());
            }
        }
        Self {
            scoped_keys,
            active_writers,
            exit_tx: Some(exit_tx),
        }
    }
}

impl Drop for ActiveWriterGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.exit_tx.take() {
            let _ = tx.send(true);
        }
        let mut map = lock_state(&self.active_writers);
        for key in &self.scoped_keys {
            if let Some(list) = map.get_mut(key) {
                list.retain(|rx| !*rx.borrow());
                if list.is_empty() {
                    map.remove(key);
                }
            }
        }
    }
}

pub(super) struct HeldWrites {
    pub(super) db: OsDb,
    pub(super) leases: Vec<(os_db::ResourceLease, u64)>,
    pub(super) active_call_leases: ActiveCallLeaseMap,
    pub(super) retry_queue: Arc<RetryCleanupQueue>,
    pub(super) heartbeat: Option<tokio::task::JoinHandle<()>>,
    #[cfg(test)]
    pub(super) post_first_delete_hook: AcquireHookSlot,
}

impl HeldWrites {
    pub(super) async fn release_async(&mut self) -> Result<(), AppError> {
        if let Some(task) = self.heartbeat.take() {
            task.abort();
            let _ = task.await;
        }
        let mut failure = None;
        #[cfg(test)]
        let mut deleted_any = false;
        while let Some((lease, gen_id)) = self.leases.last().cloned() {
            let active_key = (lease.holder_thread.clone(), lease.lease_key.clone());
            let key = lease.lease_key.clone();
            #[cfg(test)]
            let injected_fail = self.retry_queue.should_fail_delete_for_test();
            #[cfg(not(test))]
            let injected_fail = false;

            let res = if injected_fail {
                Err(os_db::DbError::Sqlite(
                    os_db::rusqlite::Error::SqliteFailure(
                        os_db::rusqlite::ffi::Error::new(os_db::rusqlite::ffi::SQLITE_BUSY),
                        Some("injected lease delete failure".into()),
                    ),
                ))
            } else {
                self.db
                    .release_lease_with_generation_async(lease.clone(), gen_id)
                    .await
            };
            let _ = self.leases.pop();
            match res {
                Ok(true) => {
                    decrement_active_call_lease(&self.active_call_leases, &active_key, gen_id);
                    #[cfg(test)]
                    if !deleted_any {
                        deleted_any = true;
                        let hook = lock_state(&self.post_first_delete_hook).take();
                        if let Some(hook) = hook {
                            hook();
                        }
                    }
                }
                Ok(false) => {
                    decrement_active_call_lease(&self.active_call_leases, &active_key, gen_id);
                    failure = Some(AppError::Conflict(format!("studio lease {key} was lost")));
                }
                Err(e) => {
                    // Retain active protection and queue generational retry cleanup until SQLite
                    // confirms the row is deleted or superseded.
                    self.retry_queue.enqueue(lease, gen_id);
                    failure = Some(e.into());
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

struct LeaseCleanupBatch {
    db: OsDb,
    remaining: Vec<(os_db::ResourceLease, u64)>,
    active_call_leases: ActiveCallLeaseMap,
    retry_queue: Arc<RetryCleanupQueue>,
}

impl LeaseCleanupBatch {
    fn release_sync(&mut self) {
        for (lease, gen_id) in self.remaining.drain(..) {
            let active_key = (lease.holder_thread.clone(), lease.lease_key.clone());
            let res = self.db.run_blocking_release(&lease, gen_id);
            match res {
                Ok(_) => decrement_active_call_lease(&self.active_call_leases, &active_key, gen_id),
                Err(_) => self.retry_queue.enqueue(lease, gen_id),
            }
        }
    }
}

trait DbBlockingReleaseExt {
    fn run_blocking_release(
        &self,
        lease: &os_db::ResourceLease,
        generation: u64,
    ) -> Result<bool, os_db::DbError>;
}

impl DbBlockingReleaseExt for OsDb {
    fn run_blocking_release(
        &self,
        lease: &os_db::ResourceLease,
        generation: u64,
    ) -> Result<bool, os_db::DbError> {
        self.with_conn(|conn| {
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
    }
}

impl Drop for LeaseCleanupBatch {
    fn drop(&mut self) {
        if !self.remaining.is_empty() {
            self.release_sync();
        }
    }
}

impl Drop for HeldWrites {
    fn drop(&mut self) {
        if let Some(task) = self.heartbeat.take() {
            task.abort();
        }
        let remaining = std::mem::take(&mut self.leases);
        if remaining.is_empty() {
            return;
        }
        let mut batch = LeaseCleanupBatch {
            db: self.db.clone(),
            remaining,
            active_call_leases: self.active_call_leases.clone(),
            retry_queue: self.retry_queue.clone(),
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            std::mem::drop(handle.spawn_blocking(move || batch.release_sync()));
        } else {
            batch.release_sync();
        }
    }
}

impl StudioLeases {
    pub(crate) async fn call_write(
        &self,
        studio: Arc<dyn StudioPlugin>,
        ctx: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, AppError> {
        let mut keys = BTreeSet::new();
        for key in studio.resolve_lease_keys(&call.name, &call.arguments) {
            keys.insert(
                self.resolve_resource_key(&key, &ctx.thread_id, &ctx.studio_id)
                    .await?,
            );
        }
        if keys.is_empty() {
            return Err(AppError::InvalidArgument(
                "write tool supplied no resource lease keys".into(),
            ));
        }

        let keys_vec: Vec<String> = keys.iter().cloned().collect();
        self.await_expired_active_writers(&keys_vec)
            .await
            .map_err(AppError::from)?;

        let ttl = self.sqlite.default_ttl_ms();
        let db = self.db().clone();
        let active_call_leases = self.active_call_leases.clone();
        let retry_queue = self.retry_queue.clone();
        #[cfg(test)]
        let post_first_delete_hook = self.post_first_delete_hook.clone();
        let holder = ctx.thread_id.clone();
        let studio_id = ctx.studio_id.clone();

        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let mut held = HeldWrites {
                db: db.clone(),
                leases: Vec::new(),
                active_call_leases: active_call_leases.clone(),
                retry_queue,
                heartbeat: None,
                #[cfg(test)]
                post_first_delete_hook,
            };

            let db_for_tx = db.clone();
            let holder_for_tx = holder.clone();
            let studio_for_tx = studio_id.clone();
            let now = os_governance::now_ms();
            let claimed = tokio::task::spawn_blocking(move || {
                db_for_tx.write_transaction(move |tx| {
                    ensure_lease_generation_schema(tx)?;
                    let archived: Option<bool> = tx
                        .query_row(
                            "SELECT archived FROM threads WHERE id = ?1",
                            [&holder_for_tx],
                            |r| r.get(0),
                        )
                        .optional()?;
                    match archived {
                        None => {
                            return Err(os_db::DbError::InvalidData(format!(
                                "NOT_FOUND:write requires registered thread {holder_for_tx}"
                            )));
                        }
                        Some(true) => {
                            return Err(os_db::DbError::Conflict(format!(
                                "thread `{holder_for_tx}` is archived"
                            )));
                        }
                        Some(false) => {}
                    }

                    let mut acquired = Vec::with_capacity(keys.len());
                    for scoped_key in keys {
                        let existing: Option<(String, i64)> = tx
                            .query_row(
                                "SELECT holder_thread, expires_at_ms FROM resource_leases WHERE lease_key = ?1",
                                [&scoped_key],
                                |row| Ok((row.get(0)?, row.get(1)?)),
                            )
                            .optional()?;
                        if existing
                            .as_ref()
                            .is_some_and(|(owner, exp)| owner == &holder_for_tx && *exp > now)
                        {
                            return Err(os_db::DbError::Conflict(format!(
                                "LEASE_CONFLICT: {scoped_key} is already in use by {holder_for_tx}"
                            )));
                        }
                        let generation = allocate_lease_generation_tx(tx, &scoped_key)?;
                        let lease = os_db::ResourceLease {
                            lease_key: scoped_key.clone(),
                            holder_thread: holder_for_tx.clone(),
                            studio_id: studio_for_tx.clone(),
                            acquired_at_ms: now,
                            heartbeat_at_ms: now,
                            expires_at_ms: now.saturating_add(ttl),
                        };
                        if !os_db::lease_generation::upsert_lease_with_generation(tx, &lease, generation_to_i64(generation))? {
                            return Err(os_db::DbError::Conflict(format!(
                                "LEASE_CONFLICT: resource `{scoped_key}` is locked by another thread"
                            )));
                        }
                        acquired.push((lease, generation));
                    }
                    Ok(acquired)
                })
            })
            .await
            .map_err(|e| AppError::Runtime(format!("write lease acquire task failed: {e}")));

            match claimed {
                Ok(Ok(acquired)) => {
                    for (lease, generation) in &acquired {
                        let active_key = (lease.holder_thread.clone(), lease.lease_key.clone());
                        increment_active_call_lease(&active_call_leases, active_key, *generation);
                    }
                    held.leases = acquired;
                    if let Err(returned_held) = tx.send(Ok(held)) {
                        drop(returned_held);
                    }
                }
                Ok(Err(os_db::DbError::InvalidData(msg))) if msg.starts_with("NOT_FOUND:") => {
                    let detail = msg.trim_start_matches("NOT_FOUND:").to_owned();
                    let _ = tx.send(Err(AppError::NotFound(detail)));
                }
                Ok(Err(db_err)) => {
                    let _ = tx.send(Err(AppError::from(db_err)));
                }
                Err(join_err) => {
                    let _ = tx.send(Err(join_err));
                }
            }
        });

        let mut held = rx
            .await
            .map_err(|_| AppError::Runtime("supervised write lease task aborted".into()))??;

        let expected_generations: Vec<(String, u64)> = held
            .leases
            .iter()
            .map(|(l, g)| (l.lease_key.clone(), *g))
            .collect();
        self.verify_active_generations(&ctx.thread_id, &expected_generations)?;

        let (lost_lease_tx, mut lost_lease_rx) = watch::channel(false);
        let heartbeat_lost: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
        let lost_flag = heartbeat_lost.clone();
        let leases_for_hb = held.leases.clone();
        let active_for_hb = self.active_call_leases.clone();
        let db = self.db().clone();
        let interval = Duration::from_millis(
            u64::try_from(self.sqlite.default_heartbeat_interval_ms().max(1)).unwrap_or(1_000),
        );
        held.heartbeat = Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let now = os_governance::now_ms();
                let expires = now.saturating_add(ttl);
                for (lease, expected_gen) in &leases_for_hb {
                    let gen_ok = lock_state(&active_for_hb)
                        .get(&(lease.holder_thread.clone(), lease.lease_key.clone()))
                        .is_some_and(|s| s.count > 0 && s.generation == *expected_gen);
                    if !gen_ok {
                        *lock_state(&lost_flag) = Some(format!(
                            "stale studio lease generation for {}",
                            lease.lease_key
                        ));
                        let _ = lost_lease_tx.send(true);
                        return;
                    }
                    match db
                        .renew_lease_with_generation_async(lease, *expected_gen, now, expires)
                        .await
                    {
                        Ok(true) => {}
                        Ok(false) => {
                            *lock_state(&lost_flag) =
                                Some(format!("studio lease {} expired", lease.lease_key));
                            let _ = lost_lease_tx.send(true);
                            return;
                        }
                        Err(e) => {
                            *lock_state(&lost_flag) = Some(e.to_string());
                            let _ = lost_lease_tx.send(true);
                            return;
                        }
                    }
                }
            }
        }));

        if *lost_lease_rx.borrow() {
            let _ = held.release_async().await;
            return Err(AppError::Conflict(
                lock_state(&heartbeat_lost)
                    .take()
                    .unwrap_or_else(|| "studio lease expired".into()),
            ));
        }

        let writer_guard = ActiveWriterGuard::register(keys_vec, self.active_writers.clone());
        let ctx_owned = ctx.clone();
        let verifier = self;
        let expected_for_commit = expected_generations;
        let heartbeat_lost_task = heartbeat_lost.clone();
        let (done_tx, done_rx) = oneshot::channel();
        tokio::spawn(async move {
            let _writer_guard = writer_guard;
            let call_id = call.call_id.clone();
            let wait_lost = async move {
                let _ = lost_lease_rx.wait_for(|lost| *lost).await;
            };
            let call_result = tokio::select! {
                biased;
                () = wait_lost => {
                    let _ = studio.cancel_tool(&ctx_owned, &call_id).await;
                    Err(StudioError::LeaseConflict(
                        lock_state(&heartbeat_lost_task)
                            .clone()
                            .unwrap_or_else(|| "studio lease expired".into()),
                    ))
                }
                res = studio.call_tool(&ctx_owned, call) => res,
            };
            let _ = done_tx.send((call_result, held));
        });

        let (call_result, mut held) = done_rx
            .await
            .map_err(|_| AppError::Runtime("supervised write execution task aborted".into()))?;

        // Check SQLite generation BEFORE releasing so stale/fenced commits cannot silently commit.
        let generation_check = verifier
            .verify_sqlite_generations(&ctx.thread_id, &expected_for_commit)
            .await;
        let release_result = held.release_async().await;

        if let Some(reason) = lock_state(&heartbeat_lost).take() {
            return Err(AppError::Conflict(reason));
        }
        generation_check?;
        match release_result {
            Ok(()) => call_result.map_err(AppError::from),
            Err(release_err) => Err(release_err),
        }
    }
}
