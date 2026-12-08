//! Canonical request identity and idempotent replay.

use super::*;

pub(super) fn replay_tool_result(
    entry: &DispatchLedgerEntry,
    request_fingerprint: &str,
) -> Result<ToolResult, StudioError> {
    if let Some(stored_fp) = entry.request_fingerprint()
        && stored_fp != request_fingerprint
    {
        return Err(StudioError::Validation(format!(
            "idempotency_key parameters do not match completed job `{}`",
            entry.job_id
        )));
    }
    let payload = json!({
        "job_id": entry.job_id,
        "status": "completed",
        "driver_id": canonical_media_driver_id(&entry.driver_id),
        "pool_id": entry.pool_id,
        "endpoint_id": entry.endpoint_id,
        "output_rel_path": entry.output_rel_path,
        "remote_job_id": entry.remote_job_id,
        "replayed": true,
    });
    Ok(ToolResult {
        ok: true,
        content: vec![payload],
        wrote_targets: Vec::new(),
        workspace_released: false,
    })
}

/// Maximum number of terminal retry slots probed per deterministic request key.
///
/// Prevents infinite scans over `job_dispatch_ledger` while supporting repeated
/// regenerations or pre-submit failover attempts on the same target arguments.
pub(super) const MAX_DISPATCH_ATTEMPT_PROBES: usize = 1024;

fn canonicalize_json_value(value: &Value, strip_top_level_transient: bool) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                if strip_top_level_transient
                    && matches!(
                        k.as_str(),
                        "idempotency_key"
                            | "expected_doc_rev"
                            | "doc_rev"
                            | "request_id"
                            | "call_id"
                            | "timestamp"
                            | "created_at"
                            | "created_at_ms"
                    )
                {
                    continue;
                }
                sorted.insert(k.clone(), canonicalize_json_value(v, false));
            }
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| canonicalize_json_value(item, false))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn routing_strategy_label(strategy: RoutingStrategy) -> &'static str {
    match strategy {
        RoutingStrategy::StickyPriority => "sticky_priority",
        RoutingStrategy::MostRemaining => "most_remaining",
        RoutingStrategy::ExpiringSoon => "expiring_soon",
        RoutingStrategy::WeightedRoundRobin => "weighted_round_robin",
        RoutingStrategy::LowestLatency => "lowest_latency",
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "captures every canonical identity and parameter axis for request fingerprinting"
)]
pub(super) fn compute_base_request_key_and_fingerprint(
    thread_id: Option<&str>,
    workspace_id: &str,
    studio_id: &str,
    operation: Operation,
    requested_driver: Option<&str>,
    explicit_pool: Option<&str>,
    pool_strategy: RoutingStrategy,
    targets: &MediaTargets,
    requested_model: Option<&str>,
    args: &Value,
) -> (String, bool, String) {
    let canonical_req_driver = requested_driver
        .map(canonical_media_driver_id)
        .unwrap_or("");
    let canonical_params = canonicalize_json_value(args, true);
    let params_hash = sha256_hex(canonical_params.to_string().as_bytes());
    let fingerprint_payload = json!([
        thread_id.unwrap_or(""),
        workspace_id,
        studio_id,
        operation.tool(),
        canonical_req_driver,
        explicit_pool.map(str::trim).unwrap_or(""),
        routing_strategy_label(pool_strategy),
        requested_model.unwrap_or(""),
        targets.target_rel,
        targets.sentence_id.as_deref().unwrap_or(""),
        targets.timbre_id.as_deref().unwrap_or(""),
        targets.prompt_or_text,
        params_hash,
    ]);
    let request_fingerprint = sha256_hex(fingerprint_payload.to_string().as_bytes());

    if let Some(idem) = arg_str_opt(args, "idempotency_key") {
        let digest = sha256_hex(idem.trim().as_bytes());
        return (
            format!(
                "idem:{workspace_id}:{studio_id}:{}:{}:{digest}",
                thread_id.unwrap_or(""),
                operation.tool()
            ),
            true,
            request_fingerprint,
        );
    }

    (
        format!("rk:{request_fingerprint}"),
        false,
        request_fingerprint,
    )
}

pub(super) struct PreparedDispatch {
    pub(super) base_request_key: String,
    pub(super) explicit_idempotency: bool,
    pub(super) request_fingerprint: String,
    pub(super) decision: DispatchSlotDecision,
}

pub(super) fn prepare_dispatch(
    ctx: &StudioSessionCtx,
    args: &Value,
    router: &ManagedPoolRouter,
    targets: &mut MediaTargets,
    identify: impl Fn(&MediaTargets) -> (String, bool, String),
) -> Result<PreparedDispatch, StudioError> {
    use studio_video::tools::audio::{
        VoiceRequestIdentity, VoiceSynthesisPreparation, prepare_voice_synthesis,
    };
    let voice = targets.voice_path.clone().zip(targets.sentence_id.clone());
    let expected_rev =
        arg_str_opt(args, "expected_doc_rev").or_else(|| arg_str_opt(args, "doc_rev"));
    let explicit_voice = voice.is_some() && arg_str_opt(args, "idempotency_key").is_some();

    // Implicit keys retain their historical dependence on the effective document timbre.
    if !explicit_voice && let Some((path, sid)) = &voice {
        let prepared = prepare_voice_synthesis::<()>(
            &ctx.root_path,
            path,
            sid,
            expected_rev.as_deref(),
            None,
            None,
        )
        .map_err(crate::native::error)?;
        if let VoiceSynthesisPreparation::Synthesize(snapshot) = prepared {
            super::super::voice::validate_voice_targets(ctx, targets, snapshot)?;
        }
    }

    let (base_request_key, explicit_idempotency, mut request_fingerprint) = identify(targets);
    let decision = router
        .probe_dispatch_slot(
            &base_request_key,
            explicit_idempotency,
            MAX_DISPATCH_ATTEMPT_PROBES,
        )
        .map_err(|e| StudioError::Message(e.to_string()))?;
    if explicit_voice
        && let Some((path, sid)) = voice
        && !matches!(
            decision,
            DispatchSlotDecision::InProgress { .. } | DispatchSlotDecision::FrozenAmbiguous { .. }
        )
    {
        let persisted = match &decision {
            DispatchSlotDecision::Replay { entry } | DispatchSlotDecision::Resume { entry } => {
                entry.request_fingerprint()
            }
            _ => None,
        };
        // Old ledger entries included the inherited timbre. Reconstruct that fingerprint
        // when needed, before enforcing the stale revision on a replay.
        if let Some(legacy) = persisted.filter(|fp| !fp.starts_with("voice:v2:")) {
            if legacy != request_fingerprint {
                let snapshot =
                    studio_video::tools::read_voice_sentence_snapshot(&ctx.root_path, &path, &sid)
                        .map_err(crate::native::error)?;
                super::super::voice::validate_voice_targets(ctx, targets, snapshot)?;
                request_fingerprint = identify(targets).2;
            }
        } else {
            request_fingerprint = format!("voice:v2:{request_fingerprint}");
        }

        let request = VoiceRequestIdentity {
            idempotency_key: &base_request_key,
            request_fingerprint: &request_fingerprint,
        };
        let completed = match &decision {
            DispatchSlotDecision::Replay { entry } => {
                let stored = entry.request_key.as_deref().unwrap_or_default();
                // Retry slots append #rN to the scoped idempotency key.
                let stored = if stored == base_request_key {
                    stored
                } else {
                    stored
                        .rsplit_once("#r")
                        .filter(|(_, n)| n.parse::<usize>().is_ok())
                        .map_or(stored, |(base, _)| base)
                };
                if stored != base_request_key {
                    return Err(StudioError::Validation(
                        "completed voice request key mismatch".into(),
                    ));
                }
                Some((
                    VoiceRequestIdentity {
                        idempotency_key: stored,
                        request_fingerprint: entry.request_fingerprint().unwrap_or_default(),
                    },
                    (),
                ))
            }
            _ => None,
        };
        if let VoiceSynthesisPreparation::Synthesize(snapshot) = prepare_voice_synthesis(
            &ctx.root_path,
            &path,
            &sid,
            expected_rev.as_deref(),
            Some(request),
            completed,
        )
        .map_err(crate::native::error)?
        {
            super::super::voice::validate_voice_targets(ctx, targets, snapshot)?;
        }
    }
    Ok(PreparedDispatch {
        base_request_key,
        explicit_idempotency,
        request_fingerprint,
        decision,
    })
}
