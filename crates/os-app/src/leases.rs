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
use tokio::sync::Mutex;

use crate::error::AppError;

pub(crate) struct StudioLeases {
    sqlite: Arc<SqliteLeaseManager>,
    studios: Arc<StudioRegistry>,
    runtime_leases: Mutex<HashMap<(String, String), os_db::ResourceLease>>,
    active_call_leases: Arc<StdMutex<HashMap<(String, String), usize>>>,
}

fn stored_lease(lease: &ResourceLease) -> os_db::ResourceLease {
    os_db::ResourceLease {
        lease_key: lease.lease_key.clone(),
        holder_thread: lease.holder_thread.clone(),
        studio_id: lease.studio_id.clone(),
        acquired_at_ms: lease.acquired_at_ms,
        heartbeat_at_ms: lease.heartbeat_at_ms,
        expires_at_ms: lease.expires_at_ms,
    }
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
/// Entries are plain `(thread_id, lease_key) -> usize` reference counts or an
/// optional error reason; recovering the guard ensures `Drop` and concurrent
/// `release_all_for_thread` remain panic-free even after an unrelated panic.
fn lock_state<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl StudioLeases {
    pub(crate) fn new(sqlite: Arc<SqliteLeaseManager>, studios: Arc<StudioRegistry>) -> Self {
        Self {
            sqlite,
            studios,
            runtime_leases: Mutex::new(HashMap::new()),
            active_call_leases: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    pub(crate) fn db(&self) -> &OsDb {
        self.sqlite.db()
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
                    "SELECT w.id, w.studio_id, w.root_path
                     FROM workspaces w
                     JOIN threads t ON w.id = t.workspace_id
                     WHERE t.id = ?1",
                    [&holder_owned],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?;

        let Some((workspace_id, studio_id, root_path)) = row else {
            return Err(OsError::NotFound(format!(
                "thread `{holder}` workspace not found"
            )));
        };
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

    async fn claim(
        &self,
        scoped_key: String,
        holder: &str,
        studio: &str,
        ttl: i64,
    ) -> Result<ResourceLease, OsError> {
        let now = os_governance::now_ms();
        let ttl = if ttl > 0 {
            ttl
        } else {
            self.sqlite.default_ttl_ms()
        };
        let lookup_key = scoped_key.clone();
        let existing = self
            .db()
            .run(move |conn| {
                conn.query_row(
                    "SELECT lease_key, holder_thread, studio_id, acquired_at_ms, heartbeat_at_ms, expires_at_ms
                     FROM resource_leases WHERE lease_key = ?1",
                    [&lookup_key],
                    |row| {
                        Ok(os_db::ResourceLease {
                            lease_key: row.get(0)?,
                            holder_thread: row.get(1)?,
                            studio_id: row.get(2)?,
                            acquired_at_ms: row.get(3)?,
                            heartbeat_at_ms: row.get(4)?,
                            expires_at_ms: row.get(5)?,
                        })
                    },
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?;
        if existing.is_some_and(|l| l.holder_thread == holder && l.expires_at_ms > now) {
            return Err(OsError::Conflict(format!(
                "LEASE_CONFLICT: {scoped_key} is already in use by {holder}"
            )));
        }

        let lease = os_db::ResourceLease {
            lease_key: scoped_key.clone(),
            holder_thread: holder.to_owned(),
            studio_id: studio.to_owned(),
            acquired_at_ms: now,
            heartbeat_at_ms: now,
            expires_at_ms: now.saturating_add(ttl),
        };
        let attempt = lease.clone();
        let acquired = self
            .db()
            .run(move |conn| conn.try_acquire_conn(&attempt))
            .await?;
        if acquired {
            Ok(domain_lease(lease))
        } else {
            Err(OsError::Conflict(format!(
                "LEASE_CONFLICT: resource `{scoped_key}` is locked by another thread"
            )))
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

#[async_trait::async_trait]
impl LeaseManager for StudioLeases {
    async fn acquire(
        &self,
        key: &str,
        holder: &str,
        studio: &str,
        ttl: i64,
    ) -> Result<ResourceLease, OsError> {
        let mut held = self.runtime_leases.lock().await;
        let scoped_key = self.resolve_resource_key(key, holder, studio).await?;
        let lease = self.claim(scoped_key, holder, studio, ttl).await?;
        held.insert((holder.into(), key.into()), stored_lease(&lease));
        Ok(lease)
    }

    async fn heartbeat(&self, key: &str, holder: &str, ttl: i64) -> Result<(), OsError> {
        let lease = {
            let held = self.runtime_leases.lock().await;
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
        let db = self.db().clone();
        let ok = db
            .run(move |conn| {
                let changed = conn.execute(
                    "UPDATE resource_leases SET heartbeat_at_ms=?4, expires_at_ms=?5
                     WHERE lease_key=?1 AND holder_thread=?2 AND acquired_at_ms=?3
                       AND heartbeat_at_ms<=?4 AND expires_at_ms>?4 AND ?5>?4 AND ?5>=expires_at_ms",
                    os_db::rusqlite::params![
                        lease.lease_key,
                        lease.holder_thread,
                        lease.acquired_at_ms,
                        now,
                        expires,
                    ],
                )?;
                Ok(changed == 1)
            })
            .await?;
        if ok {
            Ok(())
        } else {
            Err(OsError::Conflict(format!("studio lease {key} expired")))
        }
    }

    async fn release(&self, key: &str, holder: &str) -> Result<(), OsError> {
        let lease = {
            let mut held = self.runtime_leases.lock().await;
            held.remove(&(holder.into(), key.into()))
                .ok_or_else(|| OsError::NotFound(key.into()))?
        };
        if self.db().release_lease_async(lease).await? {
            Ok(())
        } else {
            Err(OsError::Conflict(format!("studio lease {key} was lost")))
        }
    }

    async fn release_all_for_thread(&self, holder: &str) -> Result<usize, OsError> {
        let mut held = self.runtime_leases.lock().await;
        let protected_keys: HashSet<String> = {
            let active = lock_state(&self.active_call_leases);
            active
                .iter()
                .filter(|((owner, _), count)| owner == holder && **count > 0)
                .map(|((_, key), _)| key.clone())
                .collect()
        };
        let holder_owned = holder.to_owned();
        let count = self
            .db()
            .run(move |conn| {
                if protected_keys.is_empty() {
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
                    if !protected_keys.contains(&key) {
                        count += conn.execute(
                            "DELETE FROM resource_leases WHERE holder_thread = ?1 AND lease_key = ?2",
                            [&holder_owned, &key],
                        )?;
                    }
                }
                Ok(count)
            })
            .await?;
        held.retain(|(owner, _), _| owner != holder);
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
    active: &StdMutex<HashMap<(String, String), usize>>,
    key: (String, String),
) {
    let mut map = lock_state(active);
    *map.entry(key).or_insert(0) += 1;
}

fn decrement_active_call_lease(
    active: &StdMutex<HashMap<(String, String), usize>>,
    key: &(String, String),
) {
    let mut map = lock_state(active);
    if let Some(count) = map.get_mut(key) {
        if *count <= 1 {
            map.remove(key);
        } else {
            *count -= 1;
        }
    }
}

struct HeldWrites {
    db: OsDb,
    leases: Vec<os_db::ResourceLease>,
    active_call_leases: Arc<StdMutex<HashMap<(String, String), usize>>>,
    heartbeat: Option<tokio::task::JoinHandle<()>>,
}

impl HeldWrites {
    async fn release_async(&mut self) -> Result<(), AppError> {
        if let Some(task) = self.heartbeat.take() {
            task.abort();
            let _ = task.await;
        }
        let mut failure = None;
        for lease in self.leases.drain(..) {
            let active_key = (lease.holder_thread.clone(), lease.lease_key.clone());
            let key = lease.lease_key.clone();
            let res = self.db.release_lease_async(lease).await;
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

impl Drop for HeldWrites {
    fn drop(&mut self) {
        if let Some(task) = self.heartbeat.take() {
            task.abort();
        }
        let remaining = std::mem::take(&mut self.leases);
        if remaining.is_empty() {
            return;
        }
        let db = self.db.clone();
        let active_call_leases = self.active_call_leases.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            std::mem::drop(handle.spawn_blocking(move || {
                for lease in remaining {
                    let active_key = (lease.holder_thread.clone(), lease.lease_key.clone());
                    let _ = db.release_lease(&lease);
                    decrement_active_call_lease(&active_call_leases, &active_key);
                }
            }));
        } else {
            for lease in remaining {
                let active_key = (lease.holder_thread.clone(), lease.lease_key.clone());
                let _ = db.release_lease(&lease);
                decrement_active_call_lease(&active_call_leases, &active_key);
            }
        }
    }
}

impl StudioLeases {
    pub(crate) async fn call_write(
        &self,
        studio: &dyn StudioPlugin,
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
        let mut held = HeldWrites {
            db: self.db().clone(),
            leases: Vec::new(),
            active_call_leases: self.active_call_leases.clone(),
            heartbeat: None,
        };
        let admission = self.runtime_leases.lock().await;
        for key in keys {
            let lease = self.claim(key, &ctx.thread_id, &ctx.studio_id, ttl).await?;
            increment_active_call_lease(
                &self.active_call_leases,
                (lease.holder_thread.clone(), lease.lease_key.clone()),
            );
            held.leases.push(stored_lease(&lease));
        }
        drop(admission);

        let heartbeat_lost: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
        let lost_flag = heartbeat_lost.clone();
        let leases = held.leases.clone();
        let db = self.db().clone();
        let interval = Duration::from_millis(
            u64::try_from(self.sqlite.default_heartbeat_interval_ms().max(1)).unwrap_or(1_000),
        );
        held.heartbeat = Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let now = os_governance::now_ms();
                let expires = now.saturating_add(ttl);
                for lease in &leases {
                    match db.renew_lease_async(lease, now, expires).await {
                        Ok(true) => {}
                        Ok(false) => {
                            *lock_state(&lost_flag) =
                                Some(format!("studio lease {} expired", lease.lease_key));
                            return;
                        }
                        Err(e) => {
                            *lock_state(&lost_flag) = Some(e.to_string());
                            return;
                        }
                    }
                }
            }
        }));

        // Await tool completion without aborting an in-flight write, then stop
        // heartbeats and release leases before inspecting any heartbeat loss.
        let call_result = studio.call_tool(ctx, call).await;
        let release_result = held.release_async().await;
        if let Some(reason) = lock_state(&heartbeat_lost).take() {
            return Err(AppError::Conflict(reason));
        }
        release_result?;
        call_result.map_err(AppError::from)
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
        let leases = StudioLeases::new(
            Arc::new(SqliteLeaseManager::new(db.clone())),
            Arc::new(registry),
        );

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
            leases: vec![os_db::ResourceLease {
                lease_key: "block:ws_p:held".into(),
                holder_thread: "thr_p".into(),
                studio_id: "block".into(),
                acquired_at_ms: now,
                heartbeat_at_ms: now,
                expires_at_ms: now + 30_000,
            }],
            active_call_leases: leases.active_call_leases.clone(),
            heartbeat: None,
        };
        increment_active_call_lease(
            &leases.active_call_leases,
            ("thr_p".into(), "block:ws_p:held".into()),
        );
        drop(held.leases.pop());
        drop(held);

        let removed = leases.release_all_for_thread("thr_p").await.unwrap();
        assert_eq!(removed, 0);

        let res = leases
            .call_write(
                plugin.as_ref(),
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
}
