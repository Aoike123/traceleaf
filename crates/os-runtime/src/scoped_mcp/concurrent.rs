use super::*;

impl ScopedMcpGate {
    pub(crate) async fn list_tools_from_mutex(
        gate: &tokio::sync::Mutex<Self>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ToolDef>, RuntimeError> {
        let (studio, ctx, allowed) = {
            let g = gate.lock().await;
            g.check()?;
            let Some(allowed) = g.allowlist.clone() else {
                return Ok(Vec::new());
            };
            (g.studio.clone(), g.ctx.clone(), allowed)
        };
        let mut tools = crate::native_loop::interruptible(cancel, studio.list_tools(&ctx)).await?;
        let _ = validate_and_compile_tool_schemas(&tools)?;
        tools.retain(|t| allowed.contains(&t.name));
        Ok(tools)
    }

    pub(crate) async fn call_tool_from_mutex(
        gate: &tokio::sync::Mutex<Self>,
        call: ToolCall,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, RuntimeError> {
        let digest = call_param_digest(&call.name, &call.arguments);

        struct PrimaryAdmission {
            studio: Arc<dyn StudioPlugin>,
            ctx: StudioSessionCtx,
            allowed: HashSet<String>,
            lost_lease: CancellationToken,
            guard: InFlightCleanupGuard,
        }

        enum Admission {
            Completed(ToolResult),
            Coalesce(
                watch::Receiver<Option<Result<ToolResult, String>>>,
                CancellationToken,
            ),
            Primary(Box<PrimaryAdmission>),
        }

        let admission = {
            let g = gate.lock().await;
            g.check()?;
            if g.sealed || g.leases.lost_lease.is_cancelled() {
                return Err(RuntimeError::Conflict(
                    "studio session closed or lease lost".into(),
                ));
            }
            let Some(allowed) = g.allowlist.clone() else {
                return Err(RuntimeError::Unauthorized(
                    "tool outside session allowlist".into(),
                ));
            };
            if !allowed.contains(&call.name) {
                return Err(RuntimeError::Unauthorized(
                    "tool outside session allowlist".into(),
                ));
            }
            if let Some((prev_digest, result)) = g.completed_calls.get(&call.call_id) {
                if prev_digest != &digest {
                    return Err(RuntimeError::InvalidArgument(
                        "tool call ID reused with different arguments".into(),
                    ));
                }
                Admission::Completed(result.clone())
            } else {
                let key = (g.session_scope_id.clone(), call.call_id.clone());
                let mut in_flight = g.in_flight_calls.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(existing) = in_flight.get(&key) {
                    if existing.param_digest != digest {
                        return Err(RuntimeError::InvalidArgument(
                            "tool call ID reused with different arguments".into(),
                        ));
                    }
                    Admission::Coalesce(existing.tx.subscribe(), g.leases.lost_lease.clone())
                } else {
                    let (tx, _rx) = watch::channel(None);
                    in_flight.insert(
                        key.clone(),
                        InFlightCall {
                            param_digest: digest.clone(),
                            tx: tx.clone(),
                        },
                    );
                    Admission::Primary(Box::new(PrimaryAdmission {
                        studio: g.studio.clone(),
                        ctx: g.ctx.clone(),
                        allowed,
                        lost_lease: g.leases.lost_lease.clone(),
                        guard: InFlightCleanupGuard {
                            gate_key: key,
                            tx: Some(tx),
                            gate_in_flight: g.in_flight_calls.clone(),
                        },
                    }))
                }
            }
        };

        let (studio, ctx, allowed, lost_lease, in_flight_guard) = match admission {
            Admission::Completed(res) => return Ok(res),
            Admission::Coalesce(mut rx, lost_lease) => {
                let waited = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(error("turn cancelled")),
                    _ = lost_lease.cancelled() => {
                        return Err(RuntimeError::Conflict("studio lease expired".into()));
                    }
                    res = rx.wait_for(|opt| opt.is_some()) => res,
                };
                return match waited {
                    Ok(guard) => match guard.as_ref().expect("wait_for ensured Some") {
                        Ok(res) => Ok(res.clone()),
                        Err(msg) => Err(error(msg.clone())),
                    },
                    Err(_) => Err(error("in-flight MCP tool call channel closed")),
                };
            }
            Admission::Primary(primary) => (
                primary.studio,
                primary.ctx,
                primary.allowed,
                primary.lost_lease,
                primary.guard,
            ),
        };

        let outcome = Self::execute_primary_from_mutex(
            gate, studio, ctx, allowed, lost_lease, call, digest, cancel,
        )
        .await;

        let broadcast_payload = match &outcome {
            Ok(res) => Ok(res.clone()),
            Err(err) => Err(err.to_string()),
        };
        in_flight_guard.publish(broadcast_payload);
        outcome
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "runs primary admitted MCP tool call outside gate lock"
    )]
    async fn execute_primary_from_mutex(
        gate: &tokio::sync::Mutex<Self>,
        studio: Arc<dyn StudioPlugin>,
        ctx: StudioSessionCtx,
        allowed: HashSet<String>,
        lost_lease: CancellationToken,
        call: ToolCall,
        digest: String,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, RuntimeError> {
        let tools = crate::native_loop::interruptible(cancel, studio.list_tools(&ctx)).await?;
        let compiled_schemas = validate_and_compile_tool_schemas(&tools)?;
        let def = tools
            .into_iter()
            .find(|d| d.name == call.name && allowed.contains(&d.name))
            .ok_or_else(|| RuntimeError::Unauthorized("tool outside session allowlist".into()))?;
        let compiled = compiled_schemas
            .get(&def.name)
            .ok_or_else(|| error("compiled schema missing for tool"))?;
        validate_compiled_arguments(compiled, &call.arguments)?;

        let (mut ctx_for_bind, workspace, retainer, active_write_resources) = {
            let mut g = gate.lock().await;
            if g.sealed || g.leases.lost_lease.is_cancelled() {
                return Err(RuntimeError::Conflict(
                    "studio session closed or lease lost".into(),
                ));
            }
            if def.is_write && g.uncertain_write.load(Ordering::Acquire) {
                return Err(RuntimeError::Conflict(
                    "write tools blocked after uncertain write failure".into(),
                ));
            }
            g.guard.step()?;
            (
                g.ctx.clone(),
                g.workspace.clone(),
                g.leases.retainer(),
                g.active_write_resources.clone(),
            )
        };

        let mut write_resource_guard: Option<ActiveWriteResourcesGuard> = None;
        if def.is_write {
            if let Some(binding) = &workspace {
                binding.bind(&mut ctx_for_bind, &*studio).await?;
            }
            let raw_keys = studio.resolve_lease_keys(&call.name, &call.arguments);
            let mut normalized_keys = BTreeSet::new();
            for raw in &raw_keys {
                let norm = studio
                    .normalize_lease_key(&ctx_for_bind.root_path, raw)
                    .map_err(map_schema_error)?;
                normalized_keys.insert(norm);
            }
            let normalized_vec: Vec<String> = normalized_keys.into_iter().collect();

            // Serialize overlapping normalized write targets within the same session.
            if !normalized_vec.is_empty() {
                loop {
                    let wait_notify = {
                        let mut map = active_write_resources
                            .lock()
                            .unwrap_or_else(|p| p.into_inner());
                        if let Some(busy) = normalized_vec.iter().find_map(|k| map.get(k).cloned())
                        {
                            Some(busy.notified_owned())
                        } else {
                            let notify = Arc::new(Notify::new());
                            for k in &normalized_vec {
                                map.insert(k.clone(), Arc::clone(&notify));
                            }
                            write_resource_guard = Some(ActiveWriteResourcesGuard {
                                keys: normalized_vec.clone(),
                                notify,
                                active: active_write_resources.clone(),
                            });
                            None
                        }
                    };
                    match wait_notify {
                        Some(notified) => {
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => return Err(error("turn cancelled")),
                                _ = lost_lease.cancelled() => {
                                    return Err(RuntimeError::Conflict("studio lease expired".into()));
                                }
                                () = notified => {}
                            }
                        }
                        None => break,
                    }
                }
            }

            retainer.acquire(raw_keys).await?;
        }

        let (safe_call, ctx_exec, uncertain_write) = {
            let mut g = gate.lock().await;
            if g.sealed || g.leases.lost_lease.is_cancelled() {
                return Err(RuntimeError::Conflict(
                    "studio session closed or lease lost".into(),
                ));
            }
            if def.is_write && g.uncertain_write.load(Ordering::Acquire) {
                return Err(RuntimeError::Conflict(
                    "write tools blocked after uncertain write failure".into(),
                ));
            }
            if workspace.is_some() {
                g.ctx.root_path = ctx_for_bind.root_path.clone();
            }
            g.finish_text();
            g.verify_generation = g.verify_generation.wrapping_add(1);
            let safe_call = g.redactor.call(&call);
            let _ = g.events.send(RuntimeEvent::ToolCallStarted {
                thread_id: g.ctx.thread_id.clone(),
                turn_id: g.turn.clone(),
                tool: safe_call.name.clone(),
                call_id: safe_call.call_id.clone(),
                args_preview: safe_call.arguments.to_string().chars().take(256).collect(),
            });
            if def.is_write || matches!(call.name.as_str(), "os_delegate" | "os_delegate_start") {
                g.mark_write_committed();
            }
            (safe_call, g.ctx.clone(), g.uncertain_write.clone())
        };

        let started = Instant::now();
        let (writer_cancel, lost_bridge) = combined_writer_cancel(cancel, &lost_lease);
        let result = if def.is_write {
            let studio_task = studio.clone();
            let ctx_task = ctx_exec.clone();
            let call_task = call.clone();
            let cancel_task = writer_cancel.clone();
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                let res = std::panic::AssertUnwindSafe(crate::native_loop::call_tool_cancellable(
                    &*studio_task,
                    &ctx_task,
                    &call_task,
                    &cancel_task,
                ))
                .catch_unwind()
                .await;
                if !matches!(&res, Ok(Ok(r)) if r.ok || !r.wrote_targets.is_empty()) {
                    uncertain_write.store(true, Ordering::Release);
                }
                drop(write_resource_guard);
                retainer.release_if_orphaned().await;
                let _ = done_tx.send(res);
            });
            match done_rx.await {
                Ok(Ok(res)) => res,
                Ok(Err(payload)) => Err(crate::runtime::format_panic_error(
                    "studio write tool panicked",
                    payload,
                )),
                Err(_) => Err(error("write tool task aborted")),
            }
        } else {
            crate::native_loop::call_tool_cancellable(&*studio, &ctx_exec, &call, &writer_cancel)
                .await
        };
        lost_bridge.abort();
        if let Some(binding) = &workspace
            && result.as_ref().is_ok_and(|r| r.workspace_released)
        {
            binding.tool_returned().await;
        }
        if def.is_write && lost_lease.is_cancelled() {
            return Err(RuntimeError::Conflict(
                "studio lease lost during write execution".into(),
            ));
        }
        let state =
            crate::native_loop::interruptible(cancel, studio.render_context(&ctx_exec)).await;

        let mut g = gate.lock().await;
        let mut r = result.unwrap_or_else(|e| ToolResult {
            ok: false,
            content: vec![json!({"type":"text","text":e.to_string()})],
            wrote_targets: vec![],
            workspace_released: false,
        });
        if !r.wrote_targets.is_empty() {
            g.mark_write_committed();
        }
        g.targets.extend(r.wrote_targets.iter().cloned());
        r = g.redactor.result(r);
        let _ = g.events.send(RuntimeEvent::ToolCallFinished {
            thread_id: g.ctx.thread_id.clone(),
            turn_id: g.turn.clone(),
            tool: safe_call.name.clone(),
            call_id: safe_call.call_id.clone(),
            ok: r.ok,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            wrote_targets: r.wrote_targets.clone(),
        });
        if let Ok(state) = &state
            && g.state_hash.as_ref() != Some(&state.state_hash)
        {
            r.content.push(json!({"type":"text","text":format!("<studio_state_delta>{}</studio_state_delta>",g.redactor.text(&state.state))}));
            g.state_hash = Some(state.state_hash.clone());
        }
        g.transcript.messages.push(CanonicalMessage::Assistant {
            text: String::new(),
            calls: vec![safe_call.clone()],
            native: None,
        });
        g.record_completed_call(call.call_id, digest, r.clone());
        g.verify_generation = g.verify_generation.wrapping_add(1);
        g.transcript.messages.push(CanonicalMessage::Tool {
            call: safe_call,
            result: r.clone(),
        });
        state
            .map(|_| r)
            .map_err(|e| error(g.redactor.text(&e.to_string())))
    }
}
