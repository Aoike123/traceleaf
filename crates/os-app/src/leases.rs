use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex as StdMutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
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

#[cfg(test)]
type AcquireHookSlot = Arc<StdMutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

pub(crate) struct StudioLeases {
    sqlite: Arc<SqliteLeaseManager>,
    studios: Arc<StudioRegistry>,
    runtime_leases: Arc<StdMutex<HashMap<(String, String), TrackedLease>>>,
    active_call_leases: ActiveCallLeaseMap,
    next_generation: Arc<AtomicU64>,
    #[cfg(test)]
    acquire_hook: AcquireHookSlot,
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
///
/// Entries are plain `(thread_id, lease_key)` tracking maps; recovering the
/// guard ensures `Drop` and concurrent `release_all_for_thread` remain
/// panic-free even after an unrelated panic.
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

impl StudioLeases {
    pub(crate) fn new(sqlite: Arc<SqliteLeaseManager>, studios: Arc<StudioRegistry>) -> Self {
        Self {
            sqlite,
            studios,
            runtime_leases: Arc::new(StdMutex::new(HashMap::new())),
            active_call_leases: Arc::new(StdMutex::new(HashMap::new())),
            next_generation: Arc::new(AtomicU64::new(1)),
            #[cfg(test)]
            acquire_hook: Arc::new(StdMutex::new(None)),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_acquire_hook(&self, hook: impl Fn() + Send + Sync + 'static) {
        *lock_state(&self.acquire_hook) = Some(Arc::new(hook));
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

trait ConnLeaseExt {
    fn try_acquire_conn(&self, lease: &os_db::ResourceLease) -> Result<bool, os_db::DbError>;
}

impl ConnLeaseExt for os_db::rusqlite::Connection {
    fn try_acquire_conn(&self, lease: &os_db::ResourceLease) -> Result<bool, os_db::DbError> {
        let changed = self.execute(
            "INSERT INTO resource_leases
                (lease_key, holder_thread, studio_id, acquired_at_ms, heartbeat_at_ms, expires_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(lease_key) DO UPDATE SET
                holder_thread = excluded.holder_thread,
                studio_id = excluded.studio_id,
                acquired_at_ms = excluded.acquired_at_ms,
                heartbeat_at_ms = excluded.heartbeat_at_ms,
                expires_at_ms = excluded.expires_at_ms
             WHERE resource_leases.expires_at_ms <= excluded.acquired_at_ms",
            os_db::rusqlite::params![
                lease.lease_key,
                lease.holder_thread,
                lease.studio_id,
                lease.acquired_at_ms,
                lease.heartbeat_at_ms,
                lease.expires_at_ms,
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
) -> Result<os_db::ResourceLease, OsError> {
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
    let attempt = lease.clone();
    db.write_transaction(move |tx| {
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
        if tx.try_acquire_conn(&attempt)? {
            Ok(Ok(attempt))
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
        let db = self.db().clone();
        let runtime_leases = self.runtime_leases.clone();
        let next_generation = self.next_generation.clone();
        let ttl = if ttl > 0 {
            ttl
        } else {
            self.sqlite.default_ttl_ms()
        };
        let key_owned = key.to_owned();
        let holder_owned = holder.to_owned();
        let studio_owned = studio.to_owned();

        let (tx, rx) = oneshot::channel();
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

            let lease = match claimed {
                Ok(lease) => lease,
                Err(err) => {
                    let _ = tx.send(Err(err));
                    return;
                }
            };

            let generation = next_generation.fetch_add(1, Ordering::AcqRel);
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

            if tx.send(Ok(domain_lease(lease.clone()))).is_err() {
                // Caller cancelled before receiving the lease: roll back runtime & DB atomically.
                {
                    let mut held = lock_state(&runtime_leases);
                    if held
                        .get(&runtime_key)
                        .is_some_and(|cur| cur.generation == generation)
                    {
                        held.remove(&runtime_key);
                    }
                }
                let _ = tokio::task::spawn_blocking(move || db.release_lease(&lease)).await;
            }
        });

        rx.await
            .map_err(|_| OsError::Internal("supervised lease acquisition aborted".into()))?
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
            .renew_lease_async(&tracked.lease, now, expires)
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
        let released = self.db().release_lease_async(tracked.lease).await?;
        {
            let mut held = lock_state(&self.runtime_leases);
            if held
                .get(&(holder.into(), key.into()))
                .is_some_and(|cur| cur.generation == tracked.generation)
            {
                held.remove(&(holder.into(), key.into()));
            }
        }
        if released {
            Ok(())
        } else {
            Err(OsError::Conflict(format!("studio lease {key} was lost")))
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

        // Retain entries that were protected or failed DB release (never drop before DB confirmation).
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
    async fn renew_lease_async(
        &self,
        lease: &os_db::ResourceLease,
        now_ms: i64,
        expires_at_ms: i64,
    ) -> Result<bool, os_db::DbError>;
    async fn release_lease_async(
        &self,
        lease: os_db::ResourceLease,
    ) -> Result<bool, os_db::DbError>;
}

#[async_trait::async_trait]
impl DbLeaseAsyncExt for OsDb {
    async fn renew_lease_async(
        &self,
        lease: &os_db::ResourceLease,
        now_ms: i64,
        expires_at_ms: i64,
    ) -> Result<bool, os_db::DbError> {
        let lease = lease.clone();
        self.run(move |conn| {
            let changed = conn.execute(
                "UPDATE resource_leases SET heartbeat_at_ms=?4, expires_at_ms=?5
                 WHERE lease_key=?1 AND holder_thread=?2 AND acquired_at_ms=?3
                   AND heartbeat_at_ms<=?4 AND expires_at_ms>?4 AND ?5>?4 AND ?5>=expires_at_ms",
                os_db::rusqlite::params![
                    lease.lease_key,
                    lease.holder_thread,
                    lease.acquired_at_ms,
                    now_ms,
                    expires_at_ms,
                ],
            )?;
            Ok(changed == 1)
        })
        .await
    }

    async fn release_lease_async(
        &self,
        lease: os_db::ResourceLease,
    ) -> Result<bool, os_db::DbError> {
        self.run(move |conn| {
            let changed = conn.execute(
                "DELETE FROM resource_leases
                 WHERE lease_key=?1 AND holder_thread=?2 AND acquired_at_ms=?3",
                os_db::rusqlite::params![
                    lease.lease_key,
                    lease.holder_thread,
                    lease.acquired_at_ms,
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
    heartbeat: Option<tokio::task::JoinHandle<()>>,
}

impl HeldWrites {
    async fn release_async(&mut self) -> Result<(), AppError> {
        if let Some(task) = self.heartbeat.take() {
            task.abort();
            let _ = task.await;
        }
        let mut failure = None;
        while let Some((lease, _gen)) = self.leases.last().cloned() {
            let active_key = (lease.holder_thread.clone(), lease.lease_key.clone());
            let key = lease.lease_key.clone();
            let res = self.db.release_lease_async(lease).await;
            // Pop and decrement only after awaiting DB release so mid-batch cancellation leaves
            // remaining leases in `self.leases` for `Drop` cleanup.
            let _ = self.leases.pop();
            decrement_active_call_lease(&self.active_call_leases, &active_key);
            match res {
                Ok(true) => {}
                Ok(false) => {
                    failure = Some(AppError::Conflict(format!("studio lease {key} was lost")));
                }
                Err(e) => failure = Some(e.into()),
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

struct LeaseCleanupBatch {
    db: OsDb,
    remaining: Vec<(os_db::ResourceLease, u64)>,
    active_call_leases: ActiveCallLeaseMap,
}

impl LeaseCleanupBatch {
    fn release_sync(&mut self) {
        for (lease, _gen) in self.remaining.drain(..) {
            let active_key = (lease.holder_thread.clone(), lease.lease_key.clone());
            let _ = self.db.release_lease(&lease);
            decrement_active_call_lease(&self.active_call_leases, &active_key);
        }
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
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            // If the runtime rejects or drops the blocking task during shutdown, `LeaseCleanupBatch::drop`
            // still runs `release_sync()` so DB rows and `active_call_leases` are never leaked.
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

        let ttl = self.sqlite.default_ttl_ms();
        let db = self.db().clone();
        let active_call_leases = self.active_call_leases.clone();
        let next_generation = self.next_generation.clone();
        let holder = ctx.thread_id.clone();
        let studio_id = ctx.studio_id.clone();

        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let mut held = HeldWrites {
                db: db.clone(),
                leases: Vec::new(),
                active_call_leases: active_call_leases.clone(),
                heartbeat: None,
            };

            let keys_for_tx: Vec<(String, u64)> = keys
                .iter()
                .map(|key| {
                    let generation = next_generation.fetch_add(1, Ordering::AcqRel);
                    (key.clone(), generation)
                })
                .collect();

            let db_for_tx = db.clone();
            let holder_for_tx = holder.clone();
            let studio_for_tx = studio_id.clone();
            let now = os_governance::now_ms();
            let claimed = tokio::task::spawn_blocking(move || {
                db_for_tx.write_transaction(move |tx| {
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

                    let mut acquired = Vec::with_capacity(keys_for_tx.len());
                    for (scoped_key, generation) in keys_for_tx {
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
                        let lease = os_db::ResourceLease {
                            lease_key: scoped_key.clone(),
                            holder_thread: holder_for_tx.clone(),
                            studio_id: studio_for_tx.clone(),
                            acquired_at_ms: now,
                            heartbeat_at_ms: now,
                            expires_at_ms: now.saturating_add(ttl),
                        };
                        if !tx.try_acquire_conn(&lease)? {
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
                    // Publish `active_call_leases` only after the SQLite transaction commits.
                    for (lease, generation) in &acquired {
                        let active_key = (lease.holder_thread.clone(), lease.lease_key.clone());
                        increment_active_call_lease(&active_call_leases, active_key, *generation);
                    }
                    held.leases = acquired;
                    if let Err(returned_held) = tx.send(Ok(held)) {
                        // Caller dropped before receiving HeldWrites; drop immediately to release DB & active map.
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
                    match db.renew_lease_async(lease, now, expires).await {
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

        // Bind `HeldWrites` and its heartbeat directly to the executing writer task so outer caller
        // timeout/drop never releases resource leases prematurely while `call_tool` is running.
        let ctx_owned = ctx.clone();
        let (done_tx, done_rx) = oneshot::channel();
        tokio::spawn(async move {
            let call_id = call.call_id.clone();
            let wait_lost = async move {
                let _ = lost_lease_rx.wait_for(|lost| *lost).await;
            };
            let call_result = tokio::select! {
                biased;
                () = wait_lost => {
                    let _ = studio.cancel_tool(&ctx_owned, &call_id).await;
                    Err(StudioError::LeaseConflict(
                        lock_state(&heartbeat_lost)
                            .clone()
                            .unwrap_or_else(|| "studio lease expired".into()),
                    ))
                }
                res = studio.call_tool(&ctx_owned, call) => res,
            };
            let release_result = held.release_async().await;
            let outcome = if let Some(reason) = lock_state(&heartbeat_lost).take() {
                Err(AppError::Conflict(reason))
            } else {
                match release_result {
                    Ok(()) => call_result.map_err(AppError::from),
                    Err(release_err) => Err(release_err),
                }
            };
            let _ = done_tx.send(outcome);
        });

        done_rx
            .await
            .map_err(|_| AppError::Runtime("supervised write execution task aborted".into()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use os_core::time::now_ms;
    use os_db::OsDb;
    use os_studio_sdk::{
        ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioManifest, ToolDef,
        WorkspaceHandle,
    };
    use serde_json::{Value, json};

    struct OkWriteStudio;

    #[async_trait]
    impl StudioPlugin for OkWriteStudio {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: "block".into(),
                label: "Block".into(),
                icon: "code".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![])
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec!["protected:poison".into()]
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            Ok(ToolResult {
                ok: true,
                content: vec![],
                wrote_targets: vec!["protected:poison".into()],
                workspace_released: false,
            })
        }
        async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            unreachable!()
        }
        async fn verify_edits(
            &self,
            _: &StudioSessionCtx,
            _: &[String],
        ) -> Result<Vec<String>, StudioError> {
            Ok(vec![])
        }
        async fn prepare_workspace(
            &self,
            _: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            unreachable!()
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn poisoned_active_call_leases_mutex_remains_panic_free() {
        let db = OsDb::open_in_memory().unwrap();
        let now = now_ms();
        let dir = std::env::temp_dir().join(format!(
            "meridian-lease-poison-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_p', 'block', ?1, 'p', ?2, ?2)",
                [dir.to_string_lossy().as_ref(), &now.to_string()],
            )?;
            conn.execute(
                "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                 VALUES ('thr_p', 'ws_p', 'block', 'editor', 't', '{}', 'idle', ?1, ?1)",
                [&now.to_string()],
            )?;
            Ok(())
        })
        .unwrap();

        let plugin = Arc::new(OkWriteStudio);
        let mut registry = StudioRegistry::new();
        registry.register(plugin.clone());
        let leases = Arc::new(StudioLeases::new(
            Arc::new(SqliteLeaseManager::new(db.clone())),
            Arc::new(registry),
        ));

        // Poison `active_call_leases` via a panicking thread while holding the guard.
        let poison_target = leases.active_call_leases.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poison_target.lock().unwrap();
            panic!("intentional mutex poison");
        })
        .join();
        assert!(leases.active_call_leases.is_poisoned());

        // Dropping a HeldWrites guard and calling release_all_for_thread and call_write
        // must remain panic-free after poisoning.
        let mut held = HeldWrites {
            db: db.clone(),
            leases: vec![(
                os_db::ResourceLease {
                    lease_key: "block:ws_p:held".into(),
                    holder_thread: "thr_p".into(),
                    studio_id: "block".into(),
                    acquired_at_ms: now,
                    heartbeat_at_ms: now,
                    expires_at_ms: now + 30_000,
                },
                1,
            )],
            active_call_leases: leases.active_call_leases.clone(),
            heartbeat: None,
        };
        increment_active_call_lease(
            &leases.active_call_leases,
            ("thr_p".into(), "block:ws_p:held".into()),
            1,
        );
        drop(held.leases.pop());
        drop(held);

        let removed = leases.release_all_for_thread("thr_p").await.unwrap();
        assert_eq!(removed, 0);

        let res = leases
            .call_write(
                plugin.clone(),
                &StudioSessionCtx {
                    studio_id: "block".into(),
                    workspace_id: "ws_p".into(),
                    root_path: dir.clone(),
                    thread_id: "thr_p".into(),
                    role_id: "editor".into(),
                    focus_json: None,
                },
                ToolCall {
                    call_id: "c1".into(),
                    name: "write".into(),
                    arguments: json!({}),
                },
            )
            .await
            .unwrap();
        assert!(res.ok);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cancelled_acquire_rolls_back_without_leaking_db_or_runtime_leases() {
        let db = OsDb::open_in_memory().unwrap();
        let now = now_ms();
        let dir = std::env::temp_dir().join(format!(
            "meridian-lease-cancel-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_c', 'block', ?1, 'c', ?2, ?2)",
                [dir.to_string_lossy().as_ref(), &now.to_string()],
            )?;
            conn.execute(
                "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                 VALUES ('thr_c', 'ws_c', 'block', 'editor', 't', '{}', 'idle', ?1, ?1)",
                [&now.to_string()],
            )?;
            Ok(())
        })
        .unwrap();

        let mut registry = StudioRegistry::new();
        registry.register(Arc::new(OkWriteStudio));
        let leases = Arc::new(StudioLeases::new(
            Arc::new(SqliteLeaseManager::new(db.clone())),
            Arc::new(registry),
        ));

        let (entered_tx, entered_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let entered_tx = StdMutex::new(Some(entered_tx));
        let release_rx = StdMutex::new(Some(release_rx));
        leases.set_acquire_hook(move || {
            if let Some(tx) = lock_state(&entered_tx).take() {
                let _ = tx.send(());
            }
            if let Some(rx) = lock_state(&release_rx).take() {
                let _ = rx.blocking_recv();
            }
        });

        // Poll acquire() through resolve_resource_key and claim_single_lease_sync until it hits the
        // blocking hook, then cancel the caller future mid-flight before releasing the hook.
        let leases_bg = leases.clone();
        tokio::select! {
            _ = entered_rx => {}
            res = leases_bg.acquire("k1", "thr_c", "block", 30_000) => {
                panic!("acquire should remain blocked at in-flight hook until cancelled, got: {res:?}");
            }
        }

        let mid_flight_db_count: i64 = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_c'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(
            mid_flight_db_count, 1,
            "lease must be committed in SQLite before caller cancellation triggers rollback"
        );
        let _ = release_tx.send(());

        // Wait until background rollback runs and confirm zero leaked leases remain in DB or memory.
        for _ in 0..50 {
            let db_count: i64 = db
                .with_conn(|conn| {
                    Ok(conn.query_row(
                        "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_c'",
                        [],
                        |r| r.get(0),
                    )?)
                })
                .unwrap();
            let runtime_empty = lock_state(&leases.runtime_leases).is_empty();
            if db_count == 0 && runtime_empty {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let db_count: i64 = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_c'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(db_count, 0);
        assert!(lock_state(&leases.runtime_leases).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn release_all_for_thread_retains_active_call_and_stale_entries() {
        let db = OsDb::open_in_memory().unwrap();
        let now = now_ms();
        let dir = std::env::temp_dir().join(format!(
            "meridian-lease-retain-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_r', 'block', ?1, 'r', ?2, ?2)",
                [dir.to_string_lossy().as_ref(), &now.to_string()],
            )?;
            conn.execute(
                "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                 VALUES ('thr_r', 'ws_r', 'block', 'editor', 't', '{}', 'idle', ?1, ?1)",
                [&now.to_string()],
            )?;
            Ok(())
        })
        .unwrap();

        let mut registry = StudioRegistry::new();
        registry.register(Arc::new(OkWriteStudio));
        let leases = Arc::new(StudioLeases::new(
            Arc::new(SqliteLeaseManager::new(db.clone())),
            Arc::new(registry),
        ));
        let busy_lease = leases
            .acquire("busy", "thr_r", "block", 30_000)
            .await
            .unwrap();
        let _idle_lease = leases
            .acquire("idle", "thr_r", "block", 30_000)
            .await
            .unwrap();
        let busy_gen = leases.active_generation("thr_r", "busy").unwrap();

        // Mark `busy` as actively held by a write tool call, and check stale generation check.
        increment_active_call_lease(
            &leases.active_call_leases,
            ("thr_r".into(), busy_lease.lease_key.clone()),
            busy_gen,
        );
        assert!(
            leases
                .verify_active_generations(
                    "thr_r",
                    &[(busy_lease.lease_key.clone(), busy_gen + 99)]
                )
                .is_err(),
            "stale generation must be rejected"
        );
        leases
            .verify_active_generations("thr_r", &[(busy_lease.lease_key.clone(), busy_gen)])
            .unwrap();

        let removed = leases.release_all_for_thread("thr_r").await.unwrap();
        assert_eq!(
            removed, 1,
            "only unprotected `idle` lease should be removed"
        );
        assert_eq!(leases.active_generation("thr_r", "busy"), Some(busy_gen));
        assert_eq!(leases.active_generation("thr_r", "idle"), None);

        let remaining_keys: Vec<String> = db
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT lease_key FROM resource_leases WHERE holder_thread = 'thr_r'",
                )?;
                let rows = stmt
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap();
        assert_eq!(remaining_keys, vec![busy_lease.lease_key.clone()]);

        decrement_active_call_lease(
            &leases.active_call_leases,
            &("thr_r".into(), busy_lease.lease_key.clone()),
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn heartbeat_renewal_failure_cancels_active_write_tool() {
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
        use tokio::sync::Notify;

        struct BlockingCancelStudio {
            started: Arc<Notify>,
            cancelled: Arc<AtomicBool>,
            cancel_notify: Arc<Notify>,
        }

        #[async_trait]
        impl StudioPlugin for BlockingCancelStudio {
            fn manifest(&self) -> StudioManifest {
                StudioManifest {
                    id: "block".into(),
                    label: "Block".into(),
                    icon: "code".into(),
                    concurrency_mode: ConcurrencyMode::ResourceLease,
                    cost_unit_label: None,
                }
            }
            async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
                Ok(vec![])
            }
            fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
                vec!["hb:key".into()]
            }
            async fn call_tool(
                &self,
                _: &StudioSessionCtx,
                _: ToolCall,
            ) -> Result<ToolResult, StudioError> {
                self.started.notify_waiters();
                self.cancel_notify.notified().await;
                Ok(ToolResult {
                    ok: false,
                    content: vec![],
                    wrote_targets: vec![],
                    workspace_released: false,
                })
            }
            async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
                self.cancelled.store(true, AtomicOrdering::SeqCst);
                self.cancel_notify.notify_waiters();
                Ok(())
            }
            async fn render_context(
                &self,
                _: &StudioSessionCtx,
            ) -> Result<StudioContextBlock, StudioError> {
                unreachable!()
            }
            async fn verify_edits(
                &self,
                _: &StudioSessionCtx,
                _: &[String],
            ) -> Result<Vec<String>, StudioError> {
                Ok(vec![])
            }
            async fn prepare_workspace(
                &self,
                _: PrepareWorkspaceReq,
            ) -> Result<WorkspaceHandle, StudioError> {
                unreachable!()
            }
            async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
                Ok(())
            }
        }

        let db = OsDb::open_in_memory().unwrap();
        let now = now_ms();
        let dir = std::env::temp_dir().join(format!(
            "meridian-lease-hb-fail-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_hb', 'block', ?1, 'hb', ?2, ?2)",
                [dir.to_string_lossy().as_ref(), &now.to_string()],
            )?;
            conn.execute(
                "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                 VALUES ('thr_hb', 'ws_hb', 'block', 'editor', 't', '{}', 'idle', ?1, ?1)",
                [&now.to_string()],
            )?;
            Ok(())
        })
        .unwrap();

        let started = Arc::new(Notify::new());
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(Notify::new());
        let plugin = Arc::new(BlockingCancelStudio {
            started: started.clone(),
            cancelled: cancelled.clone(),
            cancel_notify,
        });
        let mut registry = StudioRegistry::new();
        registry.register(plugin.clone());

        let sqlite = Arc::new(SqliteLeaseManager::new(db.clone()));
        let hb_wait_ms =
            u64::try_from(sqlite.default_heartbeat_interval_ms().max(1)).unwrap() + 100;
        let leases = Arc::new(StudioLeases::new(sqlite, Arc::new(registry)));

        let leases_task = leases.clone();
        let plugin_task = plugin.clone();
        let dir_task = dir.clone();
        let handle = tokio::spawn(async move {
            leases_task
                .call_write(
                    plugin_task,
                    &StudioSessionCtx {
                        studio_id: "block".into(),
                        workspace_id: "ws_hb".into(),
                        root_path: dir_task,
                        thread_id: "thr_hb".into(),
                        role_id: "editor".into(),
                        focus_json: None,
                    },
                    ToolCall {
                        call_id: "c_hb".into(),
                        name: "write".into(),
                        arguments: json!({}),
                    },
                )
                .await
        });

        started.notified().await;
        // Delete the lease row out from under the running write so heartbeat renewal fails.
        db.write_async(|tx| {
            tx.execute(
                "DELETE FROM resource_leases WHERE holder_thread = 'thr_hb'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        tokio::time::pause();
        tokio::time::advance(Duration::from_millis(hb_wait_ms)).await;
        tokio::time::resume();

        let err = handle.await.unwrap().unwrap_err();
        assert!(
            matches!(err, AppError::Conflict(_)),
            "expected Conflict when lease heartbeat lost, got: {err:?}"
        );
        assert!(
            cancelled.load(AtomicOrdering::SeqCst),
            "lost lease must invoke studio.cancel_tool to fence active writer"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn batch_lease_acquire_conflict_rolls_back_earlier_keys_and_active_map() {
        struct MultiKeyStudio;

        #[async_trait]
        impl StudioPlugin for MultiKeyStudio {
            fn manifest(&self) -> StudioManifest {
                StudioManifest {
                    id: "block".into(),
                    label: "Block".into(),
                    icon: "code".into(),
                    concurrency_mode: ConcurrencyMode::ResourceLease,
                    cost_unit_label: None,
                }
            }
            async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
                Ok(vec![])
            }
            fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
                vec!["key_a".into(), "key_b".into()]
            }
            async fn call_tool(
                &self,
                _: &StudioSessionCtx,
                _: ToolCall,
            ) -> Result<ToolResult, StudioError> {
                unreachable!("conflict must fail before invoking tool")
            }
            async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
                Ok(())
            }
            async fn render_context(
                &self,
                _: &StudioSessionCtx,
            ) -> Result<StudioContextBlock, StudioError> {
                unreachable!()
            }
            async fn verify_edits(
                &self,
                _: &StudioSessionCtx,
                _: &[String],
            ) -> Result<Vec<String>, StudioError> {
                Ok(vec![])
            }
            async fn prepare_workspace(
                &self,
                _: PrepareWorkspaceReq,
            ) -> Result<WorkspaceHandle, StudioError> {
                unreachable!()
            }
            async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
                Ok(())
            }
        }

        let db = OsDb::open_in_memory().unwrap();
        let now = now_ms();
        let dir = std::env::temp_dir().join(format!(
            "meridian-lease-batch-rb-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_rb', 'block', ?1, 'rb', ?2, ?2)",
                [dir.to_string_lossy().as_ref(), &now.to_string()],
            )?;
            conn.execute(
                "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                 VALUES ('thr_1', 'ws_rb', 'block', 'editor', 't1', '{}', 'idle', ?1, ?1),
                        ('thr_2', 'ws_rb', 'block', 'editor', 't2', '{}', 'idle', ?1, ?1)",
                [&now.to_string()],
            )?;
            Ok(())
        })
        .unwrap();

        let plugin = Arc::new(MultiKeyStudio);
        let mut registry = StudioRegistry::new();
        registry.register(plugin.clone());
        let leases = Arc::new(StudioLeases::new(
            Arc::new(SqliteLeaseManager::new(db.clone())),
            Arc::new(registry),
        ));

        // Pre-lock key_b for thr_2.
        let _pre = leases
            .acquire("key_b", "thr_2", "block", 30_000)
            .await
            .unwrap();

        let err = leases
            .call_write(
                plugin,
                &StudioSessionCtx {
                    studio_id: "block".into(),
                    workspace_id: "ws_rb".into(),
                    root_path: dir.clone(),
                    thread_id: "thr_1".into(),
                    role_id: "editor".into(),
                    focus_json: None,
                },
                ToolCall {
                    call_id: "c_rb".into(),
                    name: "write".into(),
                    arguments: json!({}),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::Conflict(_)), "got {err:?}");

        let thr1_db_rows: i64 = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_1'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(thr1_db_rows, 0, "key_a must roll back when key_b conflicts");
        assert!(
            lock_state(&leases.active_call_leases()).is_empty(),
            "active_call_leases must remain empty after transaction rollback"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn held_writes_release_async_cancelled_mid_batch_cleans_remaining_leases() {
        let db = OsDb::open_in_memory().unwrap();
        let now = now_ms();
        let dir = std::env::temp_dir().join(format!(
            "meridian-held-cancel-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_hc', 'block', ?1, 'hc', ?2, ?2)",
                [dir.to_string_lossy().as_ref(), &now.to_string()],
            )?;
            conn.execute(
                "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                 VALUES ('thr_hc', 'ws_hc', 'block', 'editor', 't', '{}', 'idle', ?1, ?1)",
                [&now.to_string()],
            )?;
            Ok(())
        })
        .unwrap();

        let leases = StudioLeases::new(
            Arc::new(SqliteLeaseManager::new(db.clone())),
            Arc::new(StudioRegistry::new()),
        );
        let l1 = os_db::ResourceLease {
            lease_key: "block:ws_hc:k1".into(),
            holder_thread: "thr_hc".into(),
            studio_id: "block".into(),
            acquired_at_ms: now,
            heartbeat_at_ms: now,
            expires_at_ms: now + 30_000,
        };
        let l2 = os_db::ResourceLease {
            lease_key: "block:ws_hc:k2".into(),
            holder_thread: "thr_hc".into(),
            studio_id: "block".into(),
            acquired_at_ms: now,
            heartbeat_at_ms: now,
            expires_at_ms: now + 30_000,
        };
        assert!(db.try_acquire_lease(&l1).unwrap());
        assert!(db.try_acquire_lease(&l2).unwrap());
        increment_active_call_lease(
            &leases.active_call_leases,
            ("thr_hc".into(), l1.lease_key.clone()),
            1,
        );
        increment_active_call_lease(
            &leases.active_call_leases,
            ("thr_hc".into(), l2.lease_key.clone()),
            2,
        );

        let mut held = HeldWrites {
            db: db.clone(),
            leases: vec![(l1, 1), (l2, 2)],
            active_call_leases: leases.active_call_leases.clone(),
            heartbeat: None,
        };

        // Block OsDb connection mutex from a worker thread so release_async pauses mid-batch.
        let entered = Arc::new(std::sync::Barrier::new(2));
        let release_lock = Arc::new(std::sync::Barrier::new(2));
        let entered_w = entered.clone();
        let release_w = release_lock.clone();
        let db_w = db.clone();
        let lock_thread = std::thread::spawn(move || {
            db_w.with_conn(|_conn| {
                entered_w.wait();
                release_w.wait();
                Ok(())
            })
            .unwrap();
        });
        entered.wait();

        tokio::select! {
            biased;
            () = tokio::time::sleep(Duration::from_millis(20)) => {}
            _ = held.release_async() => {
                panic!("release_async should be blocked on DB mutex until cancelled");
            }
        }
        // Cancel mid-batch by dropping `held`, then release the SQLite mutex barrier.
        drop(held);
        release_lock.wait();
        lock_thread.join().unwrap();

        for _ in 0..50 {
            let db_count: i64 = db
                .with_conn(|conn| {
                    Ok(conn.query_row(
                        "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_hc'",
                        [],
                        |r| r.get(0),
                    )?)
                })
                .unwrap();
            if db_count == 0 && lock_state(&leases.active_call_leases()).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let db_count: i64 = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_hc'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(db_count, 0);
        assert!(lock_state(&leases.active_call_leases()).is_empty());

        // Verify Drop outside any Tokio runtime also cleans up synchronously without leaking.
        let l3 = os_db::ResourceLease {
            lease_key: "block:ws_hc:k3".into(),
            holder_thread: "thr_hc".into(),
            studio_id: "block".into(),
            acquired_at_ms: now,
            heartbeat_at_ms: now,
            expires_at_ms: now + 30_000,
        };
        assert!(db.try_acquire_lease(&l3).unwrap());
        increment_active_call_lease(
            &leases.active_call_leases,
            ("thr_hc".into(), l3.lease_key.clone()),
            3,
        );
        let held_no_rt = HeldWrites {
            db: db.clone(),
            leases: vec![(l3, 3)],
            active_call_leases: leases.active_call_leases.clone(),
            heartbeat: None,
        };
        std::thread::spawn(move || drop(held_no_rt)).join().unwrap();
        let db_count_after_sync_drop: i64 = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM resource_leases WHERE holder_thread = 'thr_hc'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(db_count_after_sync_drop, 0);
        assert!(lock_state(&leases.active_call_leases()).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn call_write_timeout_keeps_writer_lease_held_until_barrier_exits() {
        use tokio::sync::Notify;

        struct BarrierStudio {
            started: Arc<Notify>,
            release: Arc<Notify>,
        }

        #[async_trait]
        impl StudioPlugin for BarrierStudio {
            fn manifest(&self) -> StudioManifest {
                StudioManifest {
                    id: "block".into(),
                    label: "Block".into(),
                    icon: "code".into(),
                    concurrency_mode: ConcurrencyMode::ResourceLease,
                    cost_unit_label: None,
                }
            }
            async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
                Ok(vec![])
            }
            fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
                vec!["shared:doc".into()]
            }
            async fn call_tool(
                &self,
                _: &StudioSessionCtx,
                call: ToolCall,
            ) -> Result<ToolResult, StudioError> {
                if call.call_id == "writer_1" {
                    self.started.notify_waiters();
                    self.release.notified().await;
                }
                Ok(ToolResult {
                    ok: true,
                    content: vec![],
                    wrote_targets: vec!["shared:doc".into()],
                    workspace_released: false,
                })
            }
            async fn cancel_tool(&self, _: &StudioSessionCtx, _: &str) -> Result<(), StudioError> {
                Ok(())
            }
            async fn render_context(
                &self,
                _: &StudioSessionCtx,
            ) -> Result<StudioContextBlock, StudioError> {
                unreachable!()
            }
            async fn verify_edits(
                &self,
                _: &StudioSessionCtx,
                _: &[String],
            ) -> Result<Vec<String>, StudioError> {
                Ok(vec![])
            }
            async fn prepare_workspace(
                &self,
                _: PrepareWorkspaceReq,
            ) -> Result<WorkspaceHandle, StudioError> {
                unreachable!()
            }
            async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
                Ok(())
            }
        }

        let db = OsDb::open_in_memory().unwrap();
        let now = now_ms();
        let dir = std::env::temp_dir().join(format!(
            "meridian-lease-writer-bound-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces(id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_wb', 'block', ?1, 'wb', ?2, ?2)",
                [dir.to_string_lossy().as_ref(), &now.to_string()],
            )?;
            conn.execute(
                "INSERT INTO threads(id, workspace_id, studio_id, role_id, title, track_json, status, created_at_ms, updated_at_ms)
                 VALUES ('thr_w1', 'ws_wb', 'block', 'editor', 't1', '{}', 'idle', ?1, ?1),
                        ('thr_w2', 'ws_wb', 'block', 'editor', 't2', '{}', 'idle', ?1, ?1)",
                [&now.to_string()],
            )?;
            Ok(())
        })
        .unwrap();

        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let plugin = Arc::new(BarrierStudio {
            started: started.clone(),
            release: release.clone(),
        });
        let mut registry = StudioRegistry::new();
        registry.register(plugin.clone());
        let leases = Arc::new(StudioLeases::new(
            Arc::new(SqliteLeaseManager::new(db.clone())),
            Arc::new(registry),
        ));

        let ctx1 = StudioSessionCtx {
            studio_id: "block".into(),
            workspace_id: "ws_wb".into(),
            root_path: dir.clone(),
            thread_id: "thr_w1".into(),
            role_id: "editor".into(),
            focus_json: None,
        };
        let ctx2 = StudioSessionCtx {
            studio_id: "block".into(),
            workspace_id: "ws_wb".into(),
            root_path: dir.clone(),
            thread_id: "thr_w2".into(),
            role_id: "editor".into(),
            focus_json: None,
        };

        let leases1 = leases.clone();
        let plugin1 = plugin.clone();
        let started_wait = started.notified();
        tokio::pin!(started_wait);
        started_wait.as_mut().enable();
        let caller_fut = leases1.call_write(
            plugin1,
            &ctx1,
            ToolCall {
                call_id: "writer_1".into(),
                name: "write".into(),
                arguments: json!({}),
            },
        );
        tokio::pin!(caller_fut);
        tokio::select! {
            _ = &mut caller_fut => panic!("writer_1 should block on barrier"),
            () = &mut started_wait => {}
        }
        // Time out / drop the outer caller future while writer_1 is blocked at the barrier.
        assert!(
            tokio::time::timeout(Duration::from_millis(25), caller_fut)
                .await
                .is_err()
        );

        // Second writer cannot acquire while writer_1 is still executing.
        let conflict = leases
            .call_write(
                plugin.clone(),
                &ctx2,
                ToolCall {
                    call_id: "writer_2_blocked".into(),
                    name: "write".into(),
                    arguments: json!({}),
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(conflict, AppError::Conflict(_)),
            "got {conflict:?}"
        );

        // Release writer_1 and confirm writer_2 can acquire immediately after writer_1 exits.
        release.notify_waiters();
        let mut acquired_after = None;
        for _ in 0..50 {
            if lock_state(&leases.active_call_leases()).is_empty() {
                acquired_after = Some(
                    leases
                        .call_write(
                            plugin.clone(),
                            &ctx2,
                            ToolCall {
                                call_id: "writer_2_ok".into(),
                                name: "write".into(),
                                arguments: json!({}),
                            },
                        )
                        .await,
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let res = acquired_after
            .expect("writer_1 should release lease after unblocking")
            .unwrap();
        assert!(res.ok);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
