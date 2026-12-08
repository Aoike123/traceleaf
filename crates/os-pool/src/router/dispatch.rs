// Rust guideline compliant 2026-10-09

//! Media dispatch ledger intent, lease CAS transitions, and `#rN` slot probing.

use std::collections::HashMap;
use std::sync::atomic::Ordering as AtomicOrdering;

use super::{ALERT_SEQ, AmbiguousAlert, ManagedPoolRouter, TrackedAlert};
use crate::pool_db::{DbClaimResult, logical_base_request_key, parse_slot_index};
use crate::util::{lock, now_ms};
use crate::{
    DEFAULT_SUBMIT_LEASE_TTL_MS, DispatchClaimDecision, DispatchIntent, DispatchIntentOptions,
    DispatchLeaseMeta, DispatchLedgerEntry, PoolError, ResumePollLeaseDecision, pool_db,
};

mod transitions;

impl ManagedPoolRouter {
    /// Looks up a previously persisted media dispatch intent by deterministic `request_key`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite query fails.
    pub fn lookup_dispatch_by_request_key(
        &self,
        request_key: &str,
    ) -> Result<Option<DispatchLedgerEntry>, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::lookup_dispatch_by_request_key(&db, request_key);
        }
        let dispatches = lock(&self.inner.dispatches);
        Ok(dispatches
            .values()
            .find(|entry| entry.request_key.as_deref() == Some(request_key))
            .cloned())
    }

    /// Looks up a persisted media dispatch ledger row by `job_id`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite query fails.
    pub fn lookup_dispatch_by_job_id(
        &self,
        job_id: &str,
    ) -> Result<Option<DispatchLedgerEntry>, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::lookup_dispatch_by_job_id(&db, job_id);
        }
        Ok(lock(&self.inner.dispatches).get(job_id).cloned())
    }

    /// Persists a media dispatch intent (`status = 'submitting'`) BEFORE outbound HTTP submit.
    ///
    /// Automatically assigns a fresh `owner_lease_id` and `lease_expires_at_ms`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if `intent` fails validation or violates `job_id`/`request_key` uniqueness.
    pub fn record_dispatch_intent(
        &self,
        intent: DispatchIntent,
    ) -> Result<DispatchLedgerEntry, PoolError> {
        self.record_dispatch_intent_with_options(intent, DispatchIntentOptions::default())
    }

    /// Persists a media dispatch intent (`status = 'submitting'`) with explicit lease and fingerprint options.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if `intent` fails validation or violates `job_id`/`request_key` uniqueness.
    pub fn record_dispatch_intent_with_options(
        &self,
        intent: DispatchIntent,
        options: DispatchIntentOptions,
    ) -> Result<DispatchLedgerEntry, PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::record_dispatch_intent_with_options(&db, &intent, &options, now);
        }
        if intent.job_id.trim().is_empty()
            || intent.pool_id.trim().is_empty()
            || intent.endpoint_id.trim().is_empty()
            || intent.driver_id.trim().is_empty()
        {
            return Err(PoolError::Storage(
                "dispatch intent requires non-empty job_id, pool_id, endpoint_id, and driver_id"
                    .into(),
            ));
        }
        let mut dispatches = lock(&self.inner.dispatches);
        if dispatches.contains_key(&intent.job_id) {
            return Err(PoolError::Storage(format!(
                "duplicate dispatch job_id `{}`",
                intent.job_id
            )));
        }
        let active_request_key = intent
            .request_key
            .as_deref()
            .map(logical_base_request_key)
            .map(str::to_owned);
        if let Some(ref rk) = intent.request_key
            && dispatches
                .values()
                .any(|entry| entry.request_key.as_deref() == Some(rk.as_str()))
        {
            return Err(PoolError::Storage(format!(
                "duplicate dispatch request_key `{rk}`"
            )));
        }
        if let Some(ref active_key) = active_request_key
            && dispatches.values().any(|entry| {
                entry.active_request_key() == Some(active_key.as_str())
                    && in_memory_row_holds_active_claim(entry)
            })
        {
            return Err(PoolError::Storage(format!(
                "active dispatch already claimed for logical request_key `{active_key}`"
            )));
        }
        let owner_lease_id = options
            .owner_lease_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| os_core::id::next_id("dlease"), str::to_owned);
        let ttl_ms = options
            .lease_ttl_ms
            .unwrap_or(DEFAULT_SUBMIT_LEASE_TTL_MS)
            .max(1);
        let lease_expires_at_ms = now.saturating_add(ttl_ms);
        let entry = DispatchLedgerEntry {
            job_id: intent.job_id.clone(),
            request_key: intent.request_key,
            dispatch_epoch: intent.dispatch_epoch,
            pool_id: intent.pool_id,
            endpoint_id: intent.endpoint_id,
            endpoint_generation: intent.endpoint_generation,
            driver_id: intent.driver_id,
            remote_job_id: None,
            status: "submitting".to_owned(),
            output_rel_path: intent.output_rel_path,
            created_at_ms: now,
            updated_at_ms: now,
            lease_meta: Box::new(DispatchLeaseMeta {
                owner_lease_id: Some(owner_lease_id),
                lease_expires_at_ms: Some(lease_expires_at_ms),
                ambiguous_ever: false,
                upstream_unbilled_proof: false,
                resolution_proof_json: None,
                request_fingerprint: options.request_fingerprint,
                active_request_key,
                protocol_transform_version: None,
            }),
        };
        dispatches.insert(intent.job_id, entry.clone());
        Ok(entry)
    }

    /// Atomically evaluates all `#rN` slots for `base_key` and claims the next free slot inside
    /// a single `IMMEDIATE` SQLite transaction (or synchronized lock), preventing concurrent
    /// retry-loop races (`#r1 -> #r2`) from ever issuing duplicate paid submissions.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite transaction or probe limit fails.
    #[expect(
        clippy::too_many_arguments,
        reason = "single atomic claim binds logical key, retry floor, intent, lease options, and transform version"
    )]
    pub fn claim_dispatch_slot_and_intent(
        &self,
        base_key: &str,
        explicit_idempotency: bool,
        max_probes: usize,
        expected_min_slot: Option<usize>,
        intent_template: DispatchIntent,
        options: DispatchIntentOptions,
        protocol_transform_version: Option<&str>,
    ) -> Result<DispatchClaimDecision, PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            match pool_db::claim_dispatch_slot_and_intent(
                &db,
                base_key,
                explicit_idempotency,
                max_probes,
                expected_min_slot,
                &intent_template,
                &options,
                protocol_transform_version,
                now,
            )? {
                DbClaimResult::Decision(decision) => return Ok(decision),
                DbClaimResult::ExpiredToAmbiguous { entry, reason } => {
                    db.notify_attention_wakeup();
                    self.refresh_breakers_sync()?;
                    return Ok(DispatchClaimDecision::FrozenAmbiguous {
                        job_id: entry.job_id,
                        reason,
                    });
                }
            }
        }

        let mut expired_to_record: Option<(DispatchLedgerEntry, String)> = None;
        let result = {
            let mut dispatches = lock(&self.inner.dispatches);
            let mut by_slot: HashMap<usize, DispatchLedgerEntry> = HashMap::new();
            for entry in dispatches.values() {
                if let Some(ref rk) = entry.request_key
                    && let Some(idx) = parse_slot_index(base_key, rk)
                    && idx < max_probes
                {
                    by_slot.insert(idx, entry.clone());
                }
            }

            let mut first_free: Option<usize> = None;
            let mut replay_candidate: Option<DispatchLedgerEntry> = None;
            let mut resume_candidate: Option<DispatchLedgerEntry> = None;
            let mut decision_early: Option<DispatchClaimDecision> = None;

            for attempt in 0..max_probes {
                let Some(entry) = by_slot.get(&attempt).cloned() else {
                    if expected_min_slot.is_none_or(|min| attempt >= min) && first_free.is_none() {
                        first_free = Some(attempt);
                    }
                    continue;
                };
                match entry.status.as_str() {
                    "submitting" | "publishing" => {
                        if let Some(expires_at) = entry.lease_expires_at_ms()
                            && expires_at > now
                        {
                            decision_early = Some(DispatchClaimDecision::InProgress {
                                job_id: entry.job_id,
                                lease_expires_at_ms: expires_at,
                            });
                            break;
                        }
                        if let Some(row) = dispatches.get_mut(&entry.job_id) {
                            row.status = "ambiguous".to_owned();
                            row.lease_meta.ambiguous_ever = true;
                            row.lease_meta.owner_lease_id = None;
                            row.lease_meta.lease_expires_at_ms = None;
                            row.updated_at_ms = now;
                        }
                        let reason = pool_db::expiry_detail(&entry.status).to_owned();
                        expired_to_record = Some((entry, reason));
                        break;
                    }
                    "ambiguous" => {
                        decision_early = Some(DispatchClaimDecision::FrozenAmbiguous {
                            job_id: entry.job_id,
                            reason: "media generation entered ambiguous fail-closed state"
                                .to_owned(),
                        });
                        break;
                    }
                    "accepted" => {
                        if entry
                            .remote_job_id
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty())
                        {
                            if resume_candidate.is_none() {
                                resume_candidate = Some(entry);
                            }
                        } else {
                            if let Some(row) = dispatches.get_mut(&entry.job_id) {
                                row.status = "ambiguous".to_owned();
                                row.lease_meta.ambiguous_ever = true;
                                row.lease_meta.owner_lease_id = None;
                                row.lease_meta.lease_expires_at_ms = None;
                                row.updated_at_ms = now;
                            }
                            expired_to_record = Some((
                                entry,
                                "accepted dispatch ledger row is missing remote_job_id".to_owned(),
                            ));
                            break;
                        }
                    }
                    "resolved" => {
                        if entry
                            .remote_job_id
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty())
                        {
                            if resume_candidate.is_none() {
                                resume_candidate = Some(entry);
                            }
                        } else if !entry.upstream_unbilled_proof() {
                            decision_early = Some(DispatchClaimDecision::FrozenAmbiguous {
                                job_id: entry.job_id,
                                reason: "dispatch frozen: prior ambiguity lacks unbilled proof"
                                    .to_owned(),
                            });
                            break;
                        } else if let Some(row) = dispatches.get_mut(&entry.job_id) {
                            row.lease_meta.active_request_key = None;
                        }
                    }
                    "completed" => {
                        if explicit_idempotency {
                            if replay_candidate.is_none() {
                                replay_candidate = Some(entry);
                            }
                        } else if expected_min_slot.is_some_and(|min| attempt >= min) {
                            decision_early = Some(DispatchClaimDecision::ConcurrentTakeover {
                                job_id: entry.job_id,
                            });
                            break;
                        }
                    }
                    "failed" => {}
                    other => {
                        return Err(PoolError::Storage(format!(
                            "unsupported dispatch ledger status `{other}` for job `{}`",
                            entry.job_id
                        )));
                    }
                }
            }

            if let Some(decision) = decision_early {
                Ok(decision)
            } else if expired_to_record.is_some() {
                Ok(DispatchClaimDecision::FrozenAmbiguous {
                    job_id: String::new(),
                    reason: String::new(),
                })
            } else if let Some(entry) = resume_candidate {
                Ok(DispatchClaimDecision::Resume { entry })
            } else if let Some(entry) = replay_candidate {
                Ok(DispatchClaimDecision::Replay { entry })
            } else if let Some(attempt_index) = first_free {
                if intent_template.job_id.trim().is_empty()
                    || intent_template.pool_id.trim().is_empty()
                    || intent_template.endpoint_id.trim().is_empty()
                    || intent_template.driver_id.trim().is_empty()
                {
                    return Err(PoolError::Storage(
                        "dispatch intent requires non-empty job_id, pool_id, endpoint_id, and driver_id"
                            .into(),
                    ));
                }
                let request_key = if attempt_index == 0 {
                    base_key.to_owned()
                } else {
                    format!("{base_key}#r{attempt_index}")
                };
                let owner_lease_id = options
                    .owner_lease_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| os_core::id::next_id("dlease"), str::to_owned);
                let ttl_ms = options
                    .lease_ttl_ms
                    .unwrap_or(DEFAULT_SUBMIT_LEASE_TTL_MS)
                    .max(1);
                let lease_expires_at_ms = now.saturating_add(ttl_ms);
                let entry = DispatchLedgerEntry {
                    job_id: intent_template.job_id.clone(),
                    request_key: Some(request_key),
                    dispatch_epoch: intent_template.dispatch_epoch,
                    pool_id: intent_template.pool_id,
                    endpoint_id: intent_template.endpoint_id,
                    endpoint_generation: intent_template.endpoint_generation,
                    driver_id: intent_template.driver_id,
                    remote_job_id: None,
                    status: "submitting".to_owned(),
                    output_rel_path: intent_template.output_rel_path,
                    created_at_ms: now,
                    updated_at_ms: now,
                    lease_meta: Box::new(DispatchLeaseMeta {
                        owner_lease_id: Some(owner_lease_id),
                        lease_expires_at_ms: Some(lease_expires_at_ms),
                        ambiguous_ever: false,
                        upstream_unbilled_proof: false,
                        resolution_proof_json: None,
                        request_fingerprint: options.request_fingerprint,
                        active_request_key: Some(base_key.to_owned()),
                        protocol_transform_version: protocol_transform_version.map(str::to_owned),
                    }),
                };
                dispatches.insert(intent_template.job_id, entry.clone());
                Ok(DispatchClaimDecision::Claimed {
                    entry,
                    attempt_index,
                })
            } else {
                Err(PoolError::Storage(
                    "exceeded dispatch ledger attempt probe limit for request_key".into(),
                ))
            }
        }?;

        if let Some((entry, reason)) = expired_to_record {
            self.record_ambiguous_alert_for_entry(&entry, &reason, now)?;
            return Ok(DispatchClaimDecision::FrozenAmbiguous {
                job_id: entry.job_id,
                reason,
            });
        }
        Ok(result)
    }

    fn record_ambiguous_alert_for_entry(
        &self,
        entry: &DispatchLedgerEntry,
        detail: &str,
        now: i64,
    ) -> Result<(), PoolError> {
        let expected_gen = (entry.endpoint_generation > 0).then_some(entry.endpoint_generation);
        let (_, _, clear_sticky) = self.apply_in_memory_outcome_with_meta(
            &entry.endpoint_id,
            expected_gen,
            None,
            crate::EndpointOutcome::Ambiguous {
                job_id: entry.job_id.clone(),
                detail: detail.to_owned(),
            },
            now,
        );
        if clear_sticky {
            let mut sticky = lock(&self.inner.sticky);
            sticky.retain(|_, id| id.as_str() != entry.endpoint_id.as_str());
        }
        let seq = ALERT_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        let record = TrackedAlert {
            alert: AmbiguousAlert {
                alert_id: format!("ambiguous-{now}-{}-{seq}", std::process::id()),
                pool_id: entry.pool_id.clone(),
                endpoint_id: entry.endpoint_id.clone(),
                job_id: entry.job_id.clone(),
                detail: detail.to_owned(),
                created_at_ms: now,
                resolved: false,
                resolved_at_ms: None,
            },
            driver_id: entry.driver_id.clone(),
            needs_save: true,
            drained: false,
        };
        lock(&self.inner.ambiguities).push_alert(record);
        self.refresh_breakers_sync()
    }

    pub(super) fn is_job_latched_in_ledger_sync(&self, job_id: &str) -> Result<bool, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::is_job_latched_in_ledger(&db, job_id);
        }
        Ok(lock(&self.inner.dispatches)
            .get(job_id)
            .is_some_and(|e| matches!(e.status.as_str(), "ambiguous" | "accepted" | "publishing")))
    }
}

fn in_memory_row_holds_active_claim(entry: &DispatchLedgerEntry) -> bool {
    match entry.status.as_str() {
        "submitting" | "accepted" | "ambiguous" | "publishing" => true,
        "resolved" => {
            !entry.upstream_unbilled_proof()
                || entry
                    .remote_job_id
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
        }
        "completed" => entry
            .request_key
            .as_deref()
            .is_some_and(|rk| rk.starts_with("idem:")),
        _ => false,
    }
}
