// Rust guideline compliant 2026-10-09

//! Endpoint health transitions and durable accounting for ambiguous media jobs.

use super::{
    ALERT_SEQ, AmbiguousAlert, DEFAULT_QUOTA_PAUSE_MS, EndpointHealth, ManagedPoolRouter,
    RATE_LIMIT_BASE_MS, RATE_LIMIT_CAP_MS, SERVER_ERROR_BASE_MS, SERVER_ERROR_CAP_MS, TrackedAlert,
    exponential_delay_ms,
};
use crate::{
    EndpointOutcome, PoolError, PoolLease, pool_db,
    util::{lock, now_ms, saturating_add_ms},
};
use os_db::rusqlite::OptionalExtension;
use std::sync::atomic::Ordering as AtomicOrdering;

impl ManagedPoolRouter {
    /// Alias for callers that prefer an explicit verb on the router.
    pub fn report_outcome(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }

    /// Inherent mirror of [`PoolRouter::report`], so simple call sites do not
    /// need to import the trait just to submit an outcome.
    pub fn report(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        self.record_outcome(endpoint_id, outcome);
    }

    /// Record an outcome reported by the transport layer.
    pub fn record_outcome(&self, endpoint_id: &str, outcome: EndpointOutcome) {
        if let Err(error) = self.try_record_outcome(endpoint_id, outcome) {
            let mut breakers = lock(&self.inner.ambiguities);
            breakers.record_persist_error(&error);
        }
    }

    /// Record an outcome scoped to a specific [`PoolLease`] generation and attempt id.
    pub fn record_lease_outcome(&self, lease: &PoolLease, outcome: EndpointOutcome) {
        if let Err(error) = self.try_record_lease_outcome(lease, outcome) {
            let mut breakers = lock(&self.inner.ambiguities);
            breakers.record_persist_error(&error);
        }
    }

    /// Record an outcome scoped to `(endpoint_id, endpoint_generation, attempt_id)`.
    pub fn record_outcome_at_attempt(
        &self,
        endpoint_id: &str,
        endpoint_generation: u64,
        attempt_id: u64,
        outcome: EndpointOutcome,
    ) {
        if let Err(error) = self.try_record_outcome_at_attempt(
            endpoint_id,
            endpoint_generation,
            attempt_id,
            outcome,
        ) {
            let mut breakers = lock(&self.inner.ambiguities);
            breakers.record_persist_error(&error);
        }
    }

    /// On a storage error the job stays latched and its write is retried on the next check.
    pub fn try_record_outcome(
        &self,
        endpoint_id: &str,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        self.try_record_outcome_with_meta(endpoint_id, None, None, outcome)
    }

    /// Lease-scoped variant of [`Self::try_record_outcome`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if persisting an ambiguous breaker fails.
    pub fn try_record_lease_outcome(
        &self,
        lease: &PoolLease,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        self.try_record_outcome_with_meta(
            &lease.endpoint.id,
            Some(lease.generation),
            (lease.attempt_id > 0).then_some(lease.attempt_id),
            outcome,
        )
    }

    /// Attempt-scoped variant of [`Self::try_record_outcome`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if persisting an ambiguous breaker fails.
    pub fn try_record_outcome_at_attempt(
        &self,
        endpoint_id: &str,
        endpoint_generation: u64,
        attempt_id: u64,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        self.try_record_outcome_with_meta(
            endpoint_id,
            Some(endpoint_generation),
            Some(attempt_id),
            outcome,
        )
    }

    fn try_record_outcome_with_meta(
        &self,
        endpoint_id: &str,
        expected_generation: Option<u64>,
        attempt_id: Option<u64>,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        let now = now_ms();
        let (alert_record, clear_sticky) = self.apply_in_memory_outcome_with_meta(
            endpoint_id,
            expected_generation,
            attempt_id,
            outcome,
            now,
        );

        if clear_sticky {
            let mut sticky = lock(&self.inner.sticky);
            sticky.retain(|_, id| id.as_str() != endpoint_id);
        }
        if let Some(record) = alert_record {
            lock(&self.inner.ambiguities).push_alert(record);
            self.refresh_breakers_sync()?;
        }
        Ok(())
    }

    /// Records a dispatch-scoped outcome (`Ok`, `Ambiguous`, etc.) against `job_dispatch_ledger`
    /// and the ambiguity breaker ledger even if `remove_endpoint` already removed the endpoint
    /// from in-memory routing tables.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing or has a mismatched
    /// `dispatch_epoch`, or if persisting ambiguity/ledger state fails.
    pub fn try_record_outcome_for_dispatch(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        self.try_record_outcome_for_dispatch_with_lease(job_id, dispatch_epoch, None, outcome)
    }

    /// Owner-lease-validated variant of [`Self::try_record_outcome_for_dispatch`].
    ///
    /// When `owner_lease_id` is supplied, concurrent callers without the active owner's lease id
    /// cannot poison an unexpired `'submitting'` row into `'ambiguous'` or `'failed'`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing, has a mismatched epoch or
    /// owner lease, or if persisting ambiguity/ledger state fails.
    pub fn try_record_outcome_for_dispatch_with_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: Option<&str>,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        let now = now_ms();
        let dispatch_meta = if let Some(entry) = self.lookup_dispatch_by_job_id(job_id)? {
            if entry.dispatch_epoch != dispatch_epoch {
                return Err(PoolError::Storage(format!(
                    "dispatch epoch mismatch for job `{job_id}`: expected {}, got {dispatch_epoch}",
                    entry.dispatch_epoch
                )));
            }
            Some((
                entry.pool_id,
                entry.endpoint_id,
                entry.endpoint_generation,
                entry.driver_id,
                Some(entry.status),
                true,
            ))
        } else if let Some(db) = self.attached_db() {
            let from_media: Option<(String, String, String)> = db
                .with_conn(|conn| {
                    Ok(conn
                        .query_row(
                            "SELECT pool_id, endpoint_id, driver_id FROM telemetry_media_jobs WHERE job_id = ?1",
                            [job_id],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                        )
                        .optional()?)
                })
                .map_err(pool_db::storage)?;
            from_media.map(|(p, e, d)| (p, e, 0, d, None, false))
        } else {
            None
        };

        let Some((
            pool_id,
            endpoint_id,
            endpoint_generation,
            driver_id,
            entry_status,
            has_ledger_row,
        )) = dispatch_meta
        else {
            return Err(PoolError::Storage(format!(
                "dispatch entry for job `{job_id}` (epoch {dispatch_epoch}) not found"
            )));
        };

        let expected_gen = (endpoint_generation > 0).then_some(endpoint_generation);
        let is_ambiguous = matches!(&outcome, EndpointOutcome::Ambiguous { .. });
        let is_ok = matches!(&outcome, EndpointOutcome::Ok { .. });

        if let EndpointOutcome::Ambiguous {
            job_id: outcome_job_id,
            detail,
        } = outcome
        {
            if !outcome_job_id.trim().is_empty() && outcome_job_id != job_id {
                return Err(PoolError::Storage(format!(
                    "ambiguous outcome job_id `{outcome_job_id}` does not match dispatch `{job_id}`"
                )));
            }
            if has_ledger_row {
                if let Some(db) = self.attached_db() {
                    let transitioned = pool_db::mark_dispatch_ambiguous_with_lease(
                        &db,
                        job_id,
                        dispatch_epoch,
                        owner_lease_id,
                        now,
                    )?;
                    if !transitioned {
                        return Err(PoolError::Storage(format!(
                            "cannot mark dispatch `{job_id}` (epoch {dispatch_epoch}) ambiguous: active owner lease mismatch"
                        )));
                    }
                } else {
                    let mut dispatches = lock(&self.inner.dispatches);
                    let Some(entry) = dispatches.get_mut(job_id) else {
                        return Err(PoolError::Storage(format!("dispatch `{job_id}` not found")));
                    };
                    let can_mark = match owner_lease_id {
                        Some(lid) => match entry.status.as_str() {
                            "submitting" => {
                                entry.owner_lease_id() == Some(lid)
                                    || entry.lease_expires_at_ms().unwrap_or(0) <= now
                            }
                            "accepted" | "ambiguous" => true,
                            _ => false,
                        },
                        None => true,
                    };
                    if !can_mark {
                        return Err(PoolError::Storage(format!(
                            "cannot mark dispatch `{job_id}` (epoch {dispatch_epoch}) ambiguous: active owner lease mismatch"
                        )));
                    }
                    entry.status = "ambiguous".to_owned();
                    entry.lease_meta.ambiguous_ever = true;
                    entry.lease_meta.owner_lease_id = None;
                    entry.lease_meta.lease_expires_at_ms = None;
                    entry.updated_at_ms = now;
                }
            }

            let (_, clear_sticky) = self.apply_in_memory_outcome_with_meta(
                &endpoint_id,
                expected_gen,
                None,
                EndpointOutcome::Ambiguous {
                    job_id: job_id.to_owned(),
                    detail: detail.clone(),
                },
                now,
            );
            if clear_sticky {
                let mut sticky = lock(&self.inner.sticky);
                sticky.retain(|_, id| id.as_str() != endpoint_id.as_str());
            }

            let seq = ALERT_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
            let record = TrackedAlert {
                alert: AmbiguousAlert {
                    alert_id: format!("ambiguous-{now}-{}-{seq}", std::process::id()),
                    pool_id,
                    endpoint_id,
                    job_id: job_id.to_owned(),
                    detail,
                    created_at_ms: now,
                    resolved: false,
                    resolved_at_ms: None,
                },
                driver_id,
                needs_save: true,
                drained: false,
            };
            lock(&self.inner.ambiguities).push_alert(record);
            self.refresh_breakers_sync()?;
            return Ok(());
        }

        if has_ledger_row {
            if is_ok {
                if entry_status.as_deref() != Some("completed") {
                    if let Some(db) = self.attached_db() {
                        pool_db::record_dispatch_completed_with_lease(
                            &db,
                            job_id,
                            dispatch_epoch,
                            owner_lease_id,
                            None,
                            now,
                        )?;
                    } else {
                        let mut dispatches = lock(&self.inner.dispatches);
                        let Some(entry) = dispatches.get_mut(job_id) else {
                            return Err(PoolError::Storage(format!(
                                "dispatch `{job_id}` not found"
                            )));
                        };
                        let lease_matches = match entry.status.as_str() {
                            "resolved" => true,
                            "submitting" | "accepted" => owner_lease_id.is_none_or(|lid| {
                                entry.owner_lease_id().is_none()
                                    || entry.owner_lease_id() == Some(lid)
                            }),
                            _ => false,
                        };
                        if !lease_matches {
                            return Err(PoolError::Storage(format!(
                                "cannot complete dispatch `{job_id}` (epoch {dispatch_epoch})"
                            )));
                        }
                        entry.status = "completed".to_owned();
                        entry.lease_meta.lease_expires_at_ms = None;
                        entry.updated_at_ms = now;
                    }
                }
            } else if !is_ambiguous {
                if let Some(db) = self.attached_db() {
                    pool_db::mark_dispatch_failed_if_submitting_with_lease(
                        &db,
                        job_id,
                        dispatch_epoch,
                        owner_lease_id,
                        now,
                    )?;
                } else if let Some(entry) = lock(&self.inner.dispatches).get_mut(job_id)
                    && entry.status == "submitting"
                    && owner_lease_id.is_none_or(|lid| entry.owner_lease_id() == Some(lid))
                {
                    entry.status = "failed".to_owned();
                    entry.lease_meta.owner_lease_id = None;
                    entry.lease_meta.lease_expires_at_ms = None;
                    entry.updated_at_ms = now;
                }
            }
        }

        let (_, clear_sticky) =
            self.apply_in_memory_outcome_with_meta(&endpoint_id, expected_gen, None, outcome, now);
        if clear_sticky {
            let mut sticky = lock(&self.inner.sticky);
            sticky.retain(|_, id| id.as_str() != endpoint_id.as_str());
        }
        Ok(())
    }

    fn apply_in_memory_outcome_with_meta(
        &self,
        endpoint_id: &str,
        expected_generation: Option<u64>,
        attempt_id: Option<u64>,
        outcome: EndpointOutcome,
        now: i64,
    ) -> (Option<TrackedAlert>, bool) {
        let mut alert_record = None;
        let mut clear_sticky = false;
        let mut endpoints = lock(&self.inner.endpoints);
        let Some(state) = endpoints
            .iter_mut()
            .find(|state| state.endpoint.id == endpoint_id)
        else {
            return (None, false);
        };
        if let Some(expected) = expected_generation
            && state.generation != expected
        {
            return (None, false);
        }
        let mut fences = lock(&self.inner.outcome_fences);
        let fence = fences.entry(endpoint_id.to_owned()).or_default();
        let pool_id = state.endpoint.pool_id.clone();
        let terminal = state.health.is_fail_closed();
        match outcome {
            EndpointOutcome::Ok { latency_ms } => {
                state.last_latency_ms = Some(latency_ms);
                let sample = latency_ms as f64;
                state.latency_ema_ms = Some(match state.latency_ema_ms {
                    Some(previous) => previous * 0.7 + sample * 0.3,
                    None => sample,
                });
                let stale_before_cooldown = attempt_id.is_some_and(|aid| {
                    fence
                        .last_cooldown
                        .is_some_and(|(fg, fa)| fg == state.generation && aid < fa)
                });
                let active_cooldown = match state.health {
                    EndpointHealth::RateLimited { until_ms, .. }
                    | EndpointHealth::QuotaExhausted { until_ms, .. } => now < until_ms,
                    _ => false,
                };
                let active_quota_exhausted = matches!(
                    state.health,
                    EndpointHealth::QuotaExhausted { until_ms, .. } if now < until_ms
                );
                // Prevent stale `Ok` (from an earlier attempt) or un-tagged `Ok` from clearing an
                // active RateLimited / QuotaExhausted cooldown; update latency metrics only.
                let preserve_cooldown = stale_before_cooldown
                    || active_quota_exhausted
                    || (attempt_id.is_none() && active_cooldown);
                if !preserve_cooldown {
                    state.consecutive_rate_limits = 0;
                    state.consecutive_server_errors = 0;
                    if !state.health.is_fail_closed() {
                        state.health = EndpointHealth::Healthy;
                    }
                }
            }
            EndpointOutcome::RateLimited { retry_after_ms } => {
                if let Some(aid) = attempt_id {
                    fence.last_cooldown = match fence.last_cooldown {
                        Some((fg, fa)) if fg == state.generation && fa >= aid => Some((fg, fa)),
                        _ => Some((state.generation, aid)),
                    };
                }
                state.consecutive_rate_limits = state.consecutive_rate_limits.saturating_add(1);
                state.consecutive_server_errors = 0;
                let attempts = state.consecutive_rate_limits;
                let delay_ms = match retry_after_ms {
                    Some(ms) => ms.clamp(1, 86_400_000),
                    None => exponential_delay_ms(RATE_LIMIT_BASE_MS, attempts, RATE_LIMIT_CAP_MS),
                };
                if !terminal {
                    state.health = EndpointHealth::RateLimited {
                        until_ms: saturating_add_ms(now, delay_ms),
                        attempts,
                    };
                }
            }
            EndpointOutcome::QuotaExhausted {
                resets_at_ms,
                window,
            } => {
                if let Some(aid) = attempt_id {
                    fence.last_cooldown = match fence.last_cooldown {
                        Some((fg, fa)) if fg == state.generation && fa >= aid => Some((fg, fa)),
                        _ => Some((state.generation, aid)),
                    };
                }
                let until_ms =
                    resets_at_ms.unwrap_or_else(|| saturating_add_ms(now, DEFAULT_QUOTA_PAUSE_MS));
                if !terminal {
                    state.health = EndpointHealth::QuotaExhausted { until_ms, window };
                }
                state.remaining_fraction = Some(0.0);
                state.resets_at_ms = Some(until_ms);
                state.quota_window = Some(window);
            }
            EndpointOutcome::AuthInvalid { reason } => {
                let _ = reason;
                state.health = EndpointHealth::AuthInvalid { since_ms: now };
                state.consecutive_rate_limits = 0;
                state.consecutive_server_errors = 0;
                clear_sticky = true;
            }
            EndpointOutcome::ServerError { status } => {
                let _ = status;
                if let Some(aid) = attempt_id {
                    fence.last_cooldown = match fence.last_cooldown {
                        Some((fg, fa)) if fg == state.generation && fa >= aid => Some((fg, fa)),
                        _ => Some((state.generation, aid)),
                    };
                }
                state.consecutive_server_errors = state.consecutive_server_errors.saturating_add(1);
                state.consecutive_rate_limits = 0;
                let consecutive = state.consecutive_server_errors;
                let delay_ms =
                    exponential_delay_ms(SERVER_ERROR_BASE_MS, consecutive, SERVER_ERROR_CAP_MS);
                if !terminal {
                    state.health = EndpointHealth::ServerError {
                        until_ms: saturating_add_ms(now, delay_ms),
                        consecutive,
                    };
                }
            }
            EndpointOutcome::Ambiguous { job_id, detail } => {
                state.consecutive_rate_limits = 0;
                state.consecutive_server_errors = 0;
                clear_sticky = true;
                let seq = ALERT_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
                let driver_id = match &state.endpoint.endpoint_kind {
                    crate::EndpointKind::MediaDriver { driver_id, .. } => driver_id.clone(),
                    _ => "unknown".into(),
                };
                alert_record = Some(TrackedAlert {
                    alert: AmbiguousAlert {
                        alert_id: format!("ambiguous-{now}-{}-{seq}", std::process::id()),
                        pool_id,
                        endpoint_id: endpoint_id.to_string(),
                        job_id,
                        detail,
                        created_at_ms: now,
                        resolved: false,
                        resolved_at_ms: None,
                    },
                    driver_id,
                    needs_save: true,
                    drained: false,
                });
            }
        }
        (alert_record, clear_sticky)
    }
}
