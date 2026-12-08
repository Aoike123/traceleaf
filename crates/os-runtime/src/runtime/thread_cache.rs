//! In-memory thread state cache, bounded outcome tracking, and cold hydration/eviction.

use super::{
    AgentRuntimeImpl, persistence,
    turn::{Active, Job},
    workspace::WorkspaceBinding,
};
use crate::{
    CanonicalMessage, CanonicalTranscript, CreateThreadSpec, RuntimeError, ThreadHandle,
    TurnFinishStatus, error, id, now_ms,
};
use os_db::rusqlite::{Connection, OptionalExtension};
use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    path::PathBuf,
    sync::Arc,
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

const MAX_CACHED_THREADS: usize = 512;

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
        let thread = Arc::new(AsyncMutex::new(persistence::hydrate(conn, id)?));
        let mut threads = self.inner.threads.lock().unwrap_or_else(|p| p.into_inner());
        if threads.len() >= MAX_CACHED_THREADS {
            threads.retain(|_, cached| {
                Arc::strong_count(cached) > 1
                    || cached
                        .try_lock()
                        .map_or(true, |t| t.active.is_some() || !t.queue.is_empty())
            });
        }
        threads.insert(id.to_owned(), thread.clone());
        Ok(thread)
    }

    pub(super) async fn thread(&self, id: &str) -> Result<OwnedMutexGuard<Thread>, RuntimeError> {
        let thread = match self.cached_thread(id) {
            Some(thread) => thread,
            None => {
                let rt = self.clone();
                let id = id.to_owned();
                self.inner
                    .db
                    .run(move |conn| Ok(rt.load_thread(conn, &id)))
                    .await
                    .map_err(error)??
            }
        };
        Ok(thread.lock_owned().await)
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
                let snapshot = persistence::read_thread(&tx, id).map(|t| read(&t));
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
        let tid = id("thread");
        let handle = ThreadHandle {
            thread_id: tid.clone(),
            active_leaf_id: None,
            track: spec.track.clone(),
        };
        let track_json = serde_json::to_string(&spec.track).map_err(error)?;
        let usage_priority_json =
            serde_json::to_string(&spec.usage_priority.clone().unwrap_or_default())
                .map_err(error)?;
        let usage_priority_explicit = i64::from(spec.usage_priority_explicit.unwrap_or(false));
        let pinned_pool_id = spec
            .pinned_pool_id
            .clone()
            .or_else(|| match &spec.usage_priority {
                Some(crate::UsagePriority::Pinned { pool_id }) => Some(pool_id.clone()),
                _ => None,
            });
        let employee_id = spec
            .employee_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let combo_hub_id = spec
            .combo_hub_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let at = now_ms();
        self.inner
            .db
            .write_async(move |tx| {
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
                    "INSERT INTO threads(id,workspace_id,studio_id,parent_thread_id,role_id,title,track_json,employee_id,combo_hub_id,usage_priority_json,usage_priority_explicit,pinned_pool_id,status,created_at_ms,updated_at_ms)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,'idle',?13,?13)",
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
