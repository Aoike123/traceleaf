//! 5-layer orthogonal routing & configuration resolver (`Thread > Employee > Method > Global`)
//! with Model-First pool matching, Read-Only Dominance, `ParamPriority`, `clamp_effort`,
//! `UsagePriority` (`Matrix | Pinned`), `usage_priority_explicit`, and `exclusive_group` `auto_substitute`.

mod cascade;
mod effort;
mod routes;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use os_db::{
    Employee, OsDb, Thread,
    rusqlite::{Connection, OptionalExtension, Transaction, params},
};
use os_governance::RoleRoute;
use os_pool::{ManagedPoolRouter, PoolEndpoint, PoolSelection, QuotaGuardRegistry};
use os_runtime::{DelegationResolveReq, ExecutionTrack, RuntimeError};
use serde::{Deserialize, Serialize};

use crate::dto::{
    MethodComboBinding, ModelCombinationHub, ParamPriority, ResolvedConfigContext,
    RoleCombinationSlot, UsagePriority,
};

pub use cascade::resolve_config_from_inputs;
pub use effort::clamp_effort;
pub use routes::resolve_route;

/// Canonical reasoning effort ladder from lowest to highest compute depth.
pub const EFFORT_LADDER: [&str; 6] = ["none", "minimal", "low", "medium", "high", "xhigh"];

/// Result of resolving execution track and audit metadata for a delegation or thread turn.
#[derive(Clone, Debug)]
pub struct ResolvedDelegationPlan {
    pub track: ExecutionTrack,
    pub context: ResolvedConfigContext,
    pub employee_id: Option<String>,
}

/// Pure, DB-free thread inputs for [`resolve_config_from_inputs`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigThreadInput {
    pub combo_hub_id: Option<String>,
    pub usage_priority: UsagePriority,
    pub usage_priority_explicit: bool,
    pub pinned_pool_id: Option<String>,
    pub missing_combo_hub: Option<String>,
    pub existing_track: Option<ExecutionTrack>,
}

/// Pure, DB-free employee inputs for [`resolve_config_from_inputs`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigEmployeeInput {
    pub id: Option<String>,
    pub combo_hub_id: Option<String>,
    pub method_id: Option<String>,
    pub model_hub: ModelCombinationHub,
    pub missing_combo_hub: Option<String>,
}

/// Pure, DB-free method inputs for [`resolve_config_from_inputs`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigMethodInput {
    pub id: String,
    pub usage_priority: Option<UsagePriority>,
    pub pinned_pool_id: Option<String>,
}

/// Pure, DB-free combo hub definition for [`resolve_config_from_inputs`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigComboHubInput {
    pub id: String,
    pub primary_track: Option<ExecutionTrack>,
    pub step_assignments: Vec<RoleCombinationSlot>,
    pub param_priority: ParamPriority,
}

/// Pure, DB-free request overrides for [`resolve_config_from_inputs`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigRequestInput {
    pub role_id: String,
    pub studio_id: String,
    pub pool_id: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

/// Complete pure input bundle for canonical 5-layer configuration arbitration.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigResolutionInput {
    pub thread: Option<ConfigThreadInput>,
    pub employee: Option<ConfigEmployeeInput>,
    pub method: Option<ConfigMethodInput>,
    pub project_method_id: Option<String>,
    pub method_bindings: Vec<MethodComboBinding>,
    pub combo_hubs: Vec<ConfigComboHubInput>,
    pub role_route: Option<RoleRoute>,
    pub global_auto_substitute: bool,
    pub request: ConfigRequestInput,
    pub endpoints: Vec<PoolEndpoint>,
    pub exhausted_pools: HashSet<String>,
    pub blocked_accounts: HashSet<String>,
    pub healthy_endpoints_by_pool: Option<HashMap<String, HashSet<String>>>,
    pub allow_synthetic_track_without_endpoints: bool,
}

/// Resolves an employee cleanly under `(studio_id, workspace_id, employee_id)`:
/// 1. Exact `employee_id` when supplied (matching `studio_id` if given and `workspace_id` or global `NULL`).
/// 2. Unique workspace-scoped match `(role_id, workspace_id[, view_kind])` (`COUNT == 1` only;
///    multiple workspace-scoped matches stay `None` without silent global fallback).
/// 3. Unique global match `(role_id, workspace_id IS NULL[, view_kind])` (`COUNT == 1` only)
///    when zero workspace-scoped candidates exist.
pub(crate) fn find_employee_for_triplet_conn(
    conn: &Connection,
    employee_id: Option<&str>,
    studio_id: Option<&str>,
    workspace_id: &str,
    role_id: &str,
) -> Result<Option<Employee>, RuntimeError> {
    if let Some(eid) = routes::non_empty_trimmed(employee_id) {
        let emp = conn
            .query_row(
                "SELECT * FROM employees WHERE id = ?1",
                [&eid],
                Employee::read,
            )
            .optional()
            .map_err(|e| RuntimeError::Internal(e.to_string()))?;
        return Ok(emp.filter(|e| {
            e.workspace_id.as_deref().is_none_or(|w| w == workspace_id)
                && studio_id.is_none_or(|sid| e.view_kind == sid)
        }));
    }

    let select_all =
        |sql: &str, p: &[&dyn os_db::rusqlite::ToSql]| -> Result<Vec<Employee>, RuntimeError> {
            let mut stmt = conn
                .prepare(sql)
                .map_err(|e| RuntimeError::Internal(e.to_string()))?;
            stmt.query_map(p, Employee::read)
                .map_err(|e| RuntimeError::Internal(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| RuntimeError::Internal(e.to_string()))
        };

    let (mut ws_matches, mut global_matches) = if let Some(sid) = studio_id {
        let ws = select_all(
            "SELECT * FROM employees WHERE view_kind = ?1 AND workspace_id = ?2 AND role_id = ?3",
            &[&sid, &workspace_id, &role_id],
        )?;
        let global = select_all(
            "SELECT * FROM employees WHERE view_kind = ?1 AND workspace_id IS NULL AND role_id = ?2",
            &[&sid, &role_id],
        )?;
        (ws, global)
    } else {
        let ws = select_all(
            "SELECT * FROM employees WHERE workspace_id = ?1 AND role_id = ?2",
            &[&workspace_id, &role_id],
        )?;
        let global = select_all(
            "SELECT * FROM employees WHERE workspace_id IS NULL AND role_id = ?1",
            &[&role_id],
        )?;
        (ws, global)
    };

    if ws_matches.len() == 1 {
        return Ok(Some(ws_matches.remove(0)));
    }
    if ws_matches.len() > 1 {
        return Ok(None);
    }

    Ok((global_matches.len() == 1).then(|| global_matches.remove(0)))
}

#[cfg(test)]
pub(crate) fn find_employee_for_request_conn(
    conn: &Connection,
    employee_id: Option<&str>,
    workspace_id: &str,
    role_id: &str,
) -> Result<Option<Employee>, RuntimeError> {
    find_employee_for_triplet_conn(conn, employee_id, None, workspace_id, role_id)
}

/// Auto-claims a legacy unowned thread (`employee_id IS NULL`) ONLY when there is a single unique
/// employee matching `(studio_id, workspace_id, role_id)`.
pub(crate) fn claim_unowned_thread_if_unique_tx(
    tx: &Transaction<'_>,
    thread: &mut Thread,
) -> Result<Option<String>, os_db::DbError> {
    if thread.employee_id.is_some() {
        return Ok(thread.employee_id.clone());
    }
    let employee_id: Option<String> = tx
        .query_row(
            "SELECT MIN(id) FROM employees
         WHERE view_kind = ?1 AND workspace_id = ?2 AND role_id = ?3 HAVING COUNT(*) = 1",
            params![thread.studio_id, thread.workspace_id, thread.role_id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = employee_id {
        tx.execute(
            "UPDATE threads SET employee_id = ?1 WHERE id = ?2 AND employee_id IS NULL",
            params![id, thread.id],
        )?;
        thread.employee_id = Some(id);
    }
    Ok(thread.employee_id.clone())
}

pub(crate) fn snapshot_endpoints_from_statuses(
    statuses: &[os_pool::EndpointStatus],
) -> (Vec<PoolEndpoint>, HashMap<String, HashSet<String>>) {
    let mut endpoints = Vec::with_capacity(statuses.len());
    let mut healthy: HashMap<String, HashSet<String>> = HashMap::new();
    for st in statuses {
        endpoints.push(st.endpoint.clone());
        let entry = healthy.entry(st.endpoint.pool_id.clone()).or_default();
        // Exclude disabled or fail-closed endpoints from config materialization, while retaining
        // endpoints in transient rate/quota cooldown so the full chain persists and recovers.
        if st.endpoint.enabled && !st.health.is_fail_closed() {
            entry.insert(st.endpoint.id.clone());
        }
    }
    (endpoints, healthy)
}

fn annotate_quota_substitution(
    plan: &mut ResolvedDelegationPlan,
    quota_guards: Option<&QuotaGuardRegistry>,
) {
    let Some(guards) = quota_guards else {
        return;
    };
    if plan.context.substituted_from.is_some() {
        return;
    }
    let primary = match &plan.track {
        ExecutionTrack::Adaptive { pool_chain, .. } => pool_chain.first().map(String::as_str),
        ExecutionTrack::Native { pool_id, .. } | ExecutionTrack::ExternalCli { pool_id, .. } => {
            Some(pool_id.as_str())
        }
    };
    if let Some(primary) = primary
        && let Some(guard) = guards.get(primary)
        && let PoolSelection::FallbackApi { pool_id: fb } = guard.current()
    {
        let next = match &plan.track {
            ExecutionTrack::Adaptive { pool_chain, .. } => pool_chain
                .iter()
                .find(|p| p.as_str() != primary && *p == &fb)
                .or_else(|| pool_chain.iter().find(|p| p.as_str() != primary))
                .cloned(),
            ExecutionTrack::Native { .. } | ExecutionTrack::ExternalCli { .. } => {
                (fb != primary).then_some(fb)
            }
        };
        if let Some(in_chain_next) = next {
            plan.context.substituted_from = Some(format!("↪ 替补 {primary} -> {in_chain_next}"));
        }
    }
}

type HealthyEndpointsByPool = HashMap<String, HashSet<String>>;
type EndpointSnapshot = (Vec<PoolEndpoint>, Option<HealthyEndpointsByPool>);

fn load_endpoints_and_healthy_sync(
    db: &OsDb,
    pool_router: Option<&ManagedPoolRouter>,
) -> Result<EndpointSnapshot, RuntimeError> {
    match pool_router {
        Some(router) => {
            let statuses = router
                .statuses()
                .map_err(|e| RuntimeError::Internal(e.to_string()))?;
            let (endpoints, healthy) = snapshot_endpoints_from_statuses(&statuses);
            Ok((endpoints, Some(healthy)))
        }
        None => {
            let endpoints = crate::catalog::load_pool_endpoints(db, std::path::Path::new("."))
                .map_err(|e| RuntimeError::Internal(e.to_string()))?;
            Ok((endpoints, None))
        }
    }
}

/// Resolves the active 5-layer configuration and pool chain for a delegation request.
pub fn resolve_delegation_plan(
    db: &OsDb,
    pool_router: Option<&ManagedPoolRouter>,
    quota_guards: Option<&QuotaGuardRegistry>,
    req: &DelegationResolveReq,
) -> Result<ResolvedDelegationPlan, RuntimeError> {
    let (endpoints, healthy) = load_endpoints_and_healthy_sync(db, pool_router)?;
    let input = db
        .with_conn(|conn| {
            let parent_thread: Option<Thread> = match req.parent_thread_id.as_deref() {
                Some(tid) if !tid.trim().is_empty() => conn
                    .query_row("SELECT * FROM threads WHERE id = ?1", [tid], Thread::read)
                    .optional()?,
                _ => None,
            };
            cascade::load_config_inputs_conn(
                conn,
                endpoints,
                healthy,
                parent_thread.as_ref(),
                req.employee_id.as_deref(),
                &req.workspace_id,
                &req.studio_id,
                &req.role_id,
                req.pool_id.clone(),
                req.model.clone(),
                req.reasoning_effort.clone(),
                false,
            )
            .map_err(|e| os_db::DbError::InvalidData(e.to_string()))
        })
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;
    let mut plan = resolve_config_from_inputs(&input)?;
    annotate_quota_substitution(&mut plan, quota_guards);
    Ok(plan)
}

/// Canonical thread track resolution using an already-open SQLite connection or transaction.
pub fn resolve_thread_effective_track_tx(
    conn: &Connection,
    endpoints: &[PoolEndpoint],
    healthy_endpoints_by_pool: Option<HashMap<String, HashSet<String>>>,
    quota_guards: Option<&QuotaGuardRegistry>,
    thread_id: &str,
) -> Result<ResolvedDelegationPlan, RuntimeError> {
    let thread = conn
        .query_row(
            "SELECT * FROM threads WHERE id = ?1",
            [thread_id],
            Thread::read,
        )
        .optional()
        .map_err(|e| RuntimeError::Internal(e.to_string()))?
        .ok_or_else(|| RuntimeError::Internal(format!("thread `{thread_id}` not found")))?;

    let input = cascade::load_config_inputs_conn(
        conn,
        endpoints.to_vec(),
        healthy_endpoints_by_pool,
        Some(&thread),
        thread.employee_id.as_deref(),
        &thread.workspace_id,
        &thread.studio_id,
        &thread.role_id,
        None,
        None,
        None,
        true,
    )?;
    let mut plan = resolve_config_from_inputs(&input)?;
    annotate_quota_substitution(&mut plan, quota_guards);
    Ok(plan)
}

/// Resolves the canonical effective execution track for an existing thread (`Thread > Employee > Method > Global`).
pub fn resolve_thread_effective_track(
    db: &OsDb,
    pool_router: Option<&ManagedPoolRouter>,
    quota_guards: Option<&QuotaGuardRegistry>,
    thread_id: &str,
) -> Result<ResolvedDelegationPlan, RuntimeError> {
    let (endpoints, healthy) = load_endpoints_and_healthy_sync(db, pool_router)?;
    db.with_conn(|conn| {
        resolve_thread_effective_track_tx(conn, &endpoints, healthy, quota_guards, thread_id)
            .map_err(|e| os_db::DbError::InvalidData(e.to_string()))
    })
    .map_err(|e| RuntimeError::Internal(e.to_string()))
}
