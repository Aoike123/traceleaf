use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex as StdMutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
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
type ActiveWriterMap = Arc<StdMutex<HashMap<String, Vec<watch::Receiver<bool>>>>>;

#[cfg(test)]
type AcquireHookSlot = Arc<StdMutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

struct RetryCleanupQueue {
    db: OsDb,
    active_call_leases: ActiveCallLeaseMap,
    runtime_leases: Arc<StdMutex<HashMap<(String, String), TrackedLease>>>,
    pending: StdMutex<Vec<(os_db::ResourceLease, u64)>>,
    worker_running: AtomicBool,
    #[cfg(test)]
    inject_delete_failures: std::sync::atomic::AtomicUsize,
}

impl RetryCleanupQueue {
    fn new(
        db: OsDb,
        active_call_leases: ActiveCallLeaseMap,
        runtime_leases: Arc<StdMutex<HashMap<(String, String), TrackedLease>>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            active_call_leases,
            runtime_leases,
            pending: StdMutex::new(Vec::new()),
            worker_running: AtomicBool::new(false),
            #[cfg(test)]
            inject_delete_failures: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn enqueue(self: &Arc<Self>, lease: os_db::ResourceLease, generation: u64) {
        lock_state(&self.pending).push((lease, generation));
        self.spawn_worker_if_needed();
    }

    fn enqueue_runtime_only(self: &Arc<Self>, lease: os_db::ResourceLease, generation: u64) {
        lock_state(&self.pending).push((lease, generation));
        self.spawn_worker_if_needed();
    }

    fn spawn_worker_if_needed(self: &Arc<Self>) {
        if self
            .worker_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.worker_running.store(false, Ordering::Release);
            return;
        };
        let queue = Arc::clone(self);
        handle.spawn(async move {
            loop {
                let batch = {
                    let mut pending = lock_state(&queue.pending);
                    if pending.is_empty() {
                        queue.worker_running.store(false, Ordering::Release);
                        if lock_state(&queue.pending).is_empty() {
                            break;
                        }
                        continue;
                    }
                    std::mem::take(&mut *pending)
                };

                let mut requeue = Vec::new();
                for (lease, gen_id) in batch {
                    match queue.try_cleanup_one(&lease, gen_id).await {
                        Ok(()) => {
                            let active_key = (lease.holder_thread.clone(), lease.lease_key.clone());
                            decrement_active_call_lease(&queue.active_call_leases, &active_key);
                            let mut held = lock_state(&queue.runtime_leases);
                            if let Some((map_key, _)) = held
                                .iter()
                                .find(|((h, _), cur)| {
                                    h == &lease.holder_thread
                                        && cur.lease.lease_key == lease.lease_key
                                        && cur.generation == gen_id
                                })
                                .map(|(k, v)| (k.clone(), v.generation))
                            {
                                held.remove(&map_key);
                            }
                        }
                        Err(_) => {
                            requeue.push((lease, gen_id));
                        }
                    }
                }

                if requeue.is_empty() {
                    let empty = lock_state(&queue.pending).is_empty();
                    if empty {
                        queue.worker_running.store(false, Ordering::Release);
                        if lock_state(&queue.pending).is_empty() {
                            break;
                        }
                    }
                } else {
                    lock_state(&queue.pending).extend(requeue);
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            }
        });
    }

    async fn try_cleanup_one(
        &self,
        lease: &os_db::ResourceLease,
        generation: u64,
    ) -> Result<(), os_db::DbError> {
        #[cfg(test)]
        if self.should_fail_delete_for_test() {
            return Err(os_db::DbError::Sqlite(
                os_db::rusqlite::Error::SqliteFailure(
                    os_db::rusqlite::ffi::Error::new(os_db::rusqlite::ffi::SQLITE_BUSY),
                    Some("injected lease delete failure".into()),
                ),
            ));
        }
        let lease_owned = lease.clone();
        self.db
            .run(move |conn| {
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
            .await
    }

    #[cfg(test)]
    fn should_fail_delete_for_test(&self) -> bool {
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

pub(crate) struct StudioLeases {
    sqlite: Arc<SqliteLeaseManager>,
    studios: Arc<StudioRegistry>,
    runtime_leases: Arc<StdMutex<HashMap<(String, String), TrackedLease>>>,
    active_call_leases: ActiveCallLeaseMap,
    active_writers: ActiveWriterMap,
    retry_queue: Arc<RetryCleanupQueue>,
    #[cfg(test)]
    acquire_hook: AcquireHookSlot,
    #[cfg(test)]
    post_first_delete_hook: AcquireHookSlot,
}

fn domain_lease(lease: os_db::ResourceLease) -> ResourceLease {
    ResourceLease {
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

fn generation_to_i64(gen_id: u64) -> i64 {
    i64::try_from(gen_id).unwrap_or(i64::MAX)
}

pub(crate) fn ensure_lease_generation_schema(
    conn: &os_db::rusqlite::Connection,
) -> Result<(), os_db::DbError> {
    let has_col: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('resource_leases') WHERE name = 'lease_generation')",
        [],
        |r| r.get(0),
    )?;
    if !has_col {
        conn.execute_batch(
            "ALTER TABLE resource_leases ADD COLUMN lease_generation INTEGER NOT NULL DEFAULT 1;",
        )?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS resource_lease_seq (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            next_generation INTEGER NOT NULL
        );
        INSERT OR IGNORE INTO resource_lease_seq (id, next_generation) VALUES (1, 1);",
    )?;
    Ok(())
}

fn allocate_lease_generation_tx(
    tx: &os_db::rusqlite::Transaction<'_>,
) -> Result<u64, os_db::DbError> {
    ensure_lease_generation_schema(tx)?;
    let seq: i64 = tx.query_row(
        "SELECT next_generation FROM resource_lease_seq WHERE id = 1",
        [],
        |r| r.get(0),
    )?;
    tx.execute(
        "UPDATE resource_lease_seq SET next_generation = next_generation + 1 WHERE id = 1",
        [],
    )?;
    Ok(u64::try_from(seq.max(1)).unwrap_or(1))
}

impl StudioLeases {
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
    pub(crate) fn set_post_first_delete_hook(&self, hook: impl Fn() + Send + Sync + 'static) {
        *lock_state(&self.post_first_delete_hook) = Some(Arc::new(hook));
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

    #[cfg_attr(not(test), allow(dead_code))]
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

struct PendingAcquireGuard {
    runtime_leases: Arc<StdMutex<HashMap<(String, String), TrackedLease>>>,
    runtime_key: (String, String),
    generation: u64,
    lease: os_db::ResourceLease,
    retry_queue: Arc<RetryCleanupQueue>,
    active: bool,
}

impl PendingAcquireGuard {
    fn commit(mut self) -> ResourceLease {
        self.active = false;
        domain_lease(self.lease.clone())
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
            .enqueue_runtime_only(self.lease.clone(), self.generation);
    }
}

trait ConnLeaseExt {
    fn try_acquire_conn(
        &self,
        lease: &os_db::ResourceLease,
        generation: u64,
    ) -> Result<bool, os_db::DbError>;
}

impl ConnLeaseExt for os_db::rusqlite::Connection {
    fn try_acquire_conn(
        &self,
        lease: &os_db::ResourceLease,
        generation: u64,
    ) -> Result<bool, os_db::DbError> {
        let changed = self.execute(
            "INSERT INTO resource_leases
                (lease_key, holder_thread, studio_id, acquired_at_ms, heartbeat_at_ms, expires_at_ms, lease_generation)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(lease_key) DO UPDATE SET
                holder_thread = excluded.holder_thread,
                studio_id = excluded.studio_id,
                acquired_at_ms = excluded.acquired_at_ms,
                heartbeat_at_ms = excluded.heartbeat_at_ms,
                expires_at_ms = excluded.expires_at_ms,
                lease_generation = excluded.lease_generation
             WHERE resource_leases.expires_at_ms <= excluded.acquired_at_ms",
            os_db::rusqlite::params![
                lease.lease_key,
                lease.holder_thread,
                lease.studio_id,
                lease.acquired_at_ms,
                lease.heartbeat_at_ms,
                lease.expires_at_ms,
                generation_to_i64(generation),
            ],
        )?;
        Ok(changed == 1)
    }
}

fn claim_single_lease_sync(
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
        let generation = allocate_lease_generation_tx(tx)?;
        if tx.try_acquire_conn(&attempt, generation)? {
            Ok(Ok((attempt, generation)))
        } else {
            Ok(Err(OsError::Conflict(format!(
                "LEASE_CONFLICT: resource `{scoped_owned}` is locked by another thread"
            ))))
        }
    })?
}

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
                held.insert(
                    runtime_key.clone(),
                    TrackedLease {
                        lease: lease.clone(),
                        generation,
                    },
                );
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

    async fn heartbeat(&self, key: &str, holder: &str, ttl: i64) -> Result<(), OsError> {
        let tracked = {
            let held = lock_state(&self.runtime_leases);
            held.get(&(holder.into(), key.into()))
                .cloned()
                .ok_or_else(|| OsError::NotFound(key.into()))?
        };
        let now = os_governance::now_ms();
        let ttl = if ttl > 0 {
            ttl
        } else {
            self.sqlite.default_ttl_ms()
        };
        let expires = now.saturating_add(ttl);
        let ok = self
            .db()
            .renew_lease_with_generation_async(&tracked.lease, tracked.generation, now, expires)
            .await?;
        if !ok {
            return Err(OsError::Conflict(format!("studio lease {key} expired")));
        }
        let still_current = lock_state(&self.runtime_leases)
            .get(&(holder.into(), key.into()))
            .is_some_and(|cur| cur.generation == tracked.generation);
        if !still_current {
            return Err(OsError::Conflict(format!(
                "studio lease {key} generation superseded"
            )));
        }
        Ok(())
    }

    async fn release(&self, key: &str, holder: &str) -> Result<(), OsError> {
        let tracked = {
            let held = lock_state(&self.runtime_leases);
            held.get(&(holder.into(), key.into()))
                .cloned()
                .ok_or_else(|| OsError::NotFound(key.into()))?
        };
        let released = self
            .db()
            .release_lease_with_generation_async(tracked.lease.clone(), tracked.generation)
            .await;
        match released {
            Ok(flag) => {
                {
                    let mut held = lock_state(&self.runtime_leases);
                    if held
                        .get(&(holder.into(), key.into()))
                        .is_some_and(|cur| cur.generation == tracked.generation)
                    {
                        held.remove(&(holder.into(), key.into()));
                    }
                }
                if flag {
                    Ok(())
                } else {
                    Err(OsError::Conflict(format!("studio lease {key} was lost")))
                }
            }
            Err(db_err) => {
                self.retry_queue
                    .enqueue_runtime_only(tracked.lease, tracked.generation);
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

#[async_trait::async_trait]
trait DbLeaseAsyncExt {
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
            let changed = conn.execute(
                "UPDATE resource_leases SET heartbeat_at_ms=?5, expires_at_ms=?6
                 WHERE lease_key=?1 AND holder_thread=?2 AND acquired_at_ms=?3 AND lease_generation=?4
                   AND heartbeat_at_ms<=?5 AND expires_at_ms>?5 AND ?6>?5 AND ?6>=expires_at_ms",
                os_db::rusqlite::params![
                    lease.lease_key,
                    lease.holder_thread,
                    lease.acquired_at_ms,
                    generation_to_i64(generation),
                    now_ms,
                    expires_at_ms,
                ],
            )?;
            Ok(changed == 1)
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
    entry.count = entry.count.saturating_add(1);
    entry.generation = generation;
}

fn decrement_active_call_lease(active: &ActiveCallLeaseMap, key: &(String, String)) {
    let mut map = lock_state(active);
    if let Some(entry) = map.get_mut(key) {
        if entry.count <= 1 {
            map.remove(key);
        } else {
            entry.count -= 1;
        }
    }
}

struct HeldWrites {
    db: OsDb,
    leases: Vec<(os_db::ResourceLease, u64)>,
    active_call_leases: ActiveCallLeaseMap,
    retry_queue: Arc<RetryCleanupQueue>,
    heartbeat: Option<tokio::task::JoinHandle<()>>,
    #[cfg(test)]
    post_first_delete_hook: AcquireHookSlot,
}

impl HeldWrites {
    async fn release_async(&mut self) -> Result<(), AppError> {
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
                    decrement_active_call_lease(&self.active_call_leases, &active_key);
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
                    decrement_active_call_lease(&self.active_call_leases, &active_key);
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
                Ok(_) => decrement_active_call_lease(&self.active_call_leases, &active_key),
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
                        let generation = allocate_lease_generation_tx(tx)?;
                        let lease = os_db::ResourceLease {
                            lease_key: scoped_key.clone(),
                            holder_thread: holder_for_tx.clone(),
                            studio_id: studio_for_tx.clone(),
                            acquired_at_ms: now,
                            heartbeat_at_ms: now,
                            expires_at_ms: now.saturating_add(ttl),
                        };
                        if !tx.try_acquire_conn(&lease, generation)? {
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

#[cfg(test)]
mod tests;
