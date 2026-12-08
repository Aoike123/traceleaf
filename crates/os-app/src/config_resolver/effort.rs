use os_pool::CliBackend;
use os_runtime::ExecutionTrack;

use super::EFFORT_LADDER;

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
        format!("clamped reasoning_effort `{requested}` -> `{resolved}` for model `{model}`")
    });
    (resolved, notice)
}

pub(super) fn clamp_optional_effort(
    effort: Option<String>,
    model: Option<&str>,
) -> (Option<String>, Option<String>) {
    match (effort, model) {
        (Some(eff), Some(m)) => {
            let (clamped, note) = clamp_effort(&eff, m);
            (Some(clamped), note)
        }
        (other, _) => (other, None),
    }
}

pub(super) fn extract_track_model_effort(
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

pub(super) fn apply_model_effort_to_track(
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

pub(super) fn synthetic_pinned_track(
    pinned_pool_id: &str,
    existing_track: Option<&ExecutionTrack>,
    selected_model: Option<String>,
    raw_effort: Option<String>,
) -> (ExecutionTrack, Option<String>) {
    let existing_model = existing_track.and_then(|t| extract_track_model_effort(t).0);
    let existing_effort = existing_track.and_then(|t| extract_track_model_effort(t).1);
    let model = selected_model.or(existing_model);
    let (eff, clamped) = clamp_optional_effort(raw_effort.or(existing_effort), model.as_deref());
    let track = match existing_track {
        Some(ExecutionTrack::ExternalCli { backend, .. })
        | Some(ExecutionTrack::Adaptive {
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

pub(super) fn resolve_usage_priority_and_pin(
    thread: Option<&super::ConfigThreadInput>,
    employee_hub: &crate::dto::ModelCombinationHub,
    method: Option<&super::ConfigMethodInput>,
) -> (crate::dto::UsagePriority, String, Option<String>, String) {
    use super::routes::non_empty_trimmed;
    use crate::dto::UsagePriority;

    let method_priority = || match method {
        Some(m) => {
            let method_pin = non_empty_trimmed(m.pinned_pool_id.as_deref());
            match &m.usage_priority {
                Some(UsagePriority::Pinned { pool_id }) if !pool_id.trim().is_empty() => (
                    UsagePriority::Pinned {
                        pool_id: pool_id.trim().to_string(),
                    },
                    "method".to_string(),
                ),
                _ if method_pin.is_some() => (
                    UsagePriority::Pinned {
                        pool_id: method_pin.unwrap_or_default(),
                    },
                    "method".to_string(),
                ),
                Some(UsagePriority::Matrix) => (UsagePriority::Matrix, "method".to_string()),
                _ => (UsagePriority::Matrix, "global".to_string()),
            }
        }
        None => (UsagePriority::Matrix, "global".to_string()),
    };

    let emp_priority = || match &employee_hub.usage_priority {
        UsagePriority::Pinned { pool_id } if !pool_id.trim().is_empty() => (
            UsagePriority::Pinned {
                pool_id: pool_id.trim().to_string(),
            },
            "employee".to_string(),
        ),
        _ => method_priority(),
    };

    let thread_pinned_col = thread.and_then(|t| non_empty_trimmed(t.pinned_pool_id.as_deref()));
    let (usage_priority, usage_priority_source) = match thread {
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
            UsagePriority::Matrix | UsagePriority::Pinned { .. } => emp_priority(),
        },
        None => emp_priority(),
    };
    let (pinned_pool_id, pinned_account_source) = if let Some(pid) = thread_pinned_col {
        (Some(pid), "thread".to_string())
    } else if let UsagePriority::Pinned { ref pool_id } = usage_priority {
        (Some(pool_id.clone()), usage_priority_source.clone())
    } else {
        (None, "global".to_string())
    };
    (
        usage_priority,
        usage_priority_source,
        pinned_pool_id,
        pinned_account_source,
    )
}

pub(super) struct SelectedModelAndEffort {
    pub selected_model: Option<String>,
    pub raw_effort: Option<String>,
    pub panel_pools: Vec<String>,
    pub preferred_cli: Option<CliBackend>,
    pub overrides_applied: Vec<String>,
}

pub(super) fn select_model_and_effort(
    role_id: &str,
    slot: Option<&crate::dto::RoleCombinationSlot>,
    param_priority: crate::dto::ParamPriority,
    hub_track: Option<&ExecutionTrack>,
    req_model: Option<&str>,
    req_effort: Option<&str>,
) -> SelectedModelAndEffort {
    use super::routes::non_empty_trimmed;
    use crate::dto::ParamPriority;

    let mut overrides_applied = Vec::new();
    let is_read_only = matches!(
        role_id,
        "auditor" | "reviewer" | "code_reviewer" | "researcher" | "qa" | "qa_auditor"
    ) || slot.is_some_and(|s| s.lock_model);

    let (panel_model, panel_effort, panel_pools, preferred_cli) = hub_track
        .map(extract_track_model_effort)
        .unwrap_or((None, None, Vec::new(), None));
    let panel_model = non_empty_trimmed(panel_model.as_deref());
    let panel_effort = non_empty_trimmed(panel_effort.as_deref());
    let slot_model = slot.and_then(|s| non_empty_trimmed(s.model.as_deref()));
    let slot_effort = slot.and_then(|s| non_empty_trimmed(s.reasoning_effort.as_deref()));
    let call_model = non_empty_trimmed(req_model);
    let call_effort = non_empty_trimmed(req_effort);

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
    SelectedModelAndEffort {
        selected_model,
        raw_effort,
        panel_pools,
        preferred_cli,
        overrides_applied,
    }
}

pub(super) fn build_track_from_pool_chain(
    pool_chain: Vec<String>,
    first_ep: &os_pool::PoolEndpoint,
    effective_model: Option<String>,
    effective_effort: Option<String>,
    preferred_cli: Option<CliBackend>,
) -> Result<ExecutionTrack, os_runtime::RuntimeError> {
    use os_pool::EndpointKind;
    use os_runtime::RuntimeError;

    if pool_chain.len() > 1 {
        return Ok(ExecutionTrack::Adaptive {
            pool_chain,
            model: effective_model,
            reasoning_effort: effective_effort,
            preferred_cli_backend: preferred_cli,
        });
    }
    let pool_id = pool_chain[0].clone();
    match &first_ep.endpoint_kind {
        EndpointKind::LlmApi { .. } => Ok(ExecutionTrack::Native {
            pool_id,
            model: effective_model.unwrap_or_default(),
            reasoning_effort: effective_effort,
        }),
        EndpointKind::CliOAuth { backend, .. } => Ok(ExecutionTrack::ExternalCli {
            backend: backend.clone(),
            pool_id,
            model: effective_model,
            reasoning_effort: effective_effort,
        }),
        EndpointKind::CliDriver { driver_id, .. } => Ok(ExecutionTrack::ExternalCli {
            backend: CliBackend::from_driver_id(driver_id),
            pool_id,
            model: effective_model,
            reasoning_effort: effective_effort,
        }),
        EndpointKind::MediaDriver { .. } => Err(RuntimeError::Internal(
            "delegation requires an LLM or CLI endpoint".into(),
        )),
    }
}
