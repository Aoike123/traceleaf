use super::*;

struct RetryItem {
    lease: ResourceLease,
    active_call: bool,
}

#[derive(Default)]
struct RetryState {
    pending: Vec<RetryItem>,
    worker_running: bool,
}

impl RetryState {
    fn pop_or_exit(&mut self) -> Option<Vec<RetryItem>> {
        if self.pending.is_empty() {
            self.worker_running = false;
            None
        } else {
            Some(std::mem::take(&mut self.pending))
        }
    }
}

pub(super) struct RetryCleanupQueue {
    db: OsDb,
    active_call_leases: ActiveCallLeaseMap,
    runtime_leases: RuntimeLeaseMap,
    state: StdMutex<RetryState>,
    #[cfg(test)]
    before_return: StdMutex<Option<(tokio::sync::oneshot::Sender<()>, Arc<std::sync::Barrier>)>>,
    #[cfg(test)]
    pub(super) inject_delete_failures: std::sync::atomic::AtomicUsize,
}

impl RetryCleanupQueue {
    pub(super) fn new(
        db: OsDb,
        active_call_leases: ActiveCallLeaseMap,
        runtime_leases: RuntimeLeaseMap,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            active_call_leases,
            runtime_leases,
            state: StdMutex::default(),
            #[cfg(test)]
            before_return: StdMutex::default(),
            #[cfg(test)]
            inject_delete_failures: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub(super) fn enqueue(self: &Arc<Self>, lease: os_db::ResourceLease, generation: u64) {
        self.schedule(domain_lease(lease, generation), true);
    }

    pub(super) fn enqueue_runtime_only(self: &Arc<Self>, lease: ResourceLease) {
        self.schedule(lease, false);
    }

    fn schedule(self: &Arc<Self>, lease: ResourceLease, active_call: bool) {
        let mut state = lock_state(&self.state);
        state.pending.push(RetryItem { lease, active_call });
        if state.worker_running {
            return;
        }
        state.worker_running = true;
        drop(state);
        let queue = Arc::clone(self);
        std::thread::spawn(move || queue.drain());
    }

    fn drain(&self) {
        loop {
            let batch = lock_state(&self.state).pop_or_exit();
            let Some(batch) = batch else {
                #[cfg(test)]
                {
                    let barrier = lock_state(&self.before_return).take();
                    if let Some((arrived, barrier)) = barrier {
                        let _ = arrived.send(());
                        barrier.wait();
                    }
                }
                break;
            };
            let mut requeue = Vec::new();
            for item in batch {
                let lease = &item.lease;
                match self.try_cleanup_one(lease) {
                    Ok(()) => {
                        if item.active_call {
                            let key = (lease.holder_thread.clone(), lease.lease_key.clone());
                            decrement_active_call_lease(
                                &self.active_call_leases,
                                &key,
                                lease.lease_generation,
                            );
                        }
                        forget_runtime_lease(&self.runtime_leases, lease);
                    }
                    Err(_) => {
                        requeue.push(item);
                    }
                }
            }

            if !requeue.is_empty() {
                lock_state(&self.state).pending.extend(requeue);
                std::thread::sleep(Duration::from_millis(15));
            }
        }
    }

    pub(super) fn try_cleanup_one(&self, lease: &ResourceLease) -> Result<(), os_db::DbError> {
        #[cfg(test)]
        if self.should_fail_delete_for_test() {
            return Err(os_db::DbError::Sqlite(
                os_db::rusqlite::Error::SqliteFailure(
                    os_db::rusqlite::ffi::Error::new(os_db::rusqlite::ffi::SQLITE_BUSY),
                    Some("injected lease delete failure".into()),
                ),
            ));
        }
        let generation = lease.lease_generation;
        let lease_owned = lease.clone();
        self.db
            .with_conn(move |conn| {
                ensure_lease_generation_schema(conn)?;
                let deleted = conn.execute(
                    "DELETE FROM resource_leases
                     WHERE lease_key=?1 AND holder_thread=?2 AND acquired_at_ms=?3 AND lease_generation=?4",
                    os_db::rusqlite::params![
                        lease_owned.lease_key,
                        lease_owned.holder_thread,
                        lease_owned.acquired_at_ms,
                        generation_to_i64(generation),
                    ],
                )?;
                if deleted == 1 {
                    return Ok(());
                }
                // Check whether the row is already gone or superseded by a newer generation.
                let current_gen: Option<i64> = conn
                    .query_row(
                        "SELECT lease_generation FROM resource_leases WHERE lease_key = ?1",
                        [&lease_owned.lease_key],
                        |r| r.get(0),
                    )
                    .optional()?;
                match current_gen {
                    None => Ok(()),
                    Some(g) if g != generation_to_i64(generation) => Ok(()),
                    Some(_) => Err(os_db::DbError::Conflict(format!(
                        "lease `{}` cleanup pending generation {generation}",
                        lease_owned.lease_key
                    ))),
                }
            })
    }

    #[cfg(test)]
    pub(super) fn should_fail_delete_for_test(&self) -> bool {
        let mut cur = self.inject_delete_failures.load(Ordering::Acquire);
        while cur > 0 {
            match self.inject_delete_failures.compare_exchange(
                cur,
                cur - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(next) => cur = next,
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn enqueue_during_worker_exit_starts_a_new_drain() {
        let db = OsDb::open_in_memory().unwrap();
        let queue = RetryCleanupQueue::new(db, Default::default(), Default::default());
        let first = Arc::new(std::sync::Barrier::new(2));
        let second = Arc::new(std::sync::Barrier::new(2));
        let (exiting_first, first_exit) = tokio::sync::oneshot::channel();
        let (exiting_second, second_exit) = tokio::sync::oneshot::channel();
        let lease = ResourceLease {
            lease_generation: 1,
            holder_thread: "holder".into(),
            lease_key: "key".into(),
            studio_id: "studio".into(),
            acquired_at_ms: 1,
            heartbeat_at_ms: 1,
            expires_at_ms: 2,
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            *lock_state(&queue.before_return) = Some((exiting_first, first.clone()));
            queue.enqueue_runtime_only(lease.clone());
            first_exit.await.unwrap();
            *lock_state(&queue.before_return) = Some((exiting_second, second.clone()));
            queue.enqueue_runtime_only(ResourceLease {
                lease_generation: 2,
                ..lease
            });
            second_exit.await.unwrap();
            let state = lock_state(&queue.state);
            assert!(state.pending.is_empty() && !state.worker_running);
            drop(state);
            second.wait();
            first.wait();
        })
        .await
        .expect("both workers relinquish the queue");
    }
}
