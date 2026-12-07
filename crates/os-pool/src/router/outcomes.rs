// Rust guideline compliant 2026-10-09

//! Endpoint health transitions and durable accounting for ambiguous media jobs.

use super::{
    ALERT_SEQ, AmbiguousAlert, DEFAULT_QUOTA_PAUSE_MS, EndpointHealth, ManagedPoolRouter,
    RATE_LIMIT_BASE_MS, RATE_LIMIT_CAP_MS, SERVER_ERROR_BASE_MS, SERVER_ERROR_CAP_MS, TrackedAlert,
    exponential_delay_ms,
};
use crate::{
    EndpointOutcome, PoolError, pool_db,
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

    /// On a storage error the job stays latched and its write is retried on the next check.
    pub fn try_record_outcome(
        &self,
        endpoint_id: &str,
        outcome: EndpointOutcome,
    ) -> Result<(), PoolError> {
        let now = now_ms();
        let (alert_record, clear_sticky) = self.apply_in_memory_outcome(endpoint_id, outcome, now);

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
        let now = now_ms();
        let dispatch_meta = if let Some(entry) = self.lookup_dispatch_by_job_id(job_id)? {
            if entry.dispatch_epoch != dispatch_epoch {
                return Err(PoolError::Storage(format!(
                    "dispatch epoch mismatch for job `{job_id}`: expected {}, got {dispatch_epoch}",
                    entry.dispatch_epoch
                )));
            }
            Some((entry.pool_id, entry.endpoint_id, entry.driver_id, true))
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
            from_media.map(|(p, e, d)| (p, e, d, false))
        } else {
            None
        };

        let Some((pool_id, endpoint_id, driver_id, has_ledger_row)) = dispatch_meta else {
            return Err(PoolError::Storage(format!(
                "dispatch entry for job `{job_id}` (epoch {dispatch_epoch}) not found"
            )));
        };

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
            let (_, clear_sticky) = self.apply_in_memory_outcome(
                &endpoint_id,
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

            if has_ledger_row {
                if let Some(db) = self.attached_db() {
                    pool_db::mark_dispatch_ambiguous(&db, job_id, dispatch_epoch, now)?;
                } else if let Some(entry) = lock(&self.inner.dispatches).get_mut(job_id) {
                    entry.status = "ambiguous".to_owned();
                    entry.updated_at_ms = now;
                }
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

        let (_, clear_sticky) = self.apply_in_memory_outcome(&endpoint_id, outcome, now);
        if clear_sticky {
            let mut sticky = lock(&self.inner.sticky);
            sticky.retain(|_, id| id.as_str() != endpoint_id.as_str());
        }
        if has_ledger_row {
            if is_ok {
                if let Some(db) = self.attached_db() {
                    let _ =
                        pool_db::record_dispatch_completed(&db, job_id, dispatch_epoch, None, now);
                } else if let Some(entry) = lock(&self.inner.dispatches).get_mut(job_id)
                    && matches!(entry.status.as_str(), "submitting" | "accepted")
                {
                    entry.status = "completed".to_owned();
                    entry.updated_at_ms = now;
                }
            } else if !is_ambiguous {
                if let Some(db) = self.attached_db() {
                    pool_db::mark_dispatch_failed_if_submitting(&db, job_id, dispatch_epoch, now)?;
                } else if let Some(entry) = lock(&self.inner.dispatches).get_mut(job_id)
                    && entry.status == "submitting"
                {
                    entry.status = "failed".to_owned();
                    entry.updated_at_ms = now;
                }
            }
        }
        Ok(())
    }

    fn apply_in_memory_outcome(
        &self,
        endpoint_id: &str,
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
                state.consecutive_rate_limits = 0;
                state.consecutive_server_errors = 0;
                if !state.health.is_fail_closed() {
                    state.health = EndpointHealth::Healthy;
                }
            }
            EndpointOutcome::RateLimited { retry_after_ms } => {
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
