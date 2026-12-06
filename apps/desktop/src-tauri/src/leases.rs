use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use os_core::OsError;
use os_governance::{LeaseManager, ResourceLease, SqliteLeaseManager};
use os_studio_sdk::{StudioPlugin, StudioSessionCtx, ToolCall, ToolResult};
use tokio::sync::Mutex;

use crate::commands::CommandError;

pub(crate) struct StudioLeases {
    sqlite: Arc<SqliteLeaseManager>,
    runtime_leases: Mutex<HashMap<(String, String), os_db::ResourceLease>>,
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

impl StudioLeases {
    pub fn new(sqlite: Arc<SqliteLeaseManager>) -> Self {
        Self {
            sqlite,
            runtime_leases: Mutex::new(HashMap::new()),
        }
    }

    fn resource_key(&self, key: &str, holder: &str) -> Result<String, OsError> {
        let (prefix, path) = if let Some(path) = key.strip_prefix("video:file:") {
            ("video:file", path)
        } else if let Some(path) = key.strip_prefix("video:export:") {
            ("video:export", path)
        } else {
            return Ok(key.into());
        };
        let root = self.sqlite.db().with_conn(|conn| {
            Ok(PathBuf::from(conn.query_row("SELECT w.root_path FROM workspaces w JOIN threads t
                ON w.id=t.workspace_id WHERE t.id=?1 AND t.studio_id='video' AND w.studio_id='video'",
                [holder], |r| r.get::<_, String>(0))?))
        })?;
        let resolved = os_core::path_guard::normalize_and_validate_path(&root, Path::new(path))?;
        let root = root
            .canonicalize()
            .map_err(|e| OsError::Storage(e.to_string()))?;
        let relative = resolved
            .strip_prefix(root)
            .map_err(|_| OsError::InvalidArgument("video target outside workspace".into()))?;
        let name = relative.to_string_lossy();
        #[cfg(windows)]
        let name = name.replace('\\', "/").to_lowercase();
        Ok(format!("{prefix}:{name}"))
    }

    // Call under runtime_leases so concurrent admissions on the same holder
    // cannot renew a lease belonging to another in-flight invocation.
    async fn claim(
        &self,
        key: &str,
        holder: &str,
        studio: &str,
        ttl: i64,
    ) -> Result<ResourceLease, OsError> {
        let key = self.resource_key(key, holder)?;
        if self
            .sqlite
            .get(&key)?
            .is_some_and(|l| l.holder_thread == holder && l.expires_at_ms > os_governance::now_ms())
        {
            return Err(OsError::Conflict(format!(
                "LEASE_CONFLICT: {key} is already in use by {holder}"
            )));
        }
        self.sqlite.acquire(&key, holder, studio, ttl).await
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
        let lease = self.claim(key, holder, studio, ttl).await?;
        held.insert((holder.into(), key.into()), stored_lease(&lease));
        Ok(lease)
    }
    async fn heartbeat(&self, key: &str, holder: &str, ttl: i64) -> Result<(), OsError> {
        let held = self.runtime_leases.lock().await;
        let lease = held
            .get(&(holder.into(), key.into()))
            .ok_or_else(|| OsError::NotFound(key.into()))?;
        let now = os_governance::now_ms();
        let ttl = if ttl > 0 {
            ttl
        } else {
            self.sqlite.default_ttl_ms()
        };
        if self
            .sqlite
            .db()
            .renew_lease(lease, now, now.saturating_add(ttl))?
        {
            Ok(())
        } else {
            Err(OsError::Conflict(format!("studio lease {key} expired")))
        }
    }
    async fn release(&self, key: &str, holder: &str) -> Result<(), OsError> {
        let mut held = self.runtime_leases.lock().await;
        let lease = held
            .remove(&(holder.into(), key.into()))
            .ok_or_else(|| OsError::NotFound(key.into()))?;
        if self.sqlite.db().release_lease(&lease)? {
            Ok(())
        } else {
            Err(OsError::Conflict(format!("studio lease {key} was lost")))
        }
    }
    async fn release_all_for_thread(&self, holder: &str) -> Result<usize, OsError> {
        let mut held = self.runtime_leases.lock().await;
        let count = self.sqlite.release_all_for_thread(holder).await?;
        held.retain(|(owner, _), _| owner != holder);
        Ok(count)
    }
}

struct HeldWrites<'a> {
    db: &'a os_db::OsDb,
    leases: Vec<os_db::ResourceLease>,
    heartbeat: Option<tokio::task::JoinHandle<Result<(), OsError>>>,
}

impl HeldWrites<'_> {
    fn release(&mut self) -> Result<(), CommandError> {
        if let Some(task) = self.heartbeat.take() {
            task.abort();
        }
        let mut failure = None;
        for lease in self.leases.drain(..) {
            // Include the acquisition timestamp so an expired call cannot
            // release a newer invocation's lease, even on the same thread.
            match self.db.release_lease(&lease) {
                Ok(true) => {}
                Ok(false) => {
                    failure = Some(CommandError::Conflict(format!(
                        "studio lease {} was lost",
                        lease.lease_key
                    )))
                }
                Err(e) => failure = Some(e.into()),
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

impl Drop for HeldWrites<'_> {
    fn drop(&mut self) {
        if let Err(e) = self.release() {
            eprintln!("Releasing studio leases failed: {e}");
        }
    }
}

impl StudioLeases {
    pub async fn call_write(
        &self,
        studio: &dyn StudioPlugin,
        ctx: &StudioSessionCtx,
        call: ToolCall,
    ) -> Result<ToolResult, CommandError> {
        let keys: BTreeSet<_> = studio
            .resolve_lease_keys(&call.name, &call.arguments)
            .into_iter()
            .collect();
        if keys.is_empty() {
            return Err(CommandError::InvalidArgument(
                "write tool supplied no resource lease keys".into(),
            ));
        }
        let ttl = self.sqlite.default_ttl_ms();
        let mut held = HeldWrites {
            db: self.sqlite.db(),
            leases: Vec::new(),
            heartbeat: None,
        };
        let admission = self.runtime_leases.lock().await;
        for key in keys {
            let lease = self
                .claim(&key, &ctx.thread_id, &ctx.studio_id, ttl)
                .await?;
            held.leases.push(stored_lease(&lease));
        }
        drop(admission);
        let leases = held.leases.clone();
        let db = self.sqlite.db().clone();
        let interval = Duration::from_millis(self.sqlite.default_heartbeat_interval_ms() as u64);
        let heartbeat = held.heartbeat.insert(tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let now = os_governance::now_ms();
                for lease in &leases {
                    if !db.renew_lease(lease, now, now.saturating_add(ttl))? {
                        return Err(OsError::Conflict(format!(
                            "studio lease {} expired",
                            lease.lease_key
                        )));
                    }
                }
            }
        }));
        let result = tokio::select! {
            result = studio.call_tool(ctx, call) => result.map_err(CommandError::from),
            lost = heartbeat => Err(CommandError::Studio(match lost {
                Ok(Err(e)) => e.to_string(),
                _ => "studio lease heartbeat stopped".into(),
            })),
        };
        held.release()?;
        result
    }
}
