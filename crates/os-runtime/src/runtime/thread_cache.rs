//! In-memory thread state cache, bounded outcome tracking, and cold hydration/eviction.

// Rust guideline compliant 2026-10-09

use super::{
    AgentRuntimeImpl, Inner, persistence,
    turn::{Active, Job},
    workspace::WorkspaceBinding,
};
use crate::{
    CanonicalMessage, CanonicalTranscript, CreateThreadSpec, ExecutionTrack, RuntimeError,
    ThreadHandle, TurnFinishStatus, UsagePriority, error, id, now_ms,
};
use os_db::rusqlite::{Connection, OptionalExtension};
use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    path::PathBuf,
    sync::{Arc, Mutex as StdMutex, OnceLock, Weak},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

const MAX_CACHED_THREADS: usize = 512;

type VersionKey = (usize, String);

struct VersionEntry {
    owner: Weak<Inner>,
    config_version: i64,
}

static CACHED_CONFIG_VERSIONS: OnceLock<StdMutex<HashMap<VersionKey, VersionEntry>>> =
    OnceLock::new();

fn version_map() -> &'static StdMutex<HashMap<VersionKey, VersionEntry>> {
    CACHED_CONFIG_VERSIONS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn non_empty_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn track_compatible_with_pin(track: &ExecutionTrack, pinned_pool_id: &str) -> bool {
    match track {
        ExecutionTrack::Native { pool_id, .. } | ExecutionTrack::ExternalCli { pool_id, .. } => {
            pool_id.trim() == pinned_pool_id
        }
        ExecutionTrack::Adaptive { pool_chain, .. } => {
            pool_chain.len() == 1 && pool_chain[0].trim() == pinned_pool_id
        }
    }
}

fn effective_pinned_pool_id(spec: &CreateThreadSpec) -> Result<Option<String>, RuntimeError> {
    let col_pin = non_empty_trimmed(spec.pinned_pool_id.as_deref());
    match (&col_pin, &spec.usage_priority) {
        (Some(pin), Some(UsagePriority::Pinned { pool_id })) => {
            let trimmed = pool_id.trim();
            if trimmed.is_empty() {
                return Err(RuntimeError::Conflict(
                    "pinned_pool_conflict: pinned usage_priority requires non-empty pool_id".into(),
                ));
            }
            if trimmed != pin {
                return Err(RuntimeError::Conflict(format!(
                    "pinned_pool_conflict: pinned_pool_id `{pin}` conflicts with usage_priority `{trimmed}`"
                )));
            }
            Ok(Some(pin.clone()))
        }
        (Some(pin), Some(UsagePriority::Matrix)) => Err(RuntimeError::Conflict(format!(
            "pinned_pool_conflict: pinned_pool_id `{pin}` conflicts with matrix usage_priority"
        ))),
        (Some(pin), None) => Ok(Some(pin.clone())),
        (None, Some(UsagePriority::Pinned { pool_id })) => {
            let trimmed = pool_id.trim();
            if trimmed.is_empty() {
                return Err(RuntimeError::Conflict(
                    "pinned_pool_conflict: pinned usage_priority requires non-empty pool_id".into(),
                ));
            }
            Ok(Some(trimmed.to_owned()))
        }
        (None, Some(UsagePriority::Matrix) | None) => Ok(None),
    }
}

fn enforce_pinned_pool_on_spec(spec: &mut CreateThreadSpec) {
    let pin =
        non_empty_trimmed(spec.pinned_pool_id.as_deref()).or_else(|| match &spec.usage_priority {
            Some(UsagePriority::Pinned { pool_id }) => non_empty_trimmed(Some(pool_id.as_str())),
            _ => None,
        });
    let Some(pin) = pin else {
        return;
    };
    if spec.pinned_pool_id.as_deref().map(str::trim) != Some(pin.as_str()) {
        spec.pinned_pool_id = Some(pin.clone());
    }
    if !matches!(
        spec.usage_priority,
        Some(UsagePriority::Pinned { ref pool_id }) if pool_id.trim() == pin
    ) {
        spec.usage_priority = Some(UsagePriority::Pinned {
            pool_id: pin.clone(),
        });
    }
    if track_compatible_with_pin(&spec.track, &pin) {
        return;
    }
    spec.track = match &spec.track {
        ExecutionTrack::Native {
            model,
            reasoning_effort,
            ..
        } => ExecutionTrack::Native {
            pool_id: pin,
            model: model.clone(),
            reasoning_effort: reasoning_effort.clone(),
        },
        ExecutionTrack::ExternalCli {
            backend,
            model,
            reasoning_effort,
            ..
        } => ExecutionTrack::ExternalCli {
            backend: backend.clone(),
            pool_id: pin,
            model: model.clone(),
            reasoning_effort: reasoning_effort.clone(),
        },
        ExecutionTrack::Adaptive {
            model,
            reasoning_effort,
            preferred_cli_backend: Some(backend),
            ..
        } => ExecutionTrack::ExternalCli {
            backend: backend.clone(),
            pool_id: pin,
            model: model.clone(),
            reasoning_effort: reasoning_effort.clone(),
        },
        ExecutionTrack::Adaptive {
            model,
            reasoning_effort,
            preferred_cli_backend: None,
            ..
        } => ExecutionTrack::Native {
            pool_id: pin,
            model: model.clone().unwrap_or_default(),
            reasoning_effort: reasoning_effort.clone(),
        },
    };
}

fn read_thread_spec_conn(conn: &Connection, tid: &str) -> Result<CreateThreadSpec, RuntimeError> {
    let (
        workspace_id,
        studio_id,
        role_id,
        title,
        parent_thread_id,
        employee_id,
        track_json,
        combo_hub_id,
        usage_priority_json,
        usage_priority_explicit,
        pinned_pool_id,
    ) = conn
        .query_row(
            "SELECT workspace_id, studio_id, role_id, title, parent_thread_id, employee_id,
                    track_json, combo_hub_id, usage_priority_json, usage_priority_explicit, pinned_pool_id
             FROM threads WHERE id = ?1",
            [tid],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, bool>(9)?,
                    row.get::<_, Option<String>>(10)?,
                ))
            },
        )
        .optional()
        .map_err(error)?
        .ok_or_else(|| RuntimeError::ThreadNotFound(tid.into()))?;

    let usage_priority: Option<UsagePriority> =
        serde_json::from_str(&usage_priority_json).map_err(error)?;
    let track: ExecutionTrack = serde_json::from_str(&track_json).map_err(error)?;
    Ok(CreateThreadSpec {
        workspace_id,
        studio_id,
        role_id,
        title,
        parent_thread_id,
        employee_id,
        track,
        combo_hub_id,
        usage_priority,
        usage_priority_explicit: Some(usage_priority_explicit),
        pinned_pool_id,
    })
}

pub(super) struct Node {
    pub(super) id: String,
    pub(super) messages: Vec<CanonicalMessage>,
}

pub(super) struct Thread {
    pub(super) workspace: Option<WorkspaceBinding>,
    pub(super) spec: CreateThreadSpec,
    pub(super) depth: u8,
    pub(super) nodes: Vec<Node>,
    pub(super) queue: VecDeque<Job>,
    pub(super) active: Option<Active>,
    pub(super) failures: HashMap<String, String>,
    pub(super) last_turn: Option<(String, TurnFinishStatus)>,
    pub(super) turn_statuses: HashMap<String, TurnFinishStatus>,
    pub(super) turn_order: VecDeque<String>,
    pub(super) last_endpoint_id: Option<String>,
}

impl Thread {
    pub(super) fn leaf(&self) -> Option<&str> {
        self.nodes.last().map(|n| n.id.as_str())
    }

    pub(super) fn history(&self, nodes: usize) -> CanonicalTranscript {
        CanonicalTranscript {
            messages: self
                .nodes
                .iter()
                .take(nodes)
                .flat_map(|node| node.messages.iter().cloned())
                .collect(),
        }
    }

    pub(super) fn record_outcome(
        &mut self,
        turn_id: String,
        status: TurnFinishStatus,
        failure: Option<String>,
    ) {
        self.last_turn = Some((turn_id.clone(), status.clone()));
        if !self.turn_statuses.contains_key(&turn_id) {
            self.turn_order.push_back(turn_id.clone());
        }
        self.turn_statuses.insert(turn_id.clone(), status);
        if let Some(reason) = failure {
            self.failures.insert(turn_id, reason);
        } else {
            self.failures.remove(&turn_id);
        }
        self.prune_outcomes();
    }

    // Callers restore the selected branch newest first, then fill in detached interruptions.
    pub(super) fn restore_outcome(
        &mut self,
        turn: String,
        status: TurnFinishStatus,
        failure: Option<String>,
    ) {
        let Entry::Vacant(entry) = self.turn_statuses.entry(turn.clone()) else {
            return;
        };
        self.last_turn
            .get_or_insert_with(|| (turn.clone(), status.clone()));
        entry.insert(status);
        self.turn_order.push_back(turn.clone());
        if let Some(reason) = failure {
            self.failures.insert(turn, reason);
        }
        self.prune_outcomes();
    }

    fn prune_outcomes(&mut self) {
        while self.turn_order.len() > persistence::MAX_CACHED_TURN_OUTCOMES
            && let Some(oldest) = self.turn_order.pop_front()
        {
            self.turn_statuses.remove(&oldest);
            self.failures.remove(&oldest);
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ThreadSnapshot {
    pub(crate) parent_thread_id: Option<String>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) depth: u8,
    pub(crate) active_turn_id: Option<String>,
    pub(crate) queued_turn_ids: Vec<String>,
    pub(crate) last_turn: Option<(String, TurnFinishStatus)>,
    pub(crate) turn_statuses: HashMap<String, TurnFinishStatus>,
}

impl AgentRuntimeImpl {
    fn runtime_ptr(&self) -> usize {
        Arc::as_ptr(&self.inner) as usize
    }

    fn record_cached_config_version(&self, thread_id: &str, config_version: i64) {
        let mut versions = version_map().lock().unwrap_or_else(|p| p.into_inner());
        versions.retain(|_, entry| entry.owner.strong_count() > 0);
        versions.insert(
            (self.runtime_ptr(), thread_id.to_owned()),
            VersionEntry {
                owner: Arc::downgrade(&self.inner),
                config_version,
            },
        );
    }

    fn cached_config_version(&self, thread_id: &str) -> Option<i64> {
        let versions = version_map().lock().unwrap_or_else(|p| p.into_inner());
        versions
            .get(&(self.runtime_ptr(), thread_id.to_owned()))
            .filter(|entry| entry.owner.strong_count() > 0)
            .map(|entry| entry.config_version)
    }

    fn remove_cached_config_version(&self, thread_id: &str) {
        let mut versions = version_map().lock().unwrap_or_else(|p| p.into_inner());
        versions.remove(&(self.runtime_ptr(), thread_id.to_owned()));
    }

    pub(super) fn cached_thread(&self, id: &str) -> Option<Arc<AsyncMutex<Thread>>> {
        self.inner
            .threads
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }

    pub(super) fn is_cached(&self, id: &str) -> bool {
        self.inner
            .threads
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(id)
    }

    pub(super) async fn evict_if_idle(&self, id: &str) -> bool {
        let Some(thread) = self.cached_thread(id) else {
            return false;
        };
        let guard = thread.lock().await;
        if guard.active.is_some() || !guard.queue.is_empty() {
            return false;
        }
        let mut threads = self.inner.threads.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(current) = threads.get(id)
            && Arc::ptr_eq(current, &thread)
        {
            threads.remove(id);
            drop(threads);
            self.remove_cached_config_version(id);
            return true;
        }
        false
    }

    // The shared SQLite connection serializes first loads, including synchronous readers.
    // Check the cache again under the connection lock before performing cold recovery.
    fn load_thread(
        &self,
        conn: &Connection,
        id: &str,
    ) -> Result<Arc<AsyncMutex<Thread>>, RuntimeError> {
        if let Some(thread) = self.cached_thread(id) {
            return Ok(thread);
        }
        let db_version = os_db::OsDb::get_config_version_conn(conn).map_err(error)?;
        let mut hydrated = persistence::hydrate(conn, id)?;
        enforce_pinned_pool_on_spec(&mut hydrated.spec);
        let thread = Arc::new(AsyncMutex::new(hydrated));
        let mut threads = self.inner.threads.lock().unwrap_or_else(|p| p.into_inner());
        if threads.len() >= MAX_CACHED_THREADS {
            threads.retain(|_, cached| {
                Arc::strong_count(cached) > 1
                    || cached
                        .try_lock()
                        .map_or(true, |t| t.active.is_some() || !t.queue.is_empty())
            });
            let ptr = self.runtime_ptr();
            let mut versions = version_map().lock().unwrap_or_else(|p| p.into_inner());
            versions.retain(|(owner_ptr, tid), entry| {
                entry.owner.strong_count() > 0 && (*owner_ptr != ptr || threads.contains_key(tid))
            });
        }
        threads.insert(id.to_owned(), thread.clone());
        drop(threads);
        self.record_cached_config_version(id, db_version);
        Ok(thread)
    }

    pub(super) async fn thread(&self, id: &str) -> Result<OwnedMutexGuard<Thread>, RuntimeError> {
        if let Some(cached) = self.cached_thread(id) {
            {
                let active_guard = cached.clone().lock_owned().await;
                if active_guard.active.is_some() {
                    return Ok(active_guard);
                }
            }
            let cached_ver = self.cached_config_version(id);
            let tid = id.to_owned();
            let (db_ver, fresh_spec) = self
                .inner
                .db
                .run(move |conn| {
                    let db_ver = os_db::OsDb::get_config_version_conn(conn)?;
                    if cached_ver == Some(db_ver) {
                        Ok((db_ver, None))
                    } else {
                        match read_thread_spec_conn(conn, &tid) {
                            Ok(spec) => Ok((db_ver, Some(spec))),
                            Err(RuntimeError::ThreadNotFound(_)) => Ok((db_ver, None)),
                            Err(err) => Err(os_db::DbError::InvalidData(err.to_string())),
                        }
                    }
                })
                .await
                .map_err(error)?;
            let mut guard = cached.lock_owned().await;
            if guard.active.is_none()
                && let Some(mut spec) = fresh_spec
            {
                if guard.spec.workspace_id != spec.workspace_id
                    || guard.spec.studio_id != spec.studio_id
                {
                    guard.workspace = None;
                }
                enforce_pinned_pool_on_spec(&mut spec);
                guard.spec = spec;
                self.record_cached_config_version(id, db_ver);
            }
            return Ok(guard);
        }

        let rt = self.clone();
        let tid = id.to_owned();
        let thread = self
            .inner
            .db
            .run(move |conn| Ok(rt.load_thread(conn, &tid)))
            .await
            .map_err(error)??;
        let mut guard = thread.lock_owned().await;
        enforce_pinned_pool_on_spec(&mut guard.spec);
        Ok(guard)
    }

    // These public synchronous readers may be called on a single-thread Tokio runtime.
    // If a mutation is awaiting SQLite, read the last committed snapshot directly.
    pub(super) fn inspect_thread<R>(
        &self,
        id: &str,
        read: impl FnOnce(&Thread) -> R,
    ) -> Result<R, RuntimeError> {
        let thread = match self.cached_thread(id) {
            Some(thread) => thread,
            None => self
                .inner
                .db
                .with_conn(|conn| Ok(self.load_thread(conn, id)))
                .map_err(error)??,
        };
        if let Ok(guard) = thread.try_lock() {
            return Ok(read(&guard));
        }
        self.inner
            .db
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let snapshot = persistence::read_thread(&tx, id).map(|mut t| {
                    enforce_pinned_pool_on_spec(&mut t.spec);
                    read(&t)
                });
                tx.commit()?;
                Ok(snapshot)
            })
            .map_err(error)?
    }

    pub(super) async fn workspace_root(&self, workspace_id: &str) -> Result<PathBuf, RuntimeError> {
        let id = workspace_id.to_owned();
        self.inner
            .db
            .run(move |conn| {
                Ok(conn
                    .query_row("SELECT root_path FROM workspaces WHERE id=?1", [id], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()?)
            })
            .await
            .map_err(error)?
            .map(PathBuf::from)
            .or_else(|| self.inner.config.workspaces.get(workspace_id).cloned())
            .ok_or_else(|| error(format!("unknown workspace {workspace_id}")))
    }

    pub(super) async fn add(&self, spec: CreateThreadSpec) -> Result<ThreadHandle, RuntimeError> {
        let root = self.workspace_root(&spec.workspace_id).await?;
        if !self
            .inner
            .config
            .studios
            .get(&spec.studio_id)
            .is_some_and(|s| s.manifest().id == spec.studio_id)
        {
            return Err(error("unknown studio"));
        }
        let pinned_pool_id = effective_pinned_pool_id(&spec)?;
        if let Some(ref pin) = pinned_pool_id
            && !track_compatible_with_pin(&spec.track, pin)
        {
            return Err(RuntimeError::Conflict(format!(
                "pinned_pool_conflict: thread track `{:?}` is incompatible with pinned_pool_id `{pin}`",
                spec.track
            )));
        }
        let effective_usage_priority = match (&pinned_pool_id, &spec.usage_priority) {
            (Some(pin), None) => UsagePriority::Pinned {
                pool_id: pin.clone(),
            },
            (_, Some(up)) => up.clone(),
            (None, None) => UsagePriority::default(),
        };
        let tid = id("thread");
        let handle = ThreadHandle {
            thread_id: tid.clone(),
            active_leaf_id: None,
            track: spec.track.clone(),
        };
        let track_json = serde_json::to_string(&spec.track).map_err(error)?;
        let usage_priority_json =
            serde_json::to_string(&effective_usage_priority).map_err(error)?;
        let usage_priority_explicit = i64::from(
            spec.usage_priority_explicit
                .unwrap_or_else(|| pinned_pool_id.is_some()),
        );
        let employee_id = non_empty_trimmed(spec.employee_id.as_deref());
        let combo_hub_id = non_empty_trimmed(spec.combo_hub_id.as_deref());
        let combo_hub_explicit = i64::from(combo_hub_id.is_some());
        let at = now_ms();
        self.inner
            .db
            .write_async(move |tx| {
                os_db::OsDb::ensure_config_schema_conn(tx)?;
                if let Some(ref eid) = employee_id {
                    let emp_row: Option<(String, Option<String>, String)> = tx
                        .query_row(
                            "SELECT view_kind, workspace_id, role_id FROM employees WHERE id = ?1",
                            [eid],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .optional()?;
                    let Some((emp_studio, emp_workspace, emp_role)) = emp_row else {
                        return Err(os_db::DbError::Conflict(format!(
                            "employee `{eid}` not found"
                        )));
                    };
                    if emp_studio != spec.studio_id {
                        return Err(os_db::DbError::Conflict(format!(
                            "employee `{eid}` studio `{emp_studio}` does not match thread studio `{}`",
                            spec.studio_id
                        )));
                    }
                    if emp_workspace
                        .as_deref()
                        .is_some_and(|w| w != spec.workspace_id)
                    {
                        return Err(os_db::DbError::Conflict(format!(
                            "employee `{eid}` belongs to a different workspace than thread"
                        )));
                    }
                    if emp_role != spec.role_id {
                        return Err(os_db::DbError::Conflict(format!(
                            "employee `{eid}` role `{emp_role}` does not match thread role `{}`",
                            spec.role_id
                        )));
                    }
                }
                if let Some(ref cid) = combo_hub_id {
                    let hub_exists: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM combo_hubs WHERE id = ?1)",
                        [cid],
                        |r| r.get(0),
                    )?;
                    if !hub_exists {
                        return Err(os_db::DbError::Conflict(format!(
                            "combo_hub `{cid}` not found"
                        )));
                    }
                }
                tx.execute(
                    "INSERT INTO workspaces(id,studio_id,root_path,display_name,created_at_ms,last_opened_ms)
                 VALUES (?1,?2,?3,?1,?4,?4) ON CONFLICT(id) DO NOTHING",
                    (&spec.workspace_id, &spec.studio_id, root.to_string_lossy().as_ref(), at),
                )?;
                tx.execute(
                    "INSERT INTO threads(id,workspace_id,studio_id,parent_thread_id,role_id,title,track_json,employee_id,combo_hub_id,combo_hub_explicit,usage_priority_json,usage_priority_explicit,pinned_pool_id,status,created_at_ms,updated_at_ms)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,'idle',?14,?14)",
                    (
                        &tid,
                        &spec.workspace_id,
                        &spec.studio_id,
                        &spec.parent_thread_id,
                        &spec.role_id,
                        &spec.title,
                        &track_json,
                        &employee_id,
                        &combo_hub_id,
                        combo_hub_explicit,
                        &usage_priority_json,
                        usage_priority_explicit,
                        &pinned_pool_id,
                        at,
                    ),
                )?;
                Ok(())
            })
            .await
            .map_err(|err| match err {
                os_db::DbError::Conflict(msg) => RuntimeError::Conflict(msg),
                other => error(other),
            })?;
        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use os_db::OsDb;

    #[test]
    fn pinned_pool_compatibility_checked_against_native_and_adaptive_tracks() {
        let native = ExecutionTrack::Native {
            pool_id: "pool_a".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        };
        assert!(track_compatible_with_pin(&native, "pool_a"));
        assert!(!track_compatible_with_pin(&native, "pool_b"));

        let adaptive_single = ExecutionTrack::Adaptive {
            pool_chain: vec!["pool_s".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        };
        assert!(track_compatible_with_pin(&adaptive_single, "pool_s"));

        let adaptive_multi = ExecutionTrack::Adaptive {
            pool_chain: vec!["pool_s".into(), "pool_b".into()],
            model: Some("gpt-5.4".into()),
            reasoning_effort: None,
            preferred_cli_backend: None,
        };
        assert!(!track_compatible_with_pin(&adaptive_multi, "pool_s"));
        assert!(!track_compatible_with_pin(&adaptive_multi, "pool_b"));

        let mut spec = CreateThreadSpec {
            workspace_id: "ws".into(),
            studio_id: "code".into(),
            role_id: "coder".into(),
            title: "Pin check".into(),
            track: adaptive_multi,
            parent_thread_id: None,
            employee_id: None,
            combo_hub_id: None,
            usage_priority: Some(UsagePriority::Pinned {
                pool_id: "pool_stale".into(),
            }),
            usage_priority_explicit: Some(true),
            pinned_pool_id: Some("pool_stale".into()),
        };
        enforce_pinned_pool_on_spec(&mut spec);
        assert_eq!(spec.pinned_pool_id.as_deref(), Some("pool_stale"));
        assert_eq!(
            spec.track,
            ExecutionTrack::Native {
                pool_id: "pool_stale".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }
        );
    }

    #[test]
    fn read_thread_spec_conn_enforces_pin_over_divergent_persisted_track() {
        let db = OsDb::open_in_memory().unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workspaces (id, studio_id, root_path, display_name, created_at_ms, last_opened_ms)
                 VALUES ('ws_1', 'code', '/tmp/ws', 'WS', 1, 1)",
                [],
            )?;
            let track_json = serde_json::to_string(&ExecutionTrack::Native {
                pool_id: "pool_a".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            })
            .unwrap();
            let prio_json = serde_json::to_string(&UsagePriority::Pinned {
                pool_id: "pool_pinned".into(),
            })
            .unwrap();
            conn.execute(
                "INSERT INTO threads (id, workspace_id, studio_id, role_id, title, track_json, usage_priority_json, usage_priority_explicit, pinned_pool_id, status, created_at_ms, updated_at_ms)
                 VALUES ('thr_1', 'ws_1', 'code', 'coder', 'Pin', ?1, ?2, 1, 'pool_pinned', 'idle', 1, 1)",
                os_db::rusqlite::params![track_json, prio_json],
            )?;
            let mut spec = read_thread_spec_conn(conn, "thr_1").unwrap();
            enforce_pinned_pool_on_spec(&mut spec);
            assert_eq!(spec.pinned_pool_id.as_deref(), Some("pool_pinned"));
            assert_eq!(
                spec.track,
                ExecutionTrack::Native {
                    pool_id: "pool_pinned".into(),
                    model: "gpt-5.4".into(),
                    reasoning_effort: None,
                }
            );
            Ok(())
        })
        .unwrap();
    }
}
