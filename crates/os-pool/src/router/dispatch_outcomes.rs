// Rust guideline compliant 2026-10-09

//! Dispatch-ledger-scoped outcome transitions and ambiguity escalation.

use std::sync::atomic::Ordering as AtomicOrdering;

use os_db::rusqlite::OptionalExtension;

use super::{ALERT_SEQ, AmbiguousAlert, ManagedPoolRouter, TrackedAlert};
use crate::util::{lock, now_ms};
use crate::{EndpointOutcome, PoolError, pool_db};

impl ManagedPoolRouter {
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
        let outcome = match outcome {
            EndpointOutcome::AuthInvalid { .. }
            | EndpointOutcome::RateLimited { .. }
            | EndpointOutcome::QuotaExhausted { .. }
            | EndpointOutcome::ServerError { .. }
                if entry_status.as_deref() == Some("submitting") =>
            {
                EndpointOutcome::Ambiguous {
                    job_id: job_id.to_owned(),
                    detail: format!("upstream did not confirm an unbilled rejection: {outcome:?}"),
                }
            }
            other => other,
        };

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
                self.mark_dispatch_row_ambiguous(
                    job_id,
                    dispatch_epoch,
                    owner_lease_id,
                    &detail,
                    now,
                )?;
            }

            let (_, _, clear_sticky) = self.apply_in_memory_outcome_with_meta(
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

            if has_ledger_row && self.attached_db().is_some() {
                return self.refresh_breakers_sync();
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

        if has_ledger_row
            && matches!(outcome, EndpointOutcome::Ok { .. })
            && entry_status.as_deref() != Some("completed")
        {
            self.record_dispatch_completed_with_lease(
                job_id,
                dispatch_epoch,
                owner_lease_id,
                None,
            )?;
        }

        let (_, _, clear_sticky) =
            self.apply_in_memory_outcome_with_meta(&endpoint_id, expected_gen, None, outcome, now);
        if clear_sticky {
            let mut sticky = lock(&self.inner.sticky);
            sticky.retain(|_, id| id.as_str() != endpoint_id.as_str());
        }
        Ok(())
    }

    fn mark_dispatch_row_ambiguous(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: Option<&str>,
        detail: &str,
        now: i64,
    ) -> Result<(), PoolError> {
        if let Some(db) = self.attached_db() {
            let transitioned = pool_db::mark_dispatch_ambiguous_with_lease(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                detail,
                now,
            )?;
            if !transitioned {
                return Err(PoolError::Storage(format!(
                    "cannot mark dispatch `{job_id}` (epoch {dispatch_epoch}) ambiguous: active owner lease mismatch"
                )));
            }
            return Ok(());
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Err(PoolError::Storage(format!("dispatch `{job_id}` not found")));
        };
        let can_mark = entry.dispatch_epoch == dispatch_epoch
            && match entry.status.as_str() {
                "submitting" | "accepted" | "resolved" => {
                    owner_lease_id.is_none()
                        || entry.owner_lease_id() == owner_lease_id
                        || entry.lease_expires_at_ms().unwrap_or(0) <= now
                }
                "publishing" => {
                    owner_lease_id.is_some()
                        && entry.owner_lease_id() == owner_lease_id
                        && entry.lease_expires_at_ms().is_some_and(|t| t > now)
                }
                "ambiguous" => true,
                _ => false,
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
        Ok(())
    }
}
