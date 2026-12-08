use super::*;

#[expect(
    clippy::too_many_arguments,
    reason = "executes tool batch with shared write and uncertainty flags"
)]
pub(super) async fn run_tools(
    turn: &mut Turn,
    studio: &Arc<dyn StudioPlugin>,
    leases: &WriteLeaseSession,
    history: &mut CanonicalTranscript,
    tools: &[ToolDef],
    compiled_schemas: &HashMap<String, CompiledToolSchema>,
    calls: Vec<ToolCall>,
    has_written: &Arc<AtomicBool>,
    uncertain_write: &mut bool,
) -> Result<bool, RuntimeError> {
    if calls.is_empty() {
        return Ok(false);
    }
    let mut definitions = HashMap::with_capacity(tools.len());
    for def in tools {
        definitions.entry(def.name.as_str()).or_insert(def);
    }
    let mut wrote = false;
    let mut panic_error: Option<RuntimeError> = None;
    for call in calls {
        let begin = Instant::now();
        turn.tool_started(&call);
        let def = definitions.get(call.name.as_str()).copied();
        let compiled = compiled_schemas.get(call.name.as_str());
        let result = if panic_error.is_some() {
            Err(error("tool skipped after a studio panic"))
        } else {
            let invoke = invoke_tool(
                turn,
                studio,
                leases,
                def,
                compiled,
                &call,
                &mut wrote,
                has_written,
                *uncertain_write,
            );
            std::panic::AssertUnwindSafe(invoke)
                .catch_unwind()
                .await
                .unwrap_or_else(|payload| {
                    let err = crate::runtime::format_panic_error("studio tool panicked", payload);
                    let redacted = error(turn.redactor.text(&err.to_string()));
                    panic_error = Some(error(redacted.to_string()));
                    Err(redacted)
                })
        };
        if let Some(binding) = &turn.workspace
            && result.as_ref().is_ok_and(|r| r.workspace_released)
        {
            binding.tool_returned().await;
        }
        let r = result.unwrap_or_else(|e| ToolResult {
            ok: false,
            content: vec![serde_json::json!({"type":"text","text":e.to_string()})],
            ..Default::default()
        });
        turn.tool_finished(&call, &r, begin);
        if !r.wrote_targets.is_empty() {
            wrote = true;
            has_written.store(true, Ordering::Release);
        }
        if def.is_some_and(|d| d.is_write) && !r.ok && r.wrote_targets.is_empty() {
            *uncertain_write = true;
        }
        history.messages.push(CanonicalMessage::Tool {
            call: turn.redactor.call(&call),
            result: turn.redactor.result(r),
        });
    }
    if let Some(err) = panic_error {
        Err(err)
    } else {
        Ok(wrote)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "invokes one tool call with write-lease and uncertainty enforcement"
)]
async fn invoke_tool(
    turn: &mut Turn,
    studio: &Arc<dyn StudioPlugin>,
    leases: &WriteLeaseSession,
    definition: Option<&ToolDef>,
    compiled: Option<&CompiledToolSchema>,
    call: &ToolCall,
    wrote: &mut bool,
    has_written: &Arc<AtomicBool>,
    uncertain_write: bool,
) -> Result<ToolResult, RuntimeError> {
    if turn.cancel.is_cancelled() {
        return Err(error("turn cancelled"));
    }
    let def = definition.ok_or_else(|| error("tool outside role/studio allowlist"))?;
    let schema = compiled.ok_or_else(|| error("tool outside role/studio allowlist"))?;
    validate_compiled_arguments(schema, &call.arguments)?;
    if !def.is_write {
        if matches!(call.name.as_str(), "os_delegate" | "os_delegate_start") {
            *wrote = true;
            has_written.store(true, Ordering::Release);
        }
        return call_tool_cancellable(&**studio, &turn.ctx, call, &turn.cancel).await;
    }
    if uncertain_write {
        return Err(error("write tools blocked after uncertain write failure"));
    }
    if leases.lost_lease.is_cancelled() {
        return Err(RuntimeError::Conflict("studio lease expired".into()));
    }
    if let Some(binding) = &turn.workspace {
        binding.bind(&mut turn.ctx, &**studio).await?;
    }
    leases
        .acquire(studio.resolve_lease_keys(&call.name, &call.arguments))
        .await?;
    if turn.cancel.is_cancelled() {
        return Err(error("turn cancelled"));
    }
    if leases.lost_lease.is_cancelled() {
        return Err(RuntimeError::Conflict("studio lease expired".into()));
    }
    *wrote = true;
    has_written.store(true, Ordering::Release);

    // Bind `WriteLeaseRetainer` and lease-loss cancellation to the actual executing writer task
    // so neither turn timeout nor lease expiry can leave an orphaned active writer running.
    let studio_task = studio.clone();
    let ctx_task = turn.ctx.clone();
    let call_task = call.clone();
    let (cancel_task, cancel_bridge) = combined_writer_cancel(&turn.cancel, &leases.lost_lease);
    let retainer = leases.retainer();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let res = std::panic::AssertUnwindSafe(call_tool_cancellable(
            &*studio_task,
            &ctx_task,
            &call_task,
            &cancel_task,
        ))
        .catch_unwind()
        .await;
        retainer.release_if_orphaned().await;
        let _ = done_tx.send(res);
    });
    let res = done_rx.await;
    cancel_bridge.abort();
    match res {
        Ok(Ok(res)) => res,
        Ok(Err(payload)) => std::panic::resume_unwind(payload),
        Err(_) => Err(error("write tool task aborted")),
    }
}
