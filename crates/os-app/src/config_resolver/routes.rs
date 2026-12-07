use std::collections::{HashMap, HashSet};

use os_core::OsError;
use os_db::OsDb;
use os_governance::check_account_budget;
use os_pool::{
    EndpointKind, ManagedPoolRouter, PoolEndpoint, PoolSelection, QuotaGuardRegistry,
    ResolvedCliDriver,
};

pub(super) fn is_dialogue_endpoint(kind: &EndpointKind) -> bool {
    !matches!(kind, EndpointKind::MediaDriver { .. })
}

pub(super) fn non_empty_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub(super) fn wildcard_match(pattern: &str, candidate: &str) -> bool {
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

pub(super) fn first_usable_endpoint_in_pool_from_inputs<'a>(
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

pub(super) fn first_usable_endpoint_from_inputs<'a>(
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

fn is_endpoint_usable_live(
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

fn is_pool_usable_live(
    db: &OsDb,
    pool_id: &str,
    endpoints: &[PoolEndpoint],
    pool_router: Option<&ManagedPoolRouter>,
    quota_guards: Option<&QuotaGuardRegistry>,
    model_hint: Option<&str>,
) -> bool {
    if let Some(guards) = quota_guards
        && let Some(guard) = guards.get(pool_id)
        && matches!(guard.current(), PoolSelection::FallbackApi { .. })
    {
        return false;
    }
    let healthy_ids: Option<HashSet<String>> = pool_router.and_then(|router| {
        router
            .available_endpoint_ids(pool_id)
            .ok()
            .map(|ids| ids.into_iter().collect())
    });
    endpoints.iter().any(|ep| {
        ep.pool_id == pool_id && is_endpoint_usable_live(db, ep, healthy_ids.as_ref(), model_hint)
    })
}

/// Shared 4-pass pool selection engine backing both [`resolve_route`] and [`resolve_route_from_inputs`].
fn resolve_route_core(
    preferred_pools: &[String],
    fallback_pools: &[String],
    target_model: Option<&str>,
    endpoints: &[PoolEndpoint],
    allow_substitute: bool,
    locked_pinned: bool,
    is_usable: &dyn Fn(&str, Option<&str>) -> bool,
) -> (Vec<String>, Option<String>) {
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    let mut substituted_from = None;
    let first_preferred = preferred_pools
        .iter()
        .map(|p| p.trim())
        .find(|p| !p.is_empty());

    let push_if_usable = |pool_id: &str,
                          model_hint: Option<&str>,
                          record_sub: bool,
                          skip_if_in_preferred: bool,
                          ordered: &mut Vec<String>,
                          seen: &mut HashSet<String>,
                          substituted_from: &mut Option<String>| {
        let trimmed = pool_id.trim();
        if trimmed.is_empty() || seen.contains(trimmed) {
            return;
        }
        if is_usable(trimmed, model_hint) {
            seen.insert(trimmed.to_string());
            if record_sub
                && let Some(orig) = first_preferred
                && substituted_from.is_none()
                && (!skip_if_in_preferred || !preferred_pools.iter().any(|p| p.trim() == trimmed))
                && allow_substitute
            {
                *substituted_from = Some(format!("↪ 替补 {orig} -> {trimmed}"));
            }
            ordered.push(trimmed.to_string());
        }
    };

    let candidate_pools: Vec<&String> = if locked_pinned {
        preferred_pools.iter().collect()
    } else {
        preferred_pools
            .iter()
            .chain(fallback_pools.iter())
            .collect()
    };

    // Pass 1: Preferred + fallback pools matching `target_model`.
    for pool in candidate_pools {
        let record_sub = ordered.is_empty();
        push_if_usable(
            pool,
            target_model,
            record_sub,
            true,
            &mut ordered,
            &mut seen,
            &mut substituted_from,
        );
    }

    if locked_pinned {
        // Under Pinned(A), never allow fallback pools or cross-pool Model-First expansion.
        if ordered.is_empty() {
            for pool in preferred_pools {
                push_if_usable(
                    pool,
                    None,
                    false,
                    true,
                    &mut ordered,
                    &mut seen,
                    &mut substituted_from,
                );
            }
        }
        return (ordered, None);
    }

    // Pass 2: Fallback pools ignoring `target_model` when substitution is allowed.
    if ordered.is_empty() && allow_substitute {
        for pool in fallback_pools {
            push_if_usable(
                pool,
                None,
                true,
                false,
                &mut ordered,
                &mut seen,
                &mut substituted_from,
            );
        }
    }

    // Pass 3: Model-First scan across enabled dialogue pools.
    if ordered.is_empty()
        && let Some(model) = target_model
    {
        for ep in endpoints {
            if ep.enabled
                && is_dialogue_endpoint(&ep.endpoint_kind)
                && !ep.models.is_empty()
                && ep.models.iter().any(|m| m == model)
            {
                push_if_usable(
                    &ep.pool_id,
                    Some(model),
                    true,
                    false,
                    &mut ordered,
                    &mut seen,
                    &mut substituted_from,
                );
            }
        }
    }

    // Pass 4: Final model-agnostic healthy fallback across enabled dialogue pools.
    if ordered.is_empty() && allow_substitute {
        for ep in endpoints {
            if ep.enabled && is_dialogue_endpoint(&ep.endpoint_kind) {
                push_if_usable(
                    &ep.pool_id,
                    None,
                    true,
                    false,
                    &mut ordered,
                    &mut seen,
                    &mut substituted_from,
                );
            }
        }
    }

    (ordered, substituted_from)
}

pub(super) fn load_auto_substitute_flag_conn(
    conn: &os_db::rusqlite::Connection,
) -> Result<bool, os_runtime::RuntimeError> {
    use os_db::rusqlite::OptionalExtension;
    let flag: Option<i64> = conn
        .query_row(
            "SELECT auto_substitute FROM execution_guardrails WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| os_runtime::RuntimeError::Internal(e.to_string()))?;
    Ok(flag.unwrap_or(1) != 0)
}

pub(super) fn find_project_method_id_conn(
    conn: &os_db::rusqlite::Connection,
    workspace_id: &str,
) -> Result<Option<String>, os_runtime::RuntimeError> {
    use os_db::rusqlite::OptionalExtension;
    let row: Option<Option<String>> = conn
        .query_row(
            "SELECT method_id FROM workflows WHERE workspace_id = ?1",
            [workspace_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| os_runtime::RuntimeError::Internal(e.to_string()))?;
    Ok(row.flatten())
}

pub(super) fn parse_hub_track(
    hub: &os_db::ComboHub,
) -> Result<Option<os_runtime::ExecutionTrack>, os_runtime::RuntimeError> {
    let val: serde_json::Value = serde_json::from_str(&hub.primary_track_json).map_err(|e| {
        os_runtime::RuntimeError::Internal(format!(
            "corrupt combo_hub `{}` primary_track_json: {e}",
            hub.id
        ))
    })?;
    if val.is_null() {
        return Ok(None);
    }
    serde_json::from_value(val).map(Some).map_err(|e| {
        os_runtime::RuntimeError::Internal(format!(
            "invalid combo_hub `{}` primary_track: {e}",
            hub.id
        ))
    })
}

pub(super) fn parse_hub_slots(
    hub: &os_db::ComboHub,
) -> Result<Vec<crate::dto::RoleCombinationSlot>, os_runtime::RuntimeError> {
    serde_json::from_str(&hub.step_assignments_json).map_err(|e| {
        os_runtime::RuntimeError::Internal(format!(
            "corrupt combo_hub `{}` step_assignments_json: {e}",
            hub.id
        ))
    })
}

pub(super) fn is_account_blocked_conn(
    conn: &os_db::rusqlite::Connection,
    account_id: &str,
) -> Result<bool, os_runtime::RuntimeError> {
    use os_db::rusqlite::OptionalExtension;
    let row = conn
        .query_row(
            "SELECT * FROM accounts WHERE account_id = ?1",
            [account_id],
            os_db::Account::read,
        )
        .optional()
        .map_err(|e| os_runtime::RuntimeError::Internal(e.to_string()))?;
    Ok(row.is_some_and(|a| {
        a.circuit_broken
            || a.budget_limit_reason(a.spent_today_usd, a.spent_month_usd)
                .is_some()
    }))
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
    resolve_route_core(
        preferred_pools,
        fallback_pools,
        target_model,
        endpoints,
        allow_substitute,
        false,
        &|pool_id, model_hint| {
            is_pool_usable_live(
                db,
                pool_id,
                endpoints,
                pool_router,
                quota_guards,
                model_hint,
            )
        },
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "pure mirror of resolve_route over preloaded snapshots"
)]
pub(super) fn resolve_route_from_inputs(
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
    resolve_route_core(
        preferred_pools,
        fallback_pools,
        target_model,
        endpoints,
        allow_substitute,
        locked_pinned,
        &|pool_id, model_hint| {
            first_usable_endpoint_in_pool_from_inputs(
                pool_id,
                endpoints,
                exhausted_pools,
                healthy_endpoints_by_pool,
                blocked_accounts,
                model_hint,
            )
            .is_some()
        },
    )
}
