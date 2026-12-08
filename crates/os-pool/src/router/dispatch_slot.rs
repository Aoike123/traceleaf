// Rust guideline compliant 2026-10-09

//! `#rN` dispatch slot probing and settlement precedence.

use std::collections::HashMap;

use super::ManagedPoolRouter;
use crate::util::{lock, now_ms};
use crate::{DispatchLedgerEntry, DispatchSlotDecision, EndpointOutcome, PoolError, pool_db};

enum SlotRowEval {
    Continue,
    Resume(DispatchLedgerEntry),
    Replay(DispatchLedgerEntry),
    Frozen {
        job_id: String,
        reason: String,
        record_ambiguous: bool,
        dispatch_epoch: i64,
    },
}

fn evaluate_settled_or_accepted_row(
    entry: DispatchLedgerEntry,
    explicit_idempotency: bool,
    record_missing_remote_ambiguous: bool,
) -> Result<SlotRowEval, PoolError> {
    match entry.status.as_str() {
        "ambiguous" => Ok(SlotRowEval::Frozen {
            job_id: entry.job_id,
            reason: "media generation entered ambiguous fail-closed state".into(),
            record_ambiguous: false,
            dispatch_epoch: entry.dispatch_epoch,
        }),
        "accepted" => {
            if entry
                .remote_job_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                Ok(SlotRowEval::Resume(entry))
            } else {
                Ok(SlotRowEval::Frozen {
                    job_id: entry.job_id,
                    reason: "accepted dispatch ledger row is missing remote_job_id".into(),
                    record_ambiguous: record_missing_remote_ambiguous,
                    dispatch_epoch: entry.dispatch_epoch,
                })
            }
        }
        "resolved" => {
            if entry
                .remote_job_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                Ok(SlotRowEval::Resume(entry))
            } else if !entry.upstream_unbilled_proof() {
                Ok(SlotRowEval::Frozen {
                    job_id: entry.job_id,
                    reason: "dispatch frozen: prior ambiguity lacks unbilled proof".into(),
                    record_ambiguous: false,
                    dispatch_epoch: entry.dispatch_epoch,
                })
            } else {
                Ok(SlotRowEval::Continue)
            }
        }
        "completed" => {
            if explicit_idempotency {
                Ok(SlotRowEval::Replay(entry))
            } else {
                Ok(SlotRowEval::Continue)
            }
        }
        "failed" => Ok(SlotRowEval::Continue),
        other => Err(PoolError::Storage(format!(
            "unsupported dispatch ledger status `{other}` for job `{}`",
            entry.job_id
        ))),
    }
}

impl ManagedPoolRouter {
    /// Probes all `#rN` dispatch slots under `base_key` using strict precedence.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if querying or updating the dispatch ledger fails.
    pub fn probe_dispatch_slot(
        &self,
        base_key: &str,
        explicit_idempotency: bool,
        max_probes: usize,
    ) -> Result<DispatchSlotDecision, PoolError> {
        self.probe_dispatch_slot_at(base_key, explicit_idempotency, max_probes, now_ms())
    }

    /// Deterministic time-parameterized variant of [`Self::probe_dispatch_slot`].
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if querying or updating the dispatch ledger fails.
    pub fn probe_dispatch_slot_at(
        &self,
        base_key: &str,
        explicit_idempotency: bool,
        max_probes: usize,
        now: i64,
    ) -> Result<DispatchSlotDecision, PoolError> {
        let entries = if let Some(db) = self.attached_db() {
            pool_db::lookup_dispatches_by_base_key(&db, base_key)?
        } else {
            let dispatches = lock(&self.inner.dispatches);
            dispatches
                .values()
                .filter(|entry| {
                    entry.request_key.as_deref().is_some_and(|rk| {
                        rk == base_key || parse_slot_index(base_key, rk).is_some()
                    })
                })
                .cloned()
                .collect()
        };

        let mut by_slot: HashMap<usize, DispatchLedgerEntry> = HashMap::new();
        for entry in entries {
            if let Some(ref rk) = entry.request_key
                && let Some(idx) = parse_slot_index(base_key, rk)
                && idx < max_probes
            {
                by_slot.insert(idx, entry);
            }
        }

        let mut first_free: Option<usize> = None;
        let mut replay_candidate: Option<DispatchLedgerEntry> = None;
        let mut resume_candidate: Option<DispatchLedgerEntry> = None;

        for attempt in 0..max_probes {
            let Some(entry) = by_slot.get(&attempt).cloned() else {
                if first_free.is_none() {
                    first_free = Some(attempt);
                }
                continue;
            };

            let eval = if entry.status == "submitting" {
                if let Some(expires_at) = entry.lease_expires_at_ms()
                    && expires_at > now
                {
                    return Ok(DispatchSlotDecision::InProgress {
                        job_id: entry.job_id,
                        lease_expires_at_ms: expires_at,
                    });
                }
                if self.expire_submitting_dispatch_lease(
                    &entry.job_id,
                    entry.dispatch_epoch,
                    entry.owner_lease_id(),
                    now,
                )? {
                    let detail = "previous submit lease expired before reaching a confirmed state";
                    self.try_record_outcome_for_dispatch(
                        &entry.job_id,
                        entry.dispatch_epoch,
                        EndpointOutcome::Ambiguous {
                            job_id: entry.job_id.clone(),
                            detail: detail.to_string(),
                        },
                    )?;
                    return Ok(DispatchSlotDecision::FrozenAmbiguous {
                        job_id: entry.job_id,
                        reason: detail.to_owned(),
                    });
                }
                // Concurrent owner finished updating the row right at expiry; re-evaluate it.
                let Some(fresh) = self.lookup_dispatch_by_job_id(&entry.job_id)? else {
                    continue;
                };
                if fresh.status == "submitting" {
                    continue;
                }
                evaluate_settled_or_accepted_row(fresh, explicit_idempotency, false)?
            } else {
                evaluate_settled_or_accepted_row(entry, explicit_idempotency, true)?
            };

            match eval {
                SlotRowEval::Continue => {}
                SlotRowEval::Resume(e) => {
                    if resume_candidate.is_none() {
                        resume_candidate = Some(e);
                    }
                }
                SlotRowEval::Replay(e) => {
                    if replay_candidate.is_none() {
                        replay_candidate = Some(e);
                    }
                }
                SlotRowEval::Frozen {
                    job_id,
                    reason,
                    record_ambiguous,
                    dispatch_epoch,
                } => {
                    if record_ambiguous {
                        self.try_record_outcome_for_dispatch(
                            &job_id,
                            dispatch_epoch,
                            EndpointOutcome::Ambiguous {
                                job_id: job_id.clone(),
                                detail: reason.clone(),
                            },
                        )?;
                    }
                    return Ok(DispatchSlotDecision::FrozenAmbiguous { job_id, reason });
                }
            }
        }

        if let Some(entry) = resume_candidate {
            return Ok(DispatchSlotDecision::Resume { entry });
        }
        if let Some(entry) = replay_candidate {
            return Ok(DispatchSlotDecision::Replay { entry });
        }
        if let Some(attempt_index) = first_free {
            let request_key = if attempt_index == 0 {
                base_key.to_owned()
            } else {
                format!("{base_key}#r{attempt_index}")
            };
            return Ok(DispatchSlotDecision::Fresh {
                request_key,
                attempt_index,
            });
        }
        Err(PoolError::Storage(
            "exceeded dispatch ledger attempt probe limit for request_key".into(),
        ))
    }
}

fn parse_slot_index(base_key: &str, request_key: &str) -> Option<usize> {
    if request_key == base_key {
        return Some(0);
    }
    let rest = request_key.strip_prefix(base_key)?.strip_prefix("#r")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<usize>().ok().filter(|&n| n > 0)
}
