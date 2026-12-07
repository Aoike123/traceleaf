// Rust guideline compliant 2026-10-09

//! 5-layer orthogonal routing & configuration resolver (`Thread > Employee > Method > Global`)
//! with Model-First pool matching, Read-Only Dominance, `ParamPriority`, `clamp_effort`,
//! `UsagePriority` (`Matrix | Pinned`), and `exclusive_group` `auto_substitute`.

use std::collections::HashSet;

use os_core::OsError;
use os_db::{ComboHub, Employee, OsDb, Thread};
use os_governance::{RoleRoute, SqliteRoleRouteTable, check_account_budget};
use os_pool::{
    CliBackend, EndpointKind, ManagedPoolRouter, PoolEndpoint, PoolSelection, QuotaGuardRegistry,
    ResolvedCliDriver,
};
use os_runtime::{DelegationResolveReq, ExecutionTrack, RuntimeError};
use serde_json::Value;

use crate::dto::{
    ModelCombinationHub, ParamPriority, ResolvedConfigContext, RoleCombinationSlot, UsagePriority,
};

/// Canonical reasoning effort ladder from lowest to highest compute depth.
pub const EFFORT_LADDER: [&str; 6] = ["none", "minimal", "low", "medium", "high", "xhigh"];

/// Result of resolving execution track and audit metadata for a delegation or thread turn.
#[derive(Clone, Debug)]
pub struct ResolvedDelegationPlan {
    pub track: ExecutionTrack,
    pub context: ResolvedConfigContext,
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

fn first_usable_endpoint<'a>(
    db: &OsDb,
    pool_chain: &[String],
    endpoints: &'a [PoolEndpoint],
    pool_router: Option<&ManagedPoolRouter>,
    quota_guards: Option<&QuotaGuardRegistry>,
    model_hint: Option<&str>,
) -> Option<&'a PoolEndpoint> {
    pool_chain.iter().find_map(|pool_id| {
        first_usable_endpoint_in_pool(
            db,
            pool_id,
            endpoints,
            pool_router,
            quota_guards,
            model_hint,
        )
    })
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

fn load_auto_substitute_flag(db: &OsDb) -> bool {
    db.with_conn(|conn| {
        let flag: Option<i64> = conn
            .query_row(
                "SELECT auto_substitute FROM execution_guardrails WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .ok();
        Ok(flag.unwrap_or(1) != 0)
    })
    .unwrap_or(true)
}

fn find_employee_for_request(
    db: &OsDb,
    workspace_id: &str,
    role_id: &str,
) -> Result<Option<Employee>, RuntimeError> {
    let employees = db
        .list_employees(None)
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;
    Ok(employees
        .iter()
        .find(|e| e.role_id == role_id && e.workspace_id.as_deref() == Some(workspace_id))
        .or_else(|| employees.iter().find(|e| e.role_id == role_id))
        .cloned())
}

fn find_project_method_id(db: &OsDb, workspace_id: &str) -> Option<String> {
    db.with_conn(|conn| {
        let method_id: Option<String> = conn
            .query_row(
                "SELECT method_id FROM project_method_bindings WHERE workspace_id = ?1",
                [workspace_id],
                |row| row.get(0),
            )
            .ok()
            .flatten();
        Ok(method_id)
    })
    .ok()
    .flatten()
}

fn parse_hub_track(hub: &ComboHub) -> Option<ExecutionTrack> {
    let val: Value = serde_json::from_str(&hub.primary_track_json).ok()?;
    if val.is_null() {
        return None;
    }
    serde_json::from_value(val).ok()
}

fn parse_hub_slots(hub: &ComboHub) -> Vec<RoleCombinationSlot> {
    serde_json::from_str(&hub.step_assignments_json).unwrap_or_default()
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

/// Resolves the active 5-layer configuration and pool chain for a delegation or thread turn.
pub fn resolve_delegation_plan(
    db: &OsDb,
    pool_router: Option<&ManagedPoolRouter>,
    quota_guards: Option<&QuotaGuardRegistry>,
    req: &DelegationResolveReq,
) -> Result<ResolvedDelegationPlan, RuntimeError> {
    let global_auto_sub = load_auto_substitute_flag(db);
    let parent_thread: Option<Thread> = match req.parent_thread_id.as_deref() {
        Some(tid) if !tid.trim().is_empty() => db
            .thread(tid)
            .map_err(|e| RuntimeError::Internal(e.to_string()))?,
        _ => None,
    };
    let employee = find_employee_for_request(db, &req.workspace_id, &req.role_id)?;
    let employee_hub: ModelCombinationHub = employee
        .as_ref()
        .and_then(|e| serde_json::from_str(&e.model_hub_json).ok())
        .unwrap_or_default();

    let method_id = employee
        .as_ref()
        .and_then(|e| e.method_id.clone())
        .or_else(|| find_project_method_id(db, &req.workspace_id));
    let method_bindings = db
        .list_method_combo_bindings()
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;
    let method_hub_id = method_id.as_deref().and_then(|mid| {
        method_bindings
            .iter()
            .filter(|b| b.method_id == mid)
            .min_by_key(|b| (!b.is_recommended, b.sort_order))
            .map(|b| b.combo_hub_id.clone())
    });

    // Layer 1-4 independent resolution for `combo_hub_id`: Thread > Employee > Method > Global.
    let hub_candidates: Vec<(&str, String)> = [
        parent_thread
            .as_ref()
            .and_then(|t| t.combo_hub_id.clone())
            .map(|id| ("thread", id)),
        employee
            .as_ref()
            .and_then(|e| e.combo_hub_id.clone())
            .map(|id| ("employee", id)),
        method_hub_id.map(|id| ("method", id)),
    ]
    .into_iter()
    .flatten()
    .collect();

    let mut active_hub: Option<ComboHub> = None;
    let mut combo_hub_source = "global".to_string();
    let mut missing_combo_hub = None;
    for (source, cid) in &hub_candidates {
        match db
            .combo_hub(cid)
            .map_err(|e| RuntimeError::Internal(e.to_string()))?
        {
            Some(hub) => {
                active_hub = Some(hub);
                combo_hub_source = (*source).to_string();
                break;
            }
            None => {
                if missing_combo_hub.is_none() {
                    missing_combo_hub = Some(cid.clone());
                }
            }
        }
    }

    // Independent Layer 5 `usage_priority` & `pinned_pool_id`: Thread > Employee > Global.
    let thread_usage: Option<UsagePriority> = parent_thread
        .as_ref()
        .and_then(|t| serde_json::from_str(&t.usage_priority_json).ok());
    let (usage_priority, usage_priority_source) = match thread_usage {
        Some(UsagePriority::Pinned { ref pool_id }) if !pool_id.trim().is_empty() => (
            UsagePriority::Pinned {
                pool_id: pool_id.trim().to_string(),
            },
            "thread".to_string(),
        ),
        _ if parent_thread
            .as_ref()
            .and_then(|t| t.pinned_pool_id.as_deref())
            .is_some_and(|p| !p.trim().is_empty()) =>
        {
            (
                UsagePriority::Pinned {
                    pool_id: parent_thread
                        .as_ref()
                        .and_then(|t| t.pinned_pool_id.as_deref())
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string(),
                },
                "thread".to_string(),
            )
        }
        _ if matches!(
            employee_hub.usage_priority,
            UsagePriority::Pinned { ref pool_id } if !pool_id.trim().is_empty()
        ) =>
        {
            let UsagePriority::Pinned { ref pool_id } = employee_hub.usage_priority else {
                unreachable!("guarded by matches! above");
            };
            (
                UsagePriority::Pinned {
                    pool_id: pool_id.trim().to_string(),
                },
                "employee".to_string(),
            )
        }
        _ => (UsagePriority::Matrix, "global".to_string()),
    };

    let (pinned_pool_id, pinned_account_source) = if let Some(pid) = parent_thread
        .as_ref()
        .and_then(|t| non_empty_trimmed(t.pinned_pool_id.as_deref()))
    {
        (Some(pid), "thread".to_string())
    } else if let UsagePriority::Pinned { ref pool_id } = usage_priority {
        (Some(pool_id.clone()), usage_priority_source.clone())
    } else {
        (None, "global".to_string())
    };

    // Locate slot matching `req.role_id`.
    let hub_slots = active_hub.as_ref().map(parse_hub_slots).unwrap_or_default();
    let emp_slots = &employee_hub.step_assignments;
    let all_slots: Vec<&RoleCombinationSlot> = if !hub_slots.is_empty() {
        hub_slots.iter().collect()
    } else {
        emp_slots.iter().collect()
    };
    let slot = all_slots.iter().copied().find(|s| s.role_id == req.role_id);

    let hub_track = active_hub
        .as_ref()
        .and_then(parse_hub_track)
        .or_else(|| employee_hub.primary_track.clone());
    let param_priority = active_hub
        .as_ref()
        .map(|h| ParamPriority::from_str_lossy(&h.param_priority))
        .unwrap_or(employee_hub.param_priority);

    let mut overrides_applied = Vec::new();
    let is_read_only = matches!(
        req.role_id.as_str(),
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
    let call_model = non_empty_trimmed(req.model.as_deref());
    let call_effort = non_empty_trimmed(req.reasoning_effort.as_deref());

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

    // Assemble preferred and fallback pool chains cleanly.
    let role_table = SqliteRoleRouteTable::new(db.clone());
    let role_route: Option<RoleRoute> = role_table
        .get(&req.role_id, &req.studio_id)
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;

    let mut preferred_pools = Vec::new();
    let mut fallback_pools = Vec::new();
    if let Some(pool) = non_empty_trimmed(req.pool_id.as_deref()) {
        preferred_pools.push(pool);
    }
    if let Some(ref pinned) = pinned_pool_id {
        preferred_pools.push(pinned.clone());
    }
    if let Some(s) = slot {
        if !s.primary_pool_id.trim().is_empty() {
            preferred_pools.push(s.primary_pool_id.trim().to_string());
        }
        fallback_pools.extend(s.fallback_pool_ids.iter().cloned());
        // Exclusive-group sibling slots sorted by descending priority (higher priority first).
        if let Some(ref group) = s.exclusive_group {
            let mut siblings: Vec<&RoleCombinationSlot> = all_slots
                .iter()
                .copied()
                .filter(|other| {
                    other.role_id != s.role_id && other.exclusive_group.as_deref() == Some(group)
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
    if let Some(ref route) = role_route {
        if !route.primary_pool_id.is_empty() {
            preferred_pools.push(route.primary_pool_id.clone());
        }
        fallback_pools.extend(route.fallback_pool_ids.iter().cloned());
    }

    let endpoints: Vec<PoolEndpoint> = match pool_router {
        Some(router) => router
            .statuses()
            .map_err(|e| RuntimeError::Internal(e.to_string()))?
            .into_iter()
            .map(|st| st.endpoint)
            .collect(),
        None => crate::catalog::load_pool_endpoints(db, std::path::Path::new("."))
            .map_err(|e| RuntimeError::Internal(e.to_string()))?,
    };
    let allow_sub = slot.map_or(global_auto_sub, |s| s.auto_substitute || global_auto_sub);

    let (pool_chain, substituted_from) = resolve_route(
        db,
        &preferred_pools,
        &fallback_pools,
        selected_model.as_deref(),
        &endpoints,
        pool_router,
        quota_guards,
        allow_sub,
    );

    if pool_chain.is_empty() {
        let missing_hint = preferred_pools
            .first()
            .cloned()
            .unwrap_or_else(|| req.role_id.clone());
        return Err(RuntimeError::Internal(format!(
            "no healthy dialogue endpoint available for `{missing_hint}`"
        )));
    }

    let first_ep = first_usable_endpoint(
        db,
        &pool_chain,
        &endpoints,
        pool_router,
        quota_guards,
        selected_model.as_deref(),
    )
    .or_else(|| first_usable_endpoint(db, &pool_chain, &endpoints, pool_router, quota_guards, None))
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
            combo_hub_id: active_hub.map(|h| h.id),
            combo_hub_source,
            usage_priority_source,
            pinned_account_source,
            missing_combo_hub,
            overrides_applied,
            substituted_from,
            clamped_effort,
        },
    })
}
