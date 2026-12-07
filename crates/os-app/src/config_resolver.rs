// Rust guideline compliant 2026-10-09

//! 5-layer orthogonal routing & configuration resolver (`Thread > Employee > Method > Global`)
//! with Model-First pool matching, Read-Only Dominance, `ParamPriority`, `clamp_effort`,
//! `UsagePriority` (`Matrix | Pinned`), `usage_priority_explicit`, and `exclusive_group` `auto_substitute`.

use std::collections::{HashMap, HashSet};

use os_core::OsError;
use os_db::{
    Account, ComboHub, Employee, MethodComboBindingRow, OsDb, Thread,
    rusqlite::{Connection, OptionalExtension},
};
use os_governance::{RoleRoute, SqliteRoleRouteTable, check_account_budget};
use os_pool::{
    CliBackend, EndpointKind, ManagedPoolRouter, PoolEndpoint, PoolSelection, QuotaGuardRegistry,
    ResolvedCliDriver,
};
use os_runtime::{DelegationResolveReq, ExecutionTrack, RuntimeError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dto::{
    MethodComboBinding, ModelCombinationHub, ParamPriority, ResolvedConfigContext,
    RoleCombinationSlot, UsagePriority,
};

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

/// Clamps `requested` reasoning effort onto `EFFORT_LADDER` according to model capabilities.
pub fn clamp_effort(requested: &str, model: &str) -> (String, Option<String>) {
    let norm_req = requested.trim().to_ascii_lowercase();
    let orig_idx = match norm_req.as_str() {
        "max" | "ultra" => EFFORT_LADDER.len(),
        other => match EFFORT_LADDER.iter().position(|level| *level == other) {
            Some(idx) => idx,
            None => return (requested.to_string(), None),
        },
    };

    let lower_model = model.trim().to_ascii_lowercase();
    let (min_idx, max_idx) = if lower_model.contains("mini")
        || lower_model.contains("haiku")
        || lower_model.contains("flash-lite")
        || lower_model.contains("nano")
    {
        (0usize, 3usize) // none..=medium
    } else if lower_model.contains("gpt-5.4")
        || lower_model.contains("o3")
        || lower_model.contains("o4")
    {
        (2usize, 5usize) // low..=xhigh
    } else if lower_model.contains("gpt-5")
        || lower_model.contains("o1")
        || lower_model.contains("claude-3-7")
        || lower_model.contains("claude-4")
        || lower_model.contains("opus")
        || lower_model.contains("sonnet")
        || lower_model.contains("deepseek-r1")
        || lower_model.contains("gemini-2.5")
    {
        (2usize, 4usize) // low..=high
    } else {
        (0usize, 4usize) // none..=high
    };

    let clamped_idx = orig_idx.clamp(min_idx, max_idx);
    let resolved = EFFORT_LADDER[clamped_idx].to_string();
    let notice = (clamped_idx != orig_idx).then(|| {
        format!(
            "clamped reasoning_effort `{}` -> `{resolved}` for model `{model}`",
            requested
        )
    });
    (resolved, notice)
}

fn is_dialogue_endpoint(kind: &EndpointKind) -> bool {
    !matches!(kind, EndpointKind::MediaDriver { .. })
}

fn non_empty_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn wildcard_match(pattern: &str, candidate: &str) -> bool {
    let p = pattern.trim().to_ascii_lowercase();
    let c = candidate.trim().to_ascii_lowercase();
    if p.is_empty() {
        return false;
    }
    if !p.contains('*') {
        return c == p || c.contains(&p);
    }
    let mut parts = p.split('*');
    let Some(first) = parts.next() else {
        return false;
    };
    if !c.starts_with(first) {
        return false;
    }
    let mut rest = &c[first.len()..];
    let remaining: Vec<&str> = parts.collect();
    if let Some((last, middle)) = remaining.split_last() {
        for part in middle {
            if part.is_empty() {
                continue;
            }
            let Some(pos) = rest.find(part) else {
                return false;
            };
            rest = &rest[pos + part.len()..];
        }
        if !last.is_empty() && !rest.ends_with(last) {
            return false;
        }
    }
    true
}

fn is_endpoint_usable_from_inputs(
    ep: &PoolEndpoint,
    healthy_ids: Option<&HashSet<String>>,
    blocked_accounts: &HashSet<String>,
    model_hint: Option<&str>,
) -> bool {
    if !ep.enabled || !is_dialogue_endpoint(&ep.endpoint_kind) {
        return false;
    }
    if let Some(healthy) = healthy_ids
        && !healthy.contains(&ep.id)
    {
        return false;
    }
    if let Some(model) = model_hint
        && !ep.models.is_empty()
        && !ep.models.iter().any(|m| m == model)
    {
        return false;
    }
    if let Some(ResolvedCliDriver {
        account_id: Some(account_id),
        ..
    }) = ep.endpoint_kind.resolve_cli_driver()
        && blocked_accounts.contains(&account_id)
    {
        return false;
    }
    true
}

fn first_usable_endpoint_in_pool_from_inputs<'a>(
    pool_id: &str,
    endpoints: &'a [PoolEndpoint],
    exhausted_pools: &HashSet<String>,
    healthy_endpoints_by_pool: Option<&HashMap<String, HashSet<String>>>,
    blocked_accounts: &HashSet<String>,
    model_hint: Option<&str>,
) -> Option<&'a PoolEndpoint> {
    if exhausted_pools.contains(pool_id) {
        return None;
    }
    let healthy_ids = healthy_endpoints_by_pool.and_then(|map| map.get(pool_id));
    endpoints.iter().find(|ep| {
        ep.pool_id == pool_id
            && is_endpoint_usable_from_inputs(ep, healthy_ids, blocked_accounts, model_hint)
    })
}

fn first_usable_endpoint_from_inputs<'a>(
    pool_chain: &[String],
    endpoints: &'a [PoolEndpoint],
    exhausted_pools: &HashSet<String>,
    healthy_endpoints_by_pool: Option<&HashMap<String, HashSet<String>>>,
    blocked_accounts: &HashSet<String>,
    model_hint: Option<&str>,
) -> Option<&'a PoolEndpoint> {
    pool_chain.iter().find_map(|pool_id| {
        first_usable_endpoint_in_pool_from_inputs(
            pool_id,
            endpoints,
            exhausted_pools,
            healthy_endpoints_by_pool,
            blocked_accounts,
            model_hint,
        )
    })
}

fn is_endpoint_usable(
    db: &OsDb,
    ep: &PoolEndpoint,
    healthy_ids: Option<&HashSet<String>>,
    model_hint: Option<&str>,
) -> bool {
    if !ep.enabled || !is_dialogue_endpoint(&ep.endpoint_kind) {
        return false;
    }
    if let Some(healthy) = healthy_ids
        && !healthy.contains(&ep.id)
    {
        return false;
    }
    if let Some(model) = model_hint
        && !ep.models.is_empty()
        && !ep.models.iter().any(|m| m == model)
    {
        return false;
    }
    if let Some(ResolvedCliDriver {
        account_id: Some(account_id),
        ..
    }) = ep.endpoint_kind.resolve_cli_driver()
        && !matches!(
            check_account_budget(db, &account_id),
            Ok(()) | Err(OsError::NotFound(_))
        )
    {
        return false;
    }
    true
}

fn first_usable_endpoint_in_pool<'a>(
    db: &OsDb,
    pool_id: &str,
    endpoints: &'a [PoolEndpoint],
    pool_router: Option<&ManagedPoolRouter>,
    quota_guards: Option<&QuotaGuardRegistry>,
    model_hint: Option<&str>,
) -> Option<&'a PoolEndpoint> {
    if let Some(guards) = quota_guards
        && let Some(guard) = guards.get(pool_id)
        && matches!(guard.current(), PoolSelection::FallbackApi { .. })
    {
        return None;
    }

    let healthy_ids: Option<HashSet<String>> = pool_router.and_then(|router| {
        router
            .available_endpoint_ids(pool_id)
            .ok()
            .map(|ids| ids.into_iter().collect())
    });

    endpoints.iter().find(|ep| {
        ep.pool_id == pool_id && is_endpoint_usable(db, ep, healthy_ids.as_ref(), model_hint)
    })
}

fn is_pool_usable(
    db: &OsDb,
    pool_id: &str,
    endpoints: &[PoolEndpoint],
    pool_router: Option<&ManagedPoolRouter>,
    quota_guards: Option<&QuotaGuardRegistry>,
    model_hint: Option<&str>,
) -> bool {
    first_usable_endpoint_in_pool(
        db,
        pool_id,
        endpoints,
        pool_router,
        quota_guards,
        model_hint,
    )
    .is_some()
}

/// Model-First & protocol-compatible pool chain builder without hardcoded model or pool constants.
#[expect(
    clippy::too_many_arguments,
    reason = "preserving existing public 8-argument resolve_route signature"
)]
pub fn resolve_route(
    db: &OsDb,
    preferred_pools: &[String],
    fallback_pools: &[String],
    target_model: Option<&str>,
    endpoints: &[PoolEndpoint],
    pool_router: Option<&ManagedPoolRouter>,
    quota_guards: Option<&QuotaGuardRegistry>,
    allow_substitute: bool,
) -> (Vec<String>, Option<String>) {
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    let mut substituted_from = None;
    let first_preferred = preferred_pools
        .iter()
        .map(|p| p.trim())
        .find(|p| !p.is_empty());

    for pool in preferred_pools.iter().chain(fallback_pools.iter()) {
        let trimmed = pool.trim();
        if trimmed.is_empty() || seen.contains(trimmed) {
            continue;
        }
        if is_pool_usable(
            db,
            trimmed,
            endpoints,
            pool_router,
            quota_guards,
            target_model,
        ) {
            seen.insert(trimmed.to_string());
            if let Some(orig) = first_preferred
                && ordered.is_empty()
                && !preferred_pools.iter().any(|p| p.trim() == trimmed)
                && allow_substitute
            {
                substituted_from = Some(format!("↪ 替补 {orig} -> {trimmed}"));
            }
            ordered.push(trimmed.to_string());
        }
    }

    // Sibling / fallback pools supporting another model when `allow_substitute` is enabled.
    if ordered.is_empty() && allow_substitute {
        for pool in fallback_pools {
            let trimmed = pool.trim();
            if trimmed.is_empty() || seen.contains(trimmed) {
                continue;
            }
            if is_pool_usable(db, trimmed, endpoints, pool_router, quota_guards, None) {
                seen.insert(trimmed.to_string());
                if let Some(orig) = first_preferred
                    && substituted_from.is_none()
                {
                    substituted_from = Some(format!("↪ 替补 {orig} -> {trimmed}"));
                }
                ordered.push(trimmed.to_string());
            }
        }
    }

    // Model-First expansion: if requested pools cannot serve `target_model`, scan live dialogue pools.
    if ordered.is_empty()
        && let Some(model) = target_model
    {
        for ep in endpoints {
            if !ep.enabled || !is_dialogue_endpoint(&ep.endpoint_kind) || seen.contains(&ep.pool_id)
            {
                continue;
            }
            if !ep.models.is_empty()
                && ep.models.iter().any(|m| m == model)
                && is_pool_usable(
                    db,
                    &ep.pool_id,
                    endpoints,
                    pool_router,
                    quota_guards,
                    Some(model),
                )
            {
                seen.insert(ep.pool_id.clone());
                if let Some(orig) = first_preferred
                    && allow_substitute
                    && substituted_from.is_none()
                {
                    substituted_from = Some(format!("↪ 替补 {orig} -> {}", ep.pool_id));
                }
                ordered.push(ep.pool_id.clone());
            }
        }
    }

    // Final model-agnostic healthy fallback across any enabled dialogue pool if `allow_substitute`.
    if ordered.is_empty() && allow_substitute {
        for ep in endpoints {
            if ep.enabled
                && is_dialogue_endpoint(&ep.endpoint_kind)
                && !seen.contains(&ep.pool_id)
                && is_pool_usable(db, &ep.pool_id, endpoints, pool_router, quota_guards, None)
            {
                seen.insert(ep.pool_id.clone());
                if let Some(orig) = first_preferred
                    && substituted_from.is_none()
                {
                    substituted_from = Some(format!("↪ 替补 {orig} -> {}", ep.pool_id));
                }
                ordered.push(ep.pool_id.clone());
            }
        }
    }

    (ordered, substituted_from)
}

#[expect(
    clippy::too_many_arguments,
    reason = "pure mirror of resolve_route over preloaded snapshots"
)]
fn resolve_route_from_inputs(
    preferred_pools: &[String],
    fallback_pools: &[String],
    target_model: Option<&str>,
    endpoints: &[PoolEndpoint],
    exhausted_pools: &HashSet<String>,
    healthy_endpoints_by_pool: Option<&HashMap<String, HashSet<String>>>,
    blocked_accounts: &HashSet<String>,
    allow_substitute: bool,
    locked_pinned: bool,
) -> (Vec<String>, Option<String>) {
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    let mut substituted_from = None;
    let first_preferred = preferred_pools
        .iter()
        .map(|p| p.trim())
        .find(|p| !p.is_empty());

    let candidate_iter: Vec<String> = if locked_pinned {
        preferred_pools.to_vec()
    } else {
        preferred_pools
            .iter()
            .chain(fallback_pools.iter())
            .cloned()
            .collect()
    };

    for pool in &candidate_iter {
        let trimmed = pool.trim();
        if trimmed.is_empty() || seen.contains(trimmed) {
            continue;
        }
        if first_usable_endpoint_in_pool_from_inputs(
            trimmed,
            endpoints,
            exhausted_pools,
            healthy_endpoints_by_pool,
            blocked_accounts,
            target_model,
        )
        .is_some()
        {
            seen.insert(trimmed.to_string());
            if let Some(orig) = first_preferred
                && ordered.is_empty()
                && !preferred_pools.iter().any(|p| p.trim() == trimmed)
                && allow_substitute
            {
                substituted_from = Some(format!("↪ 替补 {orig} -> {trimmed}"));
            }
            ordered.push(trimmed.to_string());
        }
    }

    if locked_pinned {
        // Under Pinned(A), never allow fallback pools or cross-pool Model-First expansion.
        if ordered.is_empty() {
            for pool in preferred_pools {
                let trimmed = pool.trim();
                if trimmed.is_empty() || seen.contains(trimmed) {
                    continue;
                }
                if first_usable_endpoint_in_pool_from_inputs(
                    trimmed,
                    endpoints,
                    exhausted_pools,
                    healthy_endpoints_by_pool,
                    blocked_accounts,
                    None,
                )
                .is_some()
                {
                    seen.insert(trimmed.to_string());
                    ordered.push(trimmed.to_string());
                }
            }
        }
        return (ordered, None);
    }

    if ordered.is_empty() && allow_substitute {
        for pool in fallback_pools {
            let trimmed = pool.trim();
            if trimmed.is_empty() || seen.contains(trimmed) {
                continue;
            }
            if first_usable_endpoint_in_pool_from_inputs(
                trimmed,
                endpoints,
                exhausted_pools,
                healthy_endpoints_by_pool,
                blocked_accounts,
                None,
            )
            .is_some()
            {
                seen.insert(trimmed.to_string());
                if let Some(orig) = first_preferred
                    && substituted_from.is_none()
                {
                    substituted_from = Some(format!("↪ 替补 {orig} -> {trimmed}"));
                }
                ordered.push(trimmed.to_string());
            }
        }
    }

    if ordered.is_empty()
        && let Some(model) = target_model
    {
        for ep in endpoints {
            if !ep.enabled || !is_dialogue_endpoint(&ep.endpoint_kind) || seen.contains(&ep.pool_id)
            {
                continue;
            }
            if !ep.models.is_empty()
                && ep.models.iter().any(|m| m == model)
                && first_usable_endpoint_in_pool_from_inputs(
                    &ep.pool_id,
                    endpoints,
                    exhausted_pools,
                    healthy_endpoints_by_pool,
                    blocked_accounts,
                    Some(model),
                )
                .is_some()
            {
                seen.insert(ep.pool_id.clone());
                if let Some(orig) = first_preferred
                    && allow_substitute
                    && substituted_from.is_none()
                {
                    substituted_from = Some(format!("↪ 替补 {orig} -> {}", ep.pool_id));
                }
                ordered.push(ep.pool_id.clone());
            }
        }
    }

    if ordered.is_empty() && allow_substitute {
        for ep in endpoints {
            if ep.enabled
                && is_dialogue_endpoint(&ep.endpoint_kind)
                && !seen.contains(&ep.pool_id)
                && first_usable_endpoint_in_pool_from_inputs(
                    &ep.pool_id,
                    endpoints,
                    exhausted_pools,
                    healthy_endpoints_by_pool,
                    blocked_accounts,
                    None,
                )
                .is_some()
            {
                seen.insert(ep.pool_id.clone());
                if let Some(orig) = first_preferred
                    && substituted_from.is_none()
                {
                    substituted_from = Some(format!("↪ 替补 {orig} -> {}", ep.pool_id));
                }
                ordered.push(ep.pool_id.clone());
            }
        }
    }

    (ordered, substituted_from)
}

fn load_auto_substitute_flag_conn(conn: &Connection) -> Result<bool, RuntimeError> {
    let flag: Option<i64> = conn
        .query_row(
            "SELECT auto_substitute FROM execution_guardrails WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;
    Ok(flag.unwrap_or(1) != 0)
}

/// Resolves an employee for a thread/delegation request cleanly without cross-workspace leakage:
/// 1. Exact `employee_id` when supplied (must belong to `workspace_id` or be global `NULL`).
/// 2. Workspace-scoped match `(role_id, workspace_id)`.
/// 3. Explicit global match `(role_id, workspace_id IS NULL)` only.
pub(crate) fn find_employee_for_request_conn(
    conn: &Connection,
    employee_id: Option<&str>,
    workspace_id: &str,
    role_id: &str,
) -> Result<Option<Employee>, RuntimeError> {
    if let Some(eid) = non_empty_trimmed(employee_id) {
        let emp = conn
            .query_row(
                "SELECT * FROM employees WHERE id = ?1",
                [&eid],
                Employee::read,
            )
            .optional()
            .map_err(|e| RuntimeError::Internal(e.to_string()))?;
        return Ok(emp.filter(|e| e.workspace_id.as_deref().is_none_or(|w| w == workspace_id)));
    }

    let scoped = conn
        .query_row(
            "SELECT * FROM employees
             WHERE role_id = ?1 AND workspace_id = ?2
             ORDER BY sort_order ASC, created_at_ms ASC, id ASC
             LIMIT 1",
            (role_id, workspace_id),
            Employee::read,
        )
        .optional()
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;
    if scoped.is_some() {
        return Ok(scoped);
    }

    conn.query_row(
        "SELECT * FROM employees
         WHERE role_id = ?1 AND workspace_id IS NULL
         ORDER BY sort_order ASC, created_at_ms ASC, id ASC
         LIMIT 1",
        [role_id],
        Employee::read,
    )
    .optional()
    .map_err(|e| RuntimeError::Internal(e.to_string()))
}

fn find_project_method_id_conn(
    conn: &Connection,
    workspace_id: &str,
) -> Result<Option<String>, RuntimeError> {
    let row: Option<Option<String>> = conn
        .query_row(
            "SELECT method_id FROM workflows WHERE workspace_id = ?1",
            [workspace_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;
    Ok(row.flatten())
}

fn parse_hub_track(hub: &ComboHub) -> Result<Option<ExecutionTrack>, RuntimeError> {
    let val: Value = serde_json::from_str(&hub.primary_track_json).map_err(|e| {
        RuntimeError::Internal(format!(
            "corrupt combo_hub `{}` primary_track_json: {e}",
            hub.id
        ))
    })?;
    if val.is_null() {
        return Ok(None);
    }
    serde_json::from_value(val).map(Some).map_err(|e| {
        RuntimeError::Internal(format!("invalid combo_hub `{}` primary_track: {e}", hub.id))
    })
}

fn parse_hub_slots(hub: &ComboHub) -> Result<Vec<RoleCombinationSlot>, RuntimeError> {
    serde_json::from_str(&hub.step_assignments_json).map_err(|e| {
        RuntimeError::Internal(format!(
            "corrupt combo_hub `{}` step_assignments_json: {e}",
            hub.id
        ))
    })
}

fn extract_track_model_effort(
    track: &ExecutionTrack,
) -> (
    Option<String>,
    Option<String>,
    Vec<String>,
    Option<CliBackend>,
) {
    match track {
        ExecutionTrack::Native {
            pool_id,
            model,
            reasoning_effort,
        } => (
            (!model.is_empty()).then(|| model.clone()),
            reasoning_effort.clone(),
            vec![pool_id.clone()],
            None,
        ),
        ExecutionTrack::ExternalCli {
            backend,
            pool_id,
            model,
            reasoning_effort,
        } => (
            model.clone(),
            reasoning_effort.clone(),
            vec![pool_id.clone()],
            Some(backend.clone()),
        ),
        ExecutionTrack::Adaptive {
            pool_chain,
            model,
            reasoning_effort,
            preferred_cli_backend,
        } => (
            model.clone(),
            reasoning_effort.clone(),
            pool_chain.clone(),
            preferred_cli_backend.clone(),
        ),
    }
}

fn apply_model_effort_to_track(
    template: ExecutionTrack,
    model: Option<String>,
    effort: Option<String>,
    forced_pool_id: Option<&str>,
) -> ExecutionTrack {
    match template {
        ExecutionTrack::Native {
            pool_id,
            model: prev_model,
            reasoning_effort: prev_effort,
        } => ExecutionTrack::Native {
            pool_id: forced_pool_id.map(ToString::to_string).unwrap_or(pool_id),
            model: model.unwrap_or(prev_model),
            reasoning_effort: effort.or(prev_effort),
        },
        ExecutionTrack::ExternalCli {
            backend,
            pool_id,
            model: prev_model,
            reasoning_effort: prev_effort,
        } => ExecutionTrack::ExternalCli {
            backend,
            pool_id: forced_pool_id.map(ToString::to_string).unwrap_or(pool_id),
            model: model.or(prev_model),
            reasoning_effort: effort.or(prev_effort),
        },
        ExecutionTrack::Adaptive {
            pool_chain,
            model: prev_model,
            reasoning_effort: prev_effort,
            preferred_cli_backend,
        } => {
            if let Some(pid) = forced_pool_id {
                if let Some(backend) = preferred_cli_backend {
                    ExecutionTrack::ExternalCli {
                        backend,
                        pool_id: pid.to_string(),
                        model: model.or(prev_model),
                        reasoning_effort: effort.or(prev_effort),
                    }
                } else {
                    ExecutionTrack::Native {
                        pool_id: pid.to_string(),
                        model: model.or(prev_model).unwrap_or_default(),
                        reasoning_effort: effort.or(prev_effort),
                    }
                }
            } else {
                ExecutionTrack::Adaptive {
                    pool_chain,
                    model: model.or(prev_model),
                    reasoning_effort: effort.or(prev_effort),
                    preferred_cli_backend,
                }
            }
        }
    }
}

fn synthetic_pinned_track(
    pinned_pool_id: &str,
    existing_track: Option<&ExecutionTrack>,
    selected_model: Option<String>,
    raw_effort: Option<String>,
) -> (ExecutionTrack, Option<String>) {
    let existing_model = existing_track.and_then(|t| extract_track_model_effort(t).0);
    let existing_effort = existing_track.and_then(|t| extract_track_model_effort(t).1);
    let model = selected_model.or(existing_model);
    let raw_eff = raw_effort.or(existing_effort);
    let (eff, clamped) = match (raw_eff, model.as_deref()) {
        (Some(e), Some(m)) => {
            let (c, note) = clamp_effort(&e, m);
            (Some(c), note)
        }
        (other, _) => (other, None),
    };
    let track = match existing_track {
        Some(ExecutionTrack::ExternalCli { backend, .. }) => ExecutionTrack::ExternalCli {
            backend: backend.clone(),
            pool_id: pinned_pool_id.to_string(),
            model,
            reasoning_effort: eff,
        },
        Some(ExecutionTrack::Adaptive {
            preferred_cli_backend: Some(backend),
            ..
        }) => ExecutionTrack::ExternalCli {
            backend: backend.clone(),
            pool_id: pinned_pool_id.to_string(),
            model,
            reasoning_effort: eff,
        },
        _ => ExecutionTrack::Native {
            pool_id: pinned_pool_id.to_string(),
            model: model.unwrap_or_default(),
            reasoning_effort: eff,
        },
    };
    (track, clamped)
}

/// Pure 5-layer configuration & route arbitration (`Thread > Employee > Method > RoleRoute > Global`).
pub fn resolve_config_from_inputs(
    input: &ConfigResolutionInput,
) -> Result<ResolvedDelegationPlan, RuntimeError> {
    let employee_id = input.employee.as_ref().and_then(|e| e.id.clone());
    let employee_hub = input
        .employee
        .as_ref()
        .map(|e| e.model_hub.clone())
        .unwrap_or_default();

    let method_id = input
        .employee
        .as_ref()
        .and_then(|e| e.method_id.clone())
        .or_else(|| input.project_method_id.clone());
    let method_hub_id = method_id.as_deref().and_then(|mid| {
        input
            .method_bindings
            .iter()
            .filter(|b| b.method_id == mid)
            .min_by_key(|b| (!b.is_recommended, b.sort_order, &b.combo_hub_id))
            .map(|b| b.combo_hub_id.clone())
    });

    // Layer 1-4 independent resolution for `combo_hub_id`: Thread > Employee > Method > Global.
    let hub_candidates: Vec<(&str, String)> = [
        input
            .thread
            .as_ref()
            .and_then(|t| non_empty_trimmed(t.combo_hub_id.as_deref()))
            .map(|id| ("thread", id)),
        input
            .employee
            .as_ref()
            .and_then(|e| non_empty_trimmed(e.combo_hub_id.as_deref()))
            .map(|id| ("employee", id)),
        method_hub_id.map(|id| ("method", id)),
    ]
    .into_iter()
    .flatten()
    .collect();

    let mut active_hub: Option<&ConfigComboHubInput> = None;
    let mut combo_hub_source = "global".to_string();
    let mut missing_combo_hub: Option<String> = None;
    for (source, cid) in &hub_candidates {
        if let Some(hub) = input.combo_hubs.iter().find(|h| h.id == *cid) {
            active_hub = Some(hub);
            combo_hub_source = (*source).to_string();
            break;
        } else if missing_combo_hub.is_none() {
            missing_combo_hub = Some(cid.clone());
        }
    }
    if missing_combo_hub.is_none() {
        missing_combo_hub = input
            .thread
            .as_ref()
            .and_then(|t| non_empty_trimmed(t.missing_combo_hub.as_deref()))
            .or_else(|| {
                input
                    .employee
                    .as_ref()
                    .and_then(|e| non_empty_trimmed(e.missing_combo_hub.as_deref()))
            });
    }

    // Independent Layer 5 `usage_priority` & `pinned_pool_id`: Thread > Employee > Global.
    let thread_pinned_col = input
        .thread
        .as_ref()
        .and_then(|t| non_empty_trimmed(t.pinned_pool_id.as_deref()));
    let (usage_priority, usage_priority_source) = match &input.thread {
        Some(t) => match &t.usage_priority {
            UsagePriority::Pinned { pool_id } if !pool_id.trim().is_empty() => (
                UsagePriority::Pinned {
                    pool_id: pool_id.trim().to_string(),
                },
                "thread".to_string(),
            ),
            _ if thread_pinned_col.is_some() => (
                UsagePriority::Pinned {
                    pool_id: thread_pinned_col.clone().unwrap_or_default(),
                },
                "thread".to_string(),
            ),
            UsagePriority::Matrix if t.usage_priority_explicit => {
                (UsagePriority::Matrix, "thread".to_string())
            }
            UsagePriority::Matrix | UsagePriority::Pinned { .. } => {
                match &employee_hub.usage_priority {
                    UsagePriority::Pinned { pool_id } if !pool_id.trim().is_empty() => (
                        UsagePriority::Pinned {
                            pool_id: pool_id.trim().to_string(),
                        },
                        "employee".to_string(),
                    ),
                    _ => (UsagePriority::Matrix, "global".to_string()),
                }
            }
        },
        None => match &employee_hub.usage_priority {
            UsagePriority::Pinned { pool_id } if !pool_id.trim().is_empty() => (
                UsagePriority::Pinned {
                    pool_id: pool_id.trim().to_string(),
                },
                "employee".to_string(),
            ),
            _ => (UsagePriority::Matrix, "global".to_string()),
        },
    };

    let (pinned_pool_id, pinned_account_source) = if let Some(pid) = thread_pinned_col {
        (Some(pid), "thread".to_string())
    } else if let UsagePriority::Pinned { ref pool_id } = usage_priority {
        (Some(pool_id.clone()), usage_priority_source.clone())
    } else {
        (None, "global".to_string())
    };

    // Locate slot matching `request.role_id`.
    let emp_slots = &employee_hub.step_assignments;
    let all_slots: Vec<&RoleCombinationSlot> = match active_hub {
        Some(h) if !h.step_assignments.is_empty() => h.step_assignments.iter().collect(),
        _ => emp_slots.iter().collect(),
    };
    let slot = all_slots
        .iter()
        .copied()
        .find(|s| s.role_id == input.request.role_id);

    let hub_track = active_hub
        .and_then(|h| h.primary_track.clone())
        .or_else(|| employee_hub.primary_track.clone());
    let param_priority = active_hub
        .map(|h| h.param_priority)
        .unwrap_or(employee_hub.param_priority);

    let mut overrides_applied = Vec::new();
    let is_read_only = matches!(
        input.request.role_id.as_str(),
        "auditor" | "reviewer" | "code_reviewer" | "researcher" | "qa" | "qa_auditor"
    ) || slot.is_some_and(|s| s.lock_model);

    let (panel_model, panel_effort, panel_pools, preferred_cli) = hub_track
        .as_ref()
        .map(extract_track_model_effort)
        .unwrap_or((None, None, Vec::new(), None));
    let panel_model = non_empty_trimmed(panel_model.as_deref());
    let panel_effort = non_empty_trimmed(panel_effort.as_deref());
    let slot_model = slot.and_then(|s| non_empty_trimmed(s.model.as_deref()));
    let slot_effort = slot.and_then(|s| non_empty_trimmed(s.reasoning_effort.as_deref()));
    let call_model = non_empty_trimmed(input.request.model.as_deref());
    let call_effort = non_empty_trimmed(input.request.reasoning_effort.as_deref());

    let (selected_model, raw_effort) = if is_read_only {
        overrides_applied.push("read_only_dominance".to_string());
        (
            slot_model.or(panel_model).or(call_model),
            slot_effort.or(panel_effort).or(call_effort),
        )
    } else {
        match param_priority {
            ParamPriority::Panel => {
                if panel_model.is_some() || panel_effort.is_some() {
                    overrides_applied.push("param_priority:panel".to_string());
                }
                (
                    panel_model.or(slot_model).or(call_model),
                    panel_effort.or(slot_effort).or(call_effort),
                )
            }
            ParamPriority::Role => {
                if slot_model.is_some() || slot_effort.is_some() {
                    overrides_applied.push("param_priority:role".to_string());
                }
                (
                    slot_model.or(call_model).or(panel_model),
                    slot_effort.or(call_effort).or(panel_effort),
                )
            }
            ParamPriority::Call => {
                if call_model.is_some() || call_effort.is_some() {
                    overrides_applied.push("param_priority:call".to_string());
                }
                (
                    call_model.or(slot_model).or(panel_model),
                    call_effort.or(slot_effort).or(panel_effort),
                )
            }
        }
    };

    let locked_pinned = pinned_pool_id.is_some();
    let mut preferred_pools = Vec::new();
    let mut fallback_pools = Vec::new();

    if let Some(ref pinned) = pinned_pool_id {
        // A-P0-01: Pinned(A) strictly locks routing to pool `A` and forbids B / fallbacks.
        preferred_pools.push(pinned.clone());
    } else {
        if let Some(pool) = non_empty_trimmed(input.request.pool_id.as_deref()) {
            preferred_pools.push(pool);
        }
        if let Some(s) = slot {
            if !s.primary_pool_id.trim().is_empty() {
                preferred_pools.push(s.primary_pool_id.trim().to_string());
            }
            fallback_pools.extend(s.fallback_pool_ids.iter().cloned());
            if let Some(ref group) = s.exclusive_group {
                let mut siblings: Vec<&RoleCombinationSlot> = all_slots
                    .iter()
                    .copied()
                    .filter(|other| {
                        other.role_id != s.role_id
                            && other.exclusive_group.as_deref() == Some(group)
                    })
                    .collect();
                siblings.sort_by_key(|other| std::cmp::Reverse(other.priority));
                for sib in siblings {
                    if !sib.primary_pool_id.trim().is_empty() {
                        fallback_pools.push(sib.primary_pool_id.trim().to_string());
                    }
                    fallback_pools.extend(sib.fallback_pool_ids.iter().cloned());
                }
            }
        }
        preferred_pools.extend(panel_pools);
        if let Some(ref route) = input.role_route {
            if !route.primary_pool_id.is_empty() {
                preferred_pools.push(route.primary_pool_id.clone());
            }
            fallback_pools.extend(route.fallback_pool_ids.iter().cloned());
        }
    }

    let allow_sub = if locked_pinned {
        false
    } else {
        slot.map_or(input.global_auto_substitute, |s| {
            s.auto_substitute || input.global_auto_substitute
        })
    };

    let (pool_chain, substituted_from) = resolve_route_from_inputs(
        &preferred_pools,
        &fallback_pools,
        selected_model.as_deref(),
        &input.endpoints,
        &input.exhausted_pools,
        input.healthy_endpoints_by_pool.as_ref(),
        &input.blocked_accounts,
        allow_sub,
        locked_pinned,
    );

    if pool_chain.is_empty() {
        if input.allow_synthetic_track_without_endpoints {
            if let Some(ref pinned) = pinned_pool_id {
                let existing = input
                    .thread
                    .as_ref()
                    .and_then(|t| t.existing_track.as_ref());
                let (track, clamped_effort) =
                    synthetic_pinned_track(pinned, existing, selected_model, raw_effort);
                return Ok(ResolvedDelegationPlan {
                    track,
                    context: ResolvedConfigContext {
                        combo_hub_id: active_hub.map(|h| h.id.clone()),
                        combo_hub_source,
                        usage_priority_source,
                        pinned_account_source,
                        missing_combo_hub,
                        overrides_applied,
                        substituted_from: None,
                        clamped_effort,
                    },
                    employee_id,
                });
            }
            if let Some(template) =
                hub_track.or_else(|| input.thread.as_ref().and_then(|t| t.existing_track.clone()))
            {
                let tmpl_model = extract_track_model_effort(&template).0;
                let tmpl_effort = extract_track_model_effort(&template).1;
                let final_model = selected_model.or(tmpl_model);
                let final_raw_effort = raw_effort.or(tmpl_effort);
                let (effective_effort, clamped_effort) =
                    match (final_raw_effort, final_model.as_deref()) {
                        (Some(eff), Some(m)) => {
                            let (clamped, note) = clamp_effort(&eff, m);
                            (Some(clamped), note)
                        }
                        (other, _) => (other, None),
                    };
                let track =
                    apply_model_effort_to_track(template, final_model, effective_effort, None);
                return Ok(ResolvedDelegationPlan {
                    track,
                    context: ResolvedConfigContext {
                        combo_hub_id: active_hub.map(|h| h.id.clone()),
                        combo_hub_source,
                        usage_priority_source,
                        pinned_account_source,
                        missing_combo_hub,
                        overrides_applied,
                        substituted_from: None,
                        clamped_effort,
                    },
                    employee_id,
                });
            }
        }
        let missing_hint = preferred_pools
            .first()
            .cloned()
            .unwrap_or_else(|| input.request.role_id.clone());
        return Err(RuntimeError::Internal(format!(
            "no healthy dialogue endpoint available for `{missing_hint}`"
        )));
    }

    let first_ep = first_usable_endpoint_from_inputs(
        &pool_chain,
        &input.endpoints,
        &input.exhausted_pools,
        input.healthy_endpoints_by_pool.as_ref(),
        &input.blocked_accounts,
        selected_model.as_deref(),
    )
    .or_else(|| {
        first_usable_endpoint_from_inputs(
            &pool_chain,
            &input.endpoints,
            &input.exhausted_pools,
            input.healthy_endpoints_by_pool.as_ref(),
            &input.blocked_accounts,
            None,
        )
    })
    .ok_or_else(|| {
        RuntimeError::Internal(format!(
            "no enabled dialogue endpoint available in pools {:?}",
            pool_chain
        ))
    })?;

    let effective_model = match selected_model {
        Some(m) if first_ep.models.is_empty() || first_ep.models.iter().any(|item| item == &m) => {
            Some(m)
        }
        Some(m) if substituted_from.is_some() => slot
            .and_then(|s| {
                first_ep.models.iter().find(|cand| {
                    s.preferred_patterns
                        .iter()
                        .any(|pat| wildcard_match(pat, cand))
                })
            })
            .cloned()
            .or_else(|| first_ep.models.first().cloned())
            .or(Some(m)),
        Some(m) => Some(m),
        None => first_ep.models.first().cloned(),
    };
    let (effective_effort, clamped_effort) = match (raw_effort, effective_model.as_deref()) {
        (Some(eff), Some(m)) => {
            let (clamped, note) = clamp_effort(&eff, m);
            (Some(clamped), note)
        }
        (other, _) => (other, None),
    };

    let track = if pool_chain.len() > 1 {
        ExecutionTrack::Adaptive {
            pool_chain: pool_chain.clone(),
            model: effective_model,
            reasoning_effort: effective_effort,
            preferred_cli_backend: preferred_cli,
        }
    } else {
        let pool_id = pool_chain[0].clone();
        match &first_ep.endpoint_kind {
            EndpointKind::LlmApi { .. } => ExecutionTrack::Native {
                pool_id,
                model: effective_model.unwrap_or_default(),
                reasoning_effort: effective_effort,
            },
            EndpointKind::CliOAuth { backend, .. } => ExecutionTrack::ExternalCli {
                backend: backend.clone(),
                pool_id,
                model: effective_model,
                reasoning_effort: effective_effort,
            },
            EndpointKind::CliDriver { driver_id, .. } => ExecutionTrack::ExternalCli {
                backend: CliBackend::from_driver_id(driver_id),
                pool_id,
                model: effective_model,
                reasoning_effort: effective_effort,
            },
            EndpointKind::MediaDriver { .. } => {
                return Err(RuntimeError::Internal(
                    "delegation requires an LLM or CLI endpoint".into(),
                ));
            }
        }
    };

    Ok(ResolvedDelegationPlan {
        track,
        context: ResolvedConfigContext {
            combo_hub_id: active_hub.map(|h| h.id.clone()),
            combo_hub_source,
            usage_priority_source,
            pinned_account_source,
            missing_combo_hub,
            overrides_applied,
            substituted_from,
            clamped_effort,
        },
        employee_id,
    })
}

fn is_account_blocked_conn(conn: &Connection, account_id: &str) -> Result<bool, RuntimeError> {
    let row = conn
        .query_row(
            "SELECT * FROM accounts WHERE account_id = ?1",
            [account_id],
            Account::read,
        )
        .optional()
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;
    let Some(account) = row else {
        return Ok(false);
    };
    Ok(account.circuit_broken
        || account
            .budget_limit_reason(account.spent_today_usd, account.spent_month_usd)
            .is_some())
}

pub(crate) fn preload_healthy_endpoints(
    endpoints: &[PoolEndpoint],
    pool_router: Option<&ManagedPoolRouter>,
) -> Result<Option<HashMap<String, HashSet<String>>>, RuntimeError> {
    let Some(router) = pool_router else {
        return Ok(None);
    };
    let mut map = HashMap::new();
    for ep in endpoints {
        if !map.contains_key(&ep.pool_id) {
            let ids = router
                .available_endpoint_ids(&ep.pool_id)
                .map_err(|e| RuntimeError::Internal(e.to_string()))?;
            map.insert(ep.pool_id.clone(), ids.into_iter().collect());
        }
    }
    Ok(Some(map))
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal snapshot assembler from an open SQLite connection/transaction"
)]
fn load_config_inputs_conn(
    conn: &Connection,
    endpoints: Vec<PoolEndpoint>,
    healthy_endpoints_by_pool: Option<HashMap<String, HashSet<String>>>,
    quota_guards: Option<&QuotaGuardRegistry>,
    thread_row: Option<&Thread>,
    employee_id: Option<&str>,
    workspace_id: &str,
    studio_id: &str,
    role_id: &str,
    pool_id: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    allow_synthetic_track_without_endpoints: bool,
) -> Result<ConfigResolutionInput, RuntimeError> {
    let global_auto_substitute = load_auto_substitute_flag_conn(conn)?;
    let employee = find_employee_for_request_conn(conn, employee_id, workspace_id, role_id)?;
    let employee_hub: ModelCombinationHub = match employee.as_ref() {
        Some(e) => serde_json::from_str(&e.model_hub_json).map_err(|err| {
            RuntimeError::Internal(format!("corrupt employee `{}` model_hub_json: {err}", e.id))
        })?,
        None => ModelCombinationHub::default(),
    };

    let project_method_id = find_project_method_id_conn(conn, workspace_id)?;
    let method_bindings: Vec<MethodComboBinding> = {
        let mut stmt = conn
            .prepare(
                "SELECT method_id, combo_hub_id, is_recommended, sort_order
                 FROM method_combo_bindings
                 ORDER BY method_id ASC, sort_order ASC, combo_hub_id ASC",
            )
            .map_err(|e| RuntimeError::Internal(e.to_string()))?;
        let rows = stmt
            .query_map([], MethodComboBindingRow::read)
            .map_err(|e| RuntimeError::Internal(e.to_string()))?;
        let mut items = Vec::new();
        for row in rows {
            let r = row.map_err(|e| RuntimeError::Internal(e.to_string()))?;
            items.push(MethodComboBinding {
                method_id: r.method_id,
                combo_hub_id: r.combo_hub_id,
                is_recommended: r.is_recommended,
                sort_order: i32::try_from(r.sort_order).unwrap_or(0),
            });
        }
        items
    };

    let combo_hubs: Vec<ConfigComboHubInput> = {
        let mut stmt = conn
            .prepare("SELECT * FROM combo_hubs ORDER BY is_builtin DESC, name ASC, id ASC")
            .map_err(|e| RuntimeError::Internal(e.to_string()))?;
        let rows = stmt
            .query_map([], ComboHub::read)
            .map_err(|e| RuntimeError::Internal(e.to_string()))?;
        let mut hubs = Vec::new();
        for row in rows {
            let h = row.map_err(|e| RuntimeError::Internal(e.to_string()))?;
            let primary_track = parse_hub_track(&h)?;
            let step_assignments = parse_hub_slots(&h)?;
            let param_priority = ParamPriority::from_str_checked(&h.param_priority)
                .map_err(|err| RuntimeError::Internal(format!("combo_hub `{}`: {err}", h.id)))?;
            hubs.push(ConfigComboHubInput {
                id: h.id,
                primary_track,
                step_assignments,
                param_priority,
            });
        }
        hubs
    };

    let thread_input = match thread_row {
        Some(t) => {
            let usage_priority: UsagePriority = serde_json::from_str(&t.usage_priority_json)
                .map_err(|err| {
                    RuntimeError::Internal(format!(
                        "corrupt thread `{}` usage_priority_json: {err}",
                        t.id
                    ))
                })?;
            let track_val: Value = serde_json::from_str(&t.track_json).map_err(|err| {
                RuntimeError::Internal(format!("corrupt thread `{}` track_json: {err}", t.id))
            })?;
            let existing_track: Option<ExecutionTrack> = if track_val.is_null()
                || track_val.as_object().is_some_and(|o| o.is_empty())
            {
                None
            } else {
                Some(serde_json::from_value(track_val).map_err(|err| {
                    RuntimeError::Internal(format!("invalid thread `{}` track_json: {err}", t.id))
                })?)
            };
            let missing_combo_hub = OsDb::get_config_notice_conn(conn, "thread", &t.id)
                .map_err(|e| RuntimeError::Internal(e.to_string()))?;
            Some(ConfigThreadInput {
                combo_hub_id: t.combo_hub_id.clone(),
                usage_priority,
                usage_priority_explicit: t.usage_priority_explicit,
                pinned_pool_id: t.pinned_pool_id.clone(),
                missing_combo_hub,
                existing_track,
            })
        }
        None => None,
    };

    let employee_input = match employee {
        Some(e) => {
            let missing_combo_hub = OsDb::get_config_notice_conn(conn, "employee", &e.id)
                .map_err(|err| RuntimeError::Internal(err.to_string()))?;
            Some(ConfigEmployeeInput {
                id: Some(e.id),
                combo_hub_id: e.combo_hub_id,
                method_id: e.method_id,
                model_hub: employee_hub,
                missing_combo_hub,
            })
        }
        None => None,
    };

    let role_route = SqliteRoleRouteTable::get_from_conn(conn, role_id, studio_id)
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;

    let mut exhausted_pools = HashSet::new();
    let mut blocked_accounts = HashSet::new();
    for ep in &endpoints {
        if let Some(guards) = quota_guards
            && let Some(guard) = guards.get(&ep.pool_id)
            && matches!(guard.current(), PoolSelection::FallbackApi { .. })
        {
            exhausted_pools.insert(ep.pool_id.clone());
        }
        if let Some(ResolvedCliDriver {
            account_id: Some(account_id),
            ..
        }) = ep.endpoint_kind.resolve_cli_driver()
            && !blocked_accounts.contains(&account_id)
            && is_account_blocked_conn(conn, &account_id)?
        {
            blocked_accounts.insert(account_id);
        }
    }

    Ok(ConfigResolutionInput {
        thread: thread_input,
        employee: employee_input,
        project_method_id,
        method_bindings,
        combo_hubs,
        role_route,
        global_auto_substitute,
        request: ConfigRequestInput {
            role_id: role_id.to_string(),
            studio_id: studio_id.to_string(),
            pool_id,
            model,
            reasoning_effort,
        },
        endpoints,
        exhausted_pools,
        blocked_accounts,
        healthy_endpoints_by_pool,
        allow_synthetic_track_without_endpoints,
    })
}

fn load_endpoints_best_effort(
    db: &OsDb,
    pool_router: Option<&ManagedPoolRouter>,
) -> Result<Vec<PoolEndpoint>, RuntimeError> {
    match pool_router {
        Some(router) => router
            .statuses()
            .map_err(|e| RuntimeError::Internal(e.to_string()))
            .map(|items| items.into_iter().map(|st| st.endpoint).collect()),
        None => crate::catalog::load_pool_endpoints(db, std::path::Path::new("."))
            .map_err(|e| RuntimeError::Internal(e.to_string())),
    }
}

/// Resolves the active 5-layer configuration and pool chain for a delegation request.
pub fn resolve_delegation_plan(
    db: &OsDb,
    pool_router: Option<&ManagedPoolRouter>,
    quota_guards: Option<&QuotaGuardRegistry>,
    req: &DelegationResolveReq,
) -> Result<ResolvedDelegationPlan, RuntimeError> {
    let endpoints = load_endpoints_best_effort(db, pool_router)?;
    let healthy_endpoints_by_pool = preload_healthy_endpoints(&endpoints, pool_router)?;
    let input = db
        .with_conn(|conn| {
            let parent_thread: Option<Thread> = match req.parent_thread_id.as_deref() {
                Some(tid) if !tid.trim().is_empty() => conn
                    .query_row("SELECT * FROM threads WHERE id = ?1", [tid], Thread::read)
                    .optional()?,
                _ => None,
            };
            let input = load_config_inputs_conn(
                conn,
                endpoints,
                healthy_endpoints_by_pool,
                quota_guards,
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
            .map_err(|e| os_db::DbError::InvalidData(e.to_string()))?;
            Ok(input)
        })
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;
    resolve_config_from_inputs(&input)
}

/// Canonical thread track resolution using an already-open SQLite connection or transaction.
/// Used by atomic mutations like `switch_thread_combo_hub` inside a single `write_transaction`.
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

    let input = load_config_inputs_conn(
        conn,
        endpoints.to_vec(),
        healthy_endpoints_by_pool,
        quota_guards,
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
    resolve_config_from_inputs(&input)
}

/// Resolves the canonical effective execution track for an existing thread (`Thread > Employee > Method > Global`).
pub fn resolve_thread_effective_track(
    db: &OsDb,
    pool_router: Option<&ManagedPoolRouter>,
    quota_guards: Option<&QuotaGuardRegistry>,
    thread_id: &str,
) -> Result<ResolvedDelegationPlan, RuntimeError> {
    let endpoints = load_endpoints_best_effort(db, pool_router)?;
    let healthy_endpoints_by_pool = preload_healthy_endpoints(&endpoints, pool_router)?;
    db.with_conn(|conn| {
        resolve_thread_effective_track_tx(
            conn,
            &endpoints,
            healthy_endpoints_by_pool,
            quota_guards,
            thread_id,
        )
        .map_err(|e| os_db::DbError::InvalidData(e.to_string()))
    })
    .map_err(|e| RuntimeError::Internal(e.to_string()))
}
