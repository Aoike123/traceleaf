use std::collections::{HashMap, HashSet};

use os_db::{ComboHub, MethodComboBindingRow, OsDb, Thread, rusqlite::Connection};
use os_governance::SqliteRoleRouteTable;
use os_pool::{PoolEndpoint, ResolvedCliDriver};
use os_runtime::RuntimeError;
use serde_json::Value;

use crate::dto::{
    MethodComboBinding, ModelCombinationHub, ParamPriority, ResolvedConfigContext,
    RoleCombinationSlot, UsagePriority,
};

use super::effort::{
    apply_model_effort_to_track, build_track_from_pool_chain, clamp_optional_effort,
    extract_track_model_effort, resolve_usage_priority_and_pin, select_model_and_effort,
    synthetic_pinned_track,
};
use super::routes::{
    find_project_method_id_conn, first_usable_endpoint_from_inputs, is_account_blocked_conn,
    load_auto_substitute_flag_conn, non_empty_trimmed, parse_hub_slots, parse_hub_track,
    resolve_route_from_inputs, wildcard_match,
};
use super::{
    ConfigComboHubInput, ConfigEmployeeInput, ConfigMethodInput, ConfigRequestInput,
    ConfigResolutionInput, ConfigThreadInput, ResolvedDelegationPlan,
    find_employee_for_triplet_conn,
};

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

    let (_usage_priority, usage_priority_source, pinned_pool_id, pinned_account_source) =
        resolve_usage_priority_and_pin(input.thread.as_ref(), &employee_hub, input.method.as_ref());

    let all_slots: Vec<&RoleCombinationSlot> = match active_hub {
        Some(h) if !h.step_assignments.is_empty() => h.step_assignments.iter().collect(),
        _ => employee_hub.step_assignments.iter().collect(),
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
    let super::effort::SelectedModelAndEffort {
        selected_model,
        raw_effort,
        panel_pools,
        preferred_cli,
        overrides_applied,
    } = select_model_and_effort(
        &input.request.role_id,
        slot,
        param_priority,
        hub_track.as_ref(),
        input.request.model.as_deref(),
        input.request.reasoning_effort.as_deref(),
    );

    let locked_pinned = pinned_pool_id.is_some();
    let mut preferred_pools = Vec::new();
    let mut fallback_pools = Vec::new();
    if let Some(ref pinned) = pinned_pool_id {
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
                    .filter(|o| {
                        o.role_id != s.role_id && o.exclusive_group.as_deref() == Some(group)
                    })
                    .collect();
                siblings.sort_by_key(|o| std::cmp::Reverse(o.priority));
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

    let allow_sub = !locked_pinned
        && slot.map_or(input.global_auto_substitute, |s| {
            s.auto_substitute || input.global_auto_substitute
        });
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

    let base_context = |sub: Option<String>, clamped: Option<String>| ResolvedConfigContext {
        combo_hub_id: active_hub.map(|h| h.id.clone()),
        combo_hub_source: combo_hub_source.clone(),
        usage_priority_source: usage_priority_source.clone(),
        pinned_account_source: pinned_account_source.clone(),
        missing_combo_hub: missing_combo_hub.clone(),
        overrides_applied: overrides_applied.clone(),
        substituted_from: sub,
        clamped_effort: clamped,
    };

    if pool_chain.is_empty() {
        if input.allow_synthetic_track_without_endpoints {
            if let Some(ref pinned) = pinned_pool_id {
                let existing = input
                    .thread
                    .as_ref()
                    .and_then(|t| t.existing_track.as_ref());
                let (track, clamped) =
                    synthetic_pinned_track(pinned, existing, selected_model, raw_effort);
                return Ok(ResolvedDelegationPlan {
                    track,
                    context: base_context(None, clamped),
                    employee_id,
                });
            }
            if let Some(template) =
                hub_track.or_else(|| input.thread.as_ref().and_then(|t| t.existing_track.clone()))
            {
                let (tmpl_model, tmpl_effort, _, _) = extract_track_model_effort(&template);
                let final_model = selected_model.or(tmpl_model);
                let (eff, clamped) =
                    clamp_optional_effort(raw_effort.or(tmpl_effort), final_model.as_deref());
                let track = apply_model_effort_to_track(template, final_model, eff, None);
                return Ok(ResolvedDelegationPlan {
                    track,
                    context: base_context(None, clamped),
                    employee_id,
                });
            }
        }
        let hint = preferred_pools
            .first()
            .cloned()
            .unwrap_or_else(|| input.request.role_id.clone());
        return Err(RuntimeError::Internal(format!(
            "no healthy dialogue endpoint available for `{hint}`"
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
    let (effective_effort, clamped_effort) =
        clamp_optional_effort(raw_effort, effective_model.as_deref());
    let track = build_track_from_pool_chain(
        pool_chain,
        first_ep,
        effective_model,
        effective_effort,
        preferred_cli,
    )?;

    Ok(ResolvedDelegationPlan {
        track,
        context: base_context(substituted_from, clamped_effort),
        employee_id,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal snapshot assembler from an open SQLite connection/transaction"
)]
pub(super) fn load_config_inputs_conn(
    conn: &Connection,
    endpoints: Vec<PoolEndpoint>,
    healthy_endpoints_by_pool: Option<HashMap<String, HashSet<String>>>,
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
    let employee =
        find_employee_for_triplet_conn(conn, employee_id, Some(studio_id), workspace_id, role_id)?;
    let employee_hub: ModelCombinationHub = match employee.as_ref() {
        Some(e) => serde_json::from_str(&e.model_hub_json).map_err(|err| {
            RuntimeError::Internal(format!("corrupt employee `{}` model_hub_json: {err}", e.id))
        })?,
        None => ModelCombinationHub::default(),
    };
    let project_method_id = find_project_method_id_conn(conn, workspace_id)?;
    let effective_method_id = employee
        .as_ref()
        .and_then(|e| e.method_id.as_deref())
        .or(project_method_id.as_deref());
    let method_input = match effective_method_id {
        Some(mid) => {
            use os_db::rusqlite::OptionalExtension;
            let raw_opt: Option<String> = conn
                .query_row(
                    "SELECT method_json FROM sop_methods WHERE id = ?1",
                    [mid],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| RuntimeError::Internal(e.to_string()))?;
            raw_opt
                .map(|raw| {
                    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
                        RuntimeError::Internal(format!("corrupt method `{mid}` JSON: {e}"))
                    })?;
                    let usage_priority = parsed
                        .get("usage_priority")
                        .or_else(|| parsed.get("usagePriority"))
                        .or_else(|| parsed.pointer("/model_hub/usage_priority"))
                        .or_else(|| parsed.pointer("/modelHub/usagePriority"))
                        .cloned()
                        .map(serde_json::from_value::<UsagePriority>)
                        .transpose()
                        .map_err(|e| {
                            RuntimeError::Internal(format!(
                                "invalid usage_priority in method `{mid}`: {e}"
                            ))
                        })?;
                    let pinned_pool_id = non_empty_trimmed(
                        parsed
                            .get("pinned_pool_id")
                            .or_else(|| parsed.get("pinnedPoolId"))
                            .or_else(|| parsed.pointer("/model_hub/pinned_pool_id"))
                            .or_else(|| parsed.pointer("/modelHub/pinnedPoolId"))
                            .and_then(Value::as_str),
                    );
                    Ok::<_, RuntimeError>(ConfigMethodInput {
                        id: mid.to_owned(),
                        usage_priority,
                        pinned_pool_id,
                    })
                })
                .transpose()?
        }
        None => None,
    };
    let method_bindings = {
        let mut stmt = conn
            .prepare("SELECT method_id, combo_hub_id, is_recommended, sort_order FROM method_combo_bindings ORDER BY method_id ASC, sort_order ASC, combo_hub_id ASC")
            .map_err(|e| RuntimeError::Internal(e.to_string()))?;
        let rows = stmt
            .query_map([], MethodComboBindingRow::read)
            .map_err(|e| RuntimeError::Internal(e.to_string()))?;
        rows.map(|r| {
            let r = r.map_err(|e| RuntimeError::Internal(e.to_string()))?;
            Ok(MethodComboBinding {
                method_id: r.method_id,
                combo_hub_id: r.combo_hub_id,
                is_recommended: r.is_recommended,
                sort_order: i32::try_from(r.sort_order).unwrap_or(0),
            })
        })
        .collect::<Result<Vec<_>, RuntimeError>>()?
    };
    let combo_hubs = {
        let mut stmt = conn
            .prepare("SELECT * FROM combo_hubs ORDER BY is_builtin DESC, name ASC, id ASC")
            .map_err(|e| RuntimeError::Internal(e.to_string()))?;
        let rows = stmt
            .query_map([], ComboHub::read)
            .map_err(|e| RuntimeError::Internal(e.to_string()))?;
        rows.map(|row| {
            let h = row.map_err(|e| RuntimeError::Internal(e.to_string()))?;
            let param_priority = ParamPriority::from_str_checked(&h.param_priority)
                .map_err(|err| RuntimeError::Internal(format!("combo_hub `{}`: {err}", h.id)))?;
            Ok(ConfigComboHubInput {
                primary_track: parse_hub_track(&h)?,
                step_assignments: parse_hub_slots(&h)?,
                id: h.id,
                param_priority,
            })
        })
        .collect::<Result<Vec<_>, RuntimeError>>()?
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
            let existing_track = if track_val.is_null()
                || track_val.as_object().is_some_and(|o| o.is_empty())
            {
                None
            } else {
                Some(serde_json::from_value(track_val).map_err(|err| {
                    RuntimeError::Internal(format!("invalid thread `{}` track_json: {err}", t.id))
                })?)
            };
            Some(ConfigThreadInput {
                combo_hub_id: t.combo_hub_id.clone(),
                usage_priority,
                usage_priority_explicit: t.usage_priority_explicit,
                pinned_pool_id: t.pinned_pool_id.clone(),
                missing_combo_hub: OsDb::get_config_notice_conn(conn, "thread", &t.id)
                    .map_err(|e| RuntimeError::Internal(e.to_string()))?,
                existing_track,
            })
        }
        None => None,
    };
    let employee_input = match employee {
        Some(e) => Some(ConfigEmployeeInput {
            missing_combo_hub: OsDb::get_config_notice_conn(conn, "employee", &e.id)
                .map_err(|err| RuntimeError::Internal(err.to_string()))?,
            id: Some(e.id),
            combo_hub_id: e.combo_hub_id,
            method_id: e.method_id,
            model_hub: employee_hub,
        }),
        None => None,
    };
    let role_route = SqliteRoleRouteTable::get_from_conn(conn, role_id, studio_id)
        .map_err(|e| RuntimeError::Internal(e.to_string()))?;

    let mut blocked_accounts = HashSet::new();
    for ep in &endpoints {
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
        method: method_input,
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
        exhausted_pools: HashSet::new(),
        blocked_accounts,
        healthy_endpoints_by_pool,
        allow_synthetic_track_without_endpoints,
    })
}
