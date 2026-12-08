#[cfg(test)]
use std::sync::atomic::Ordering;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex as StdMutex, MutexGuard},
    time::Duration,
};

use os_core::OsError;
use os_db::{OsDb, rusqlite::OptionalExtension};
use os_governance::{LeaseManager, ResourceLease, SqliteLeaseManager, scoped_lease_key};
use os_studio_sdk::{
    StudioError, StudioPlugin, StudioRegistry, StudioSessionCtx, ToolCall, ToolResult,
};
use tokio::sync::{oneshot, watch};

use crate::error::AppError;

#[derive(Clone, Debug)]
struct TrackedLease {
    lease: os_db::ResourceLease,
    generation: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ActiveCallLease {
    count: usize,
    generation: u64,
}

pub(crate) type ActiveCallLeaseMap = Arc<StdMutex<HashMap<(String, String), ActiveCallLease>>>;
type RuntimeLeaseMap = Arc<StdMutex<HashMap<(String, String), TrackedLease>>>;

type ActiveWriterMap = Arc<StdMutex<HashMap<String, Vec<watch::Receiver<bool>>>>>;

#[cfg(test)]
type AcquireHookSlot = Arc<StdMutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

mod retry;
mod supervision;
use retry::RetryCleanupQueue;
#[cfg(test)]
use supervision::HeldWrites;

pub(crate) struct StudioLeases {
    sqlite: Arc<SqliteLeaseManager>,
    studios: Arc<StudioRegistry>,
    runtime_leases: RuntimeLeaseMap,
    active_call_leases: ActiveCallLeaseMap,
    active_writers: ActiveWriterMap,
    retry_queue: Arc<RetryCleanupQueue>,
    #[cfg(test)]
    acquire_hook: AcquireHookSlot,
    #[cfg(test)]
    post_first_delete_hook: AcquireHookSlot,
}

fn domain_lease(lease: os_db::ResourceLease, lease_generation: u64) -> ResourceLease {
    ResourceLease {
        lease_generation,
        lease_key: lease.lease_key,
        holder_thread: lease.holder_thread,
        studio_id: lease.studio_id,
        acquired_at_ms: lease.acquired_at_ms,
        heartbeat_at_ms: lease.heartbeat_at_ms,
        expires_at_ms: lease.expires_at_ms,
    }
}

/// Recover a short-lived synchronization mutex on plain lease tracking data.
fn lock_state<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn has_active_call_for_thread(active: &ActiveCallLeaseMap, thread_id: &str) -> bool {
    let map = lock_state(active);
    map.iter()
        .any(|((owner, _), state)| owner == thread_id && state.count > 0)
}

fn forget_runtime_lease(held: &RuntimeLeaseMap, handle: &ResourceLease) {
    lock_state(held).retain(|_, tracked| {
        tracked.generation != handle.lease_generation
            || tracked.lease.lease_key != handle.lease_key
            || tracked.lease.holder_thread != handle.holder_thread
    });
}

fn generation_to_i64(gen_id: u64) -> i64 {
    i64::try_from(gen_id).unwrap_or(i64::MAX)
}

pub(crate) fn ensure_lease_generation_schema(
    conn: &os_db::rusqlite::Connection,
) -> Result<(), os_db::DbError> {
    os_db::lease_generation::ensure_lease_generation_schema(conn)
}

fn allocate_lease_generation_tx(
    tx: &os_db::rusqlite::Transaction<'_>,
    lease_key: &str,
) -> Result<u64, os_db::DbError> {
    ensure_lease_generation_schema(tx)?;
    let seq = os_db::lease_generation::allocate_next_lease_generation(tx, lease_key)?;
    Ok(u64::try_from(seq.max(1)).unwrap_or(1))
}

impl StudioLeases {
    #[cfg(test)]
    pub(crate) async fn release(&self, raw: &str, holder: &str) -> Result<(), OsError> {
        let current = lock_state(&self.runtime_leases)
            .get(&(holder.into(), raw.into()))
            .cloned()
            .ok_or_else(|| OsError::NotFound(raw.into()))?;
        if current.generation != 1 {
            return Err(OsError::Conflict(
                "reacquired lease requires its generation handle".into(),
            ));
        }
        self.release_handle(&domain_lease(current.lease, current.generation))
            .await
    }

    pub(crate) fn new(sqlite: Arc<SqliteLeaseManager>, studios: Arc<StudioRegistry>) -> Self {
        let db = sqlite.db().clone();
        let runtime_leases = Arc::new(StdMutex::new(HashMap::new()));
        let active_call_leases = Arc::new(StdMutex::new(HashMap::new()));
        let retry_queue =
            RetryCleanupQueue::new(db, active_call_leases.clone(), runtime_leases.clone());
        Self {
            sqlite,
            studios,
            runtime_leases,
            active_call_leases,
            active_writers: Arc::new(StdMutex::new(HashMap::new())),
            retry_queue,
            #[cfg(test)]
            acquire_hook: Arc::new(StdMutex::new(None)),
            #[cfg(test)]
            post_first_delete_hook: Arc::new(StdMutex::new(None)),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_acquire_hook(&self, hook: impl Fn() + Send + Sync + 'static) {
        *lock_state(&self.acquire_hook) = Some(Arc::new(hook));
    }

    #[cfg(test)]
    pub(crate) fn inject_next_delete_failures(&self, count: usize) {
        self.retry_queue
            .inject_delete_failures
            .store(count, Ordering::Release);
    }

    pub(crate) fn db(&self) -> &OsDb {
        self.sqlite.db()
    }

    pub(crate) fn active_call_leases(&self) -> ActiveCallLeaseMap {
        self.active_call_leases.clone()
    }

    #[cfg(test)]
    pub(crate) fn active_generation(&self, holder: &str, key: &str) -> Option<u64> {
        lock_state(&self.runtime_leases)
            .get(&(holder.to_owned(), key.to_owned()))
            .map(|entry| entry.generation)
    }

    fn verify_active_generations(
        &self,
        holder: &str,
        expected: &[(String, u64)],
    ) -> Result<(), AppError> {
        let active = lock_state(&self.active_call_leases);
        for (scoped_key, expected_gen) in expected {
            let current = active.get(&(holder.to_owned(), scoped_key.clone()));
            match current {
                Some(state) if state.count > 0 && state.generation == *expected_gen => {}
                _ => {
                    return Err(AppError::Conflict(format!(
                        "stale lease generation for `{scoped_key}` (expected {expected_gen})"
                    )));
                }
            }
        }
        Ok(())
    }

    async fn verify_sqlite_generations(
        &self,
        holder: &str,
        expected: &[(String, u64)],
    ) -> Result<(), AppError> {
        let db = self.db().clone();
        let holder_owned = holder.to_owned();
        let expected_owned = expected.to_vec();
        db.run(move |conn| {
            ensure_lease_generation_schema(conn)?;
            for (scoped_key, expected_gen) in &expected_owned {
                let row: Option<(String, i64)> = conn
                    .query_row(
                        "SELECT holder_thread, lease_generation FROM resource_leases WHERE lease_key = ?1",
                        [scoped_key],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                match row {
                    Some((owner, gen_i64))
                        if owner == holder_owned && gen_i64 == generation_to_i64(*expected_gen) => {}
                    _ => {
                        return Err(os_db::DbError::Conflict(format!(
                            "stale SQLite lease generation for `{scoped_key}` (expected {expected_gen})"
                        )));
                    }
                }
            }
            Ok(())
        })
        .await
        .map_err(AppError::from)
    }

    async fn await_expired_active_writers(&self, scoped_keys: &[String]) -> Result<(), OsError> {
        const TAKEOVER_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
        for key in scoped_keys {
            let receivers: Vec<watch::Receiver<bool>> = {
                let mut map = lock_state(&self.active_writers);
                let Some(list) = map.get_mut(key) else {
                    continue;
                };
                list.retain(|rx| !*rx.borrow());
                if list.is_empty() {
                    map.remove(key);
                    continue;
                }
                list.clone()
            };
            if receivers.is_empty() {
                continue;
            }
            // Only await in-process writer exit when DB row is already expired or missing;
            // an active unexpired lease must fail fast with conflict instead of blocking.
            let key_q = key.clone();
            let now = os_governance::now_ms();
            let db_unexpired: bool = self
                .db()
                .run(move |conn| {
                    let exp: Option<i64> = conn
                        .query_row(
                            "SELECT expires_at_ms FROM resource_leases WHERE lease_key = ?1",
                            [&key_q],
                            |r| r.get(0),
                        )
                        .optional()?;
                    Ok(exp.is_some_and(|e| e > now))
                })
                .await?;
            if db_unexpired {
                continue;
            }
            for mut rx in receivers {
                if tokio::time::timeout(TAKEOVER_WAIT_TIMEOUT, rx.wait_for(|done| *done))
                    .await
                    .is_err()
                {
                    return Err(OsError::Conflict(format!(
                        "LEASE_CONFLICT: prior writer for `{key}` has not exited before takeover"
                    )));
                }
            }
        }
        Ok(())
    }

    async fn resolve_resource_key(
        &self,
        key: &str,
        holder: &str,
        studio: &str,
    ) -> Result<String, OsError> {
        let holder_owned = holder.to_owned();
        let row = self
            .db()
            .run(move |conn| {
                conn.query_row(
                    "SELECT w.id, w.studio_id, w.root_path, t.archived
                     FROM workspaces w
                     JOIN threads t ON w.id = t.workspace_id
                     WHERE t.id = ?1",
                    [&holder_owned],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, bool>(3)?,
                        ))
                    },
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?;

        let Some((workspace_id, studio_id, root_path, archived)) = row else {
            return Err(OsError::NotFound(format!(
                "thread `{holder}` workspace not found"
            )));
        };
        if archived {
            return Err(OsError::Conflict(format!("thread `{holder}` is archived")));
        }
        if studio != studio_id {
            return Err(OsError::InvalidArgument(format!(
                "thread `{holder}` belongs to studio `{studio_id}`"
            )));
        }

        let plugin = self
            .studios
            .get(&studio_id)
            .ok_or_else(|| OsError::NotFound(format!("unknown studio `{studio_id}`")))?;
        let normalized = plugin
            .normalize_lease_key(&PathBuf::from(root_path), key)
            .map_err(|err| match err {
                StudioError::Validation(message) => OsError::InvalidArgument(message),
                StudioError::LeaseConflict(message) => OsError::Conflict(message),
                StudioError::Message(message) => OsError::Storage(message),
            })?;
        // A normalized global:<resource> uses one lease per studio across all its workspaces.
        match normalized.strip_prefix("global:") {
            Some(resource) => Ok(format!("{studio_id}:{resource}")),
            None => Ok(scoped_lease_key(&studio_id, &workspace_id, &normalized)),
        }
    }
}

struct PendingAcquireGuard {
    runtime_leases: RuntimeLeaseMap,
    runtime_key: (String, String),
    generation: u64,
    lease: os_db::ResourceLease,
    retry_queue: Arc<RetryCleanupQueue>,
    active: bool,
}

impl PendingAcquireGuard {
    fn commit(mut self) -> ResourceLease {
        self.active = false;
        domain_lease(self.lease.clone(), self.generation)
    }
}

impl Drop for PendingAcquireGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        {
            let mut held = lock_state(&self.runtime_leases);
            if held
                .get(&self.runtime_key)
                .is_some_and(|cur| cur.generation == self.generation)
            {
                held.remove(&self.runtime_key);
            }
        }
        self.retry_queue
            .enqueue_runtime_only(domain_lease(self.lease.clone(), self.generation));
    }
}

mod storage;
use storage::{DbLeaseAsyncExt, claim_single_lease_sync};

#[async_trait::async_trait]
impl LeaseManager for StudioLeases {
    async fn acquire(
        &self,
        key: &str,
        holder: &str,
        studio: &str,
        ttl: i64,
    ) -> Result<ResourceLease, OsError> {
        let scoped_key = self.resolve_resource_key(key, holder, studio).await?;
        self.await_expired_active_writers(std::slice::from_ref(&scoped_key))
            .await?;
        let db = self.db().clone();
        let runtime_leases = self.runtime_leases.clone();
        let retry_queue = self.retry_queue.clone();
        let ttl = if ttl > 0 {
            ttl
        } else {
            self.sqlite.default_ttl_ms()
        };
        let key_owned = key.to_owned();
        let holder_owned = holder.to_owned();
        let studio_owned = studio.to_owned();

        let (tx, rx) = oneshot::channel::<Result<PendingAcquireGuard, OsError>>();
        #[cfg(test)]
        let acquire_hook = self.acquire_hook.clone();
        tokio::spawn(async move {
            let now = os_governance::now_ms();
            let db_for_claim = db.clone();
            let scoped_for_claim = scoped_key.clone();
            let holder_for_claim = holder_owned.clone();
            let studio_for_claim = studio_owned.clone();
            let claimed = tokio::task::spawn_blocking(move || {
                let res = claim_single_lease_sync(
                    &db_for_claim,
                    &scoped_for_claim,
                    &holder_for_claim,
                    &studio_for_claim,
                    now,
                    ttl,
                    true,
                );
                #[cfg(test)]
                if res.is_ok() {
                    let hook = lock_state(&acquire_hook).take();
                    if let Some(hook) = hook {
                        hook();
                    }
                }
                res
            })
            .await
            .map_err(|e| OsError::Internal(format!("lease acquire task failed: {e}")))
            .and_then(|res| res);

            let (lease, generation) = match claimed {
                Ok(claimed) => claimed,
                Err(err) => {
                    let _ = tx.send(Err(err));
                    return;
                }
            };

            let runtime_key = (holder_owned.clone(), key_owned.clone());
            {
                let mut held = lock_state(&runtime_leases);
                if held
                    .get(&runtime_key)
                    .is_none_or(|current| current.generation < generation)
                {
                    held.insert(
                        runtime_key.clone(),
                        TrackedLease {
                            lease: lease.clone(),
                            generation,
                        },
                    );
                }
            }

            let guard = PendingAcquireGuard {
                runtime_leases,
                runtime_key,
                generation,
                lease,
                retry_queue,
                active: true,
            };
            // Dropping `guard` when `tx.send` fails or caller drops before committing
            // rolls back both `runtime_leases` and the SQLite lease row cleanly.
            let _ = tx.send(Ok(guard));
        });

        let guard = rx
            .await
            .map_err(|_| OsError::Internal("supervised lease acquisition aborted".into()))??;
        Ok(guard.commit())
    }

    async fn renew(&self, handle: &ResourceLease, ttl: i64) -> Result<(), OsError> {
        let key = &handle.lease_key;
        let row = os_db::ResourceLease::from(handle);
        let now = os_governance::now_ms();
        let ttl = if ttl > 0 {
            ttl
        } else {
            self.sqlite.default_ttl_ms()
        };
        let expires = now.saturating_add(ttl);
        let ok = self
            .db()
            .renew_lease_with_generation_async(&row, handle.lease_generation, now, expires)
            .await?;
        if !ok {
            return Err(OsError::Conflict(format!("studio lease {key} expired")));
        }
        Ok(())
    }

    async fn release_handle(&self, handle: &ResourceLease) -> Result<(), OsError> {
        let row = os_db::ResourceLease::from(handle);
        let key = &handle.lease_key;
        let released = self
            .db()
            .release_lease_with_generation_async(row, handle.lease_generation)
            .await;
        match released {
            Ok(flag) => {
                forget_runtime_lease(&self.runtime_leases, handle);
                if flag {
                    Ok(())
                } else {
                    Err(OsError::Conflict(format!("studio lease {key} was lost")))
                }
            }
            Err(db_err) => {
                self.retry_queue.enqueue_runtime_only(handle.clone());
                Err(db_err.into())
            }
        }
    }

    async fn release_all_for_thread(&self, holder: &str) -> Result<usize, OsError> {
        let protected_keys: HashSet<String> = {
            let active = lock_state(&self.active_call_leases);
            active
                .iter()
                .filter(|((owner, _), state)| owner == holder && state.count > 0)
                .map(|((_, key), _)| key.clone())
                .collect()
        };
        let snapshot: Vec<((String, String), u64, String)> = {
            let held = lock_state(&self.runtime_leases);
            held.iter()
                .filter(|((owner, _), _)| owner == holder)
                .map(|(k, v)| (k.clone(), v.generation, v.lease.lease_key.clone()))
                .collect()
        };

        let holder_owned = holder.to_owned();
        let protected_for_db = protected_keys.clone();
        let count = self
            .db()
            .run(move |conn| {
                if protected_for_db.is_empty() {
                    let count = conn.execute(
                        "DELETE FROM resource_leases WHERE holder_thread = ?1",
                        [&holder_owned],
                    )?;
                    return Ok(count);
                }
                let mut stmt = conn.prepare(
                    "SELECT lease_key FROM resource_leases WHERE holder_thread = ?1",
                )?;
                let keys: Vec<String> = stmt
                    .query_map([&holder_owned], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                drop(stmt);
                let mut count = 0_usize;
                for key in keys {
                    if !protected_for_db.contains(&key) {
                        count += conn.execute(
                            "DELETE FROM resource_leases WHERE holder_thread = ?1 AND lease_key = ?2",
                            [&holder_owned, &key],
                        )?;
                    }
                }
                Ok(count)
            })
            .await?;

        // Retain entries that were protected or failed DB release.
        let mut held = lock_state(&self.runtime_leases);
        for (map_key, gen_id, scoped_key) in snapshot {
            if !protected_keys.contains(&scoped_key)
                && held
                    .get(&map_key)
                    .is_some_and(|cur| cur.generation == gen_id)
            {
                held.remove(&map_key);
            }
        }
        Ok(count)
    }
}

fn increment_active_call_lease(
    active: &ActiveCallLeaseMap,
    key: (String, String),
    generation: u64,
) {
    let mut map = lock_state(active);
    let entry = map.entry(key).or_insert(ActiveCallLease {
        count: 0,
        generation,
    });
    if entry.generation != generation {
        entry.count = 0;
    }
    entry.count = entry.count.saturating_add(1);
    entry.generation = generation;
}

fn decrement_active_call_lease(
    active: &ActiveCallLeaseMap,
    key: &(String, String),
    generation: u64,
) {
    let mut map = lock_state(active);
    if let Some(entry) = map.get_mut(key)
        && entry.generation == generation
    {
        if entry.count <= 1 {
            map.remove(key);
        } else {
            entry.count -= 1;
        }
    }
}

#[cfg(test)]
mod tests;
