// Rust guideline compliant 2026-10-09

//! Durable persistence for media job dispatch intents and remote job state.

use std::collections::HashMap;

use os_db::{
    OsDb,
    rusqlite::{OptionalExtension, Row, Transaction, params},
};

use super::{storage, write};
use crate::{
    DEFAULT_SUBMIT_LEASE_TTL_MS, DispatchClaimDecision, DispatchIntent, DispatchIntentOptions,
    DispatchLeaseMeta, DispatchLedgerEntry, PoolError, ResumePollLeaseDecision,
};

const SELECT_COLS: &str = "job_id, request_key, dispatch_epoch, pool_id, endpoint_id, \
    endpoint_generation, driver_id, remote_job_id, status, output_rel_path, \
    created_at_ms, updated_at_ms, owner_lease_id, lease_expires_at_ms, \
    ambiguous_ever, upstream_unbilled_proof, resolution_proof_json, request_fingerprint, \
    active_request_key, protocol_transform_version";

pub(crate) fn logical_base_request_key(request_key: &str) -> &str {
    if let Some((prefix, suffix)) = request_key.rsplit_once("#r")
        && !prefix.is_empty()
        && !suffix.is_empty()
        && suffix.bytes().all(|b| b.is_ascii_digit())
        && suffix.parse::<usize>().is_ok_and(|n| n > 0)
    {
        prefix
    } else {
        request_key
    }
}

pub(crate) fn parse_slot_index(base_key: &str, request_key: &str) -> Option<usize> {
    if request_key == base_key {
        return Some(0);
    }
    let rest = request_key.strip_prefix(base_key)?.strip_prefix("#r")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<usize>().ok().filter(|&n| n > 0)
}

pub(crate) enum DbClaimResult {
    Decision(DispatchClaimDecision),
    ExpiredToAmbiguous {
        entry: DispatchLedgerEntry,
        reason: String,
    },
}

fn dispatch_from_row(row: &Row<'_>) -> os_db::rusqlite::Result<DispatchLedgerEntry> {
    let gen_i64: i64 = row.get(5)?;
    let endpoint_generation = u64::try_from(gen_i64.max(0)).unwrap_or(0);
    let ambiguous_ever: i64 = row.get(14)?;
    let upstream_unbilled_proof: i64 = row.get(15)?;
    Ok(DispatchLedgerEntry {
        job_id: row.get(0)?,
        request_key: row.get(1)?,
        dispatch_epoch: row.get(2)?,
        pool_id: row.get(3)?,
        endpoint_id: row.get(4)?,
        endpoint_generation,
        driver_id: row.get(6)?,
        remote_job_id: row.get(7)?,
        status: row.get(8)?,
        output_rel_path: row.get(9)?,
        created_at_ms: row.get(10)?,
        updated_at_ms: row.get(11)?,
        lease_meta: Box::new(DispatchLeaseMeta {
            owner_lease_id: row.get(12)?,
            lease_expires_at_ms: row.get(13)?,
            ambiguous_ever: ambiguous_ever != 0,
            upstream_unbilled_proof: upstream_unbilled_proof != 0,
            resolution_proof_json: row.get(16)?,
            request_fingerprint: row.get(17)?,
            active_request_key: row.get(18)?,
            protocol_transform_version: row.get(19)?,
        }),
    })
}

fn select_dispatches_by_base_key_tx(
    tx: &Transaction<'_>,
    base_key: &str,
) -> os_db::rusqlite::Result<Vec<DispatchLedgerEntry>> {
    let sql = format!(
        "SELECT {SELECT_COLS} FROM job_dispatch_ledger
         WHERE request_key = ?1
            OR substr(request_key, 1, length(?1) + 2) = (?1 || '#r')"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map([base_key], dispatch_from_row)?;
    rows.collect()
}

pub(crate) fn lookup_dispatch_by_request_key(
    db: &OsDb,
    request_key: &str,
) -> Result<Option<DispatchLedgerEntry>, PoolError> {
    let sql =
        format!("SELECT {SELECT_COLS} FROM job_dispatch_ledger WHERE request_key = ?1 LIMIT 1");
    db.with_conn(|conn| {
        Ok(conn
            .query_row(&sql, [request_key], dispatch_from_row)
            .optional()?)
    })
    .map_err(storage)
}

pub(crate) fn lookup_dispatches_by_base_key(
    db: &OsDb,
    base_key: &str,
) -> Result<Vec<DispatchLedgerEntry>, PoolError> {
    let sql = format!(
        "SELECT {SELECT_COLS} FROM job_dispatch_ledger
         WHERE request_key = ?1
            OR substr(request_key, 1, length(?1) + 2) = (?1 || '#r')"
    );
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([base_key], dispatch_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
    .map_err(storage)
}

pub(crate) fn lookup_dispatch_by_job_id(
    db: &OsDb,
    job_id: &str,
) -> Result<Option<DispatchLedgerEntry>, PoolError> {
    let sql = format!("SELECT {SELECT_COLS} FROM job_dispatch_ledger WHERE job_id = ?1 LIMIT 1");
    db.with_conn(|conn| {
        Ok(conn
            .query_row(&sql, [job_id], dispatch_from_row)
            .optional()?)
    })
    .map_err(storage)
}

fn insert_submitting_intent_tx(
    tx: &Transaction<'_>,
    intent: &DispatchIntent,
    options: &DispatchIntentOptions,
    protocol_transform_version: Option<&str>,
    now_ms: i64,
) -> Result<DispatchLedgerEntry, os_db::DbError> {
    if intent.job_id.trim().is_empty()
        || intent.pool_id.trim().is_empty()
        || intent.endpoint_id.trim().is_empty()
        || intent.driver_id.trim().is_empty()
    {
        return Err(os_db::DbError::InvalidData(
            "dispatch intent requires non-empty job_id, pool_id, endpoint_id, and driver_id".into(),
        ));
    }
    let gen_i64 = i64::try_from(intent.endpoint_generation).map_err(|_| {
        os_db::DbError::InvalidData("endpoint_generation overflows SQLite integer".into())
    })?;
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
    let lease_expires_at_ms = now_ms.saturating_add(ttl_ms);
    let active_request_key = intent
        .request_key
        .as_deref()
        .map(logical_base_request_key)
        .map(str::to_owned);
    let transform_version = protocol_transform_version.map(str::to_owned);

    tx.execute(
        "INSERT INTO job_dispatch_ledger (
            job_id, request_key, dispatch_epoch, pool_id, endpoint_id,
            endpoint_generation, driver_id, remote_job_id, status,
            output_rel_path, created_at_ms, updated_at_ms,
            owner_lease_id, lease_expires_at_ms, ambiguous_ever,
            upstream_unbilled_proof, resolution_proof_json, request_fingerprint,
            active_request_key, protocol_transform_version
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 'submitting', ?8, ?9, ?9, ?10, ?11, 0, 0, NULL, ?12, ?13, ?14)",
        params![
            intent.job_id,
            intent.request_key,
            intent.dispatch_epoch,
            intent.pool_id,
            intent.endpoint_id,
            gen_i64,
            intent.driver_id,
            intent.output_rel_path,
            now_ms,
            owner_lease_id,
            lease_expires_at_ms,
            options.request_fingerprint,
            active_request_key,
            transform_version,
        ],
    )?;

    Ok(DispatchLedgerEntry {
        job_id: intent.job_id.clone(),
        request_key: intent.request_key.clone(),
        dispatch_epoch: intent.dispatch_epoch,
        pool_id: intent.pool_id.clone(),
        endpoint_id: intent.endpoint_id.clone(),
        endpoint_generation: intent.endpoint_generation,
        driver_id: intent.driver_id.clone(),
        remote_job_id: None,
        status: "submitting".to_owned(),
        output_rel_path: intent.output_rel_path.clone(),
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        lease_meta: Box::new(DispatchLeaseMeta {
            owner_lease_id: Some(owner_lease_id),
            lease_expires_at_ms: Some(lease_expires_at_ms),
            ambiguous_ever: false,
            upstream_unbilled_proof: false,
            resolution_proof_json: None,
            request_fingerprint: options.request_fingerprint.clone(),
            active_request_key,
            protocol_transform_version: transform_version,
        }),
    })
}

pub(crate) fn record_dispatch_intent_with_options(
    db: &OsDb,
    intent: &DispatchIntent,
    options: &DispatchIntentOptions,
    now_ms: i64,
) -> Result<DispatchLedgerEntry, PoolError> {
    write(db, |tx| {
        insert_submitting_intent_tx(tx, intent, options, None, now_ms)
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "single-transaction claim binds request key, lease options, and transform version"
)]
pub(crate) fn claim_dispatch_slot_and_intent(
    db: &OsDb,
    base_key: &str,
    explicit_idempotency: bool,
    max_probes: usize,
    expected_min_slot: Option<usize>,
    intent_template: &DispatchIntent,
    options: &DispatchIntentOptions,
    protocol_transform_version: Option<&str>,
    now_ms: i64,
) -> Result<DbClaimResult, PoolError> {
    write(db, |tx| {
        let entries = select_dispatches_by_base_key_tx(tx, base_key)?;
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
                if expected_min_slot.is_none_or(|min| attempt >= min) && first_free.is_none() {
                    first_free = Some(attempt);
                }
                continue;
            };

            match entry.status.as_str() {
                "submitting" => {
                    if let Some(expires_at) = entry.lease_expires_at_ms()
                        && expires_at > now_ms
                    {
                        return Ok(DbClaimResult::Decision(DispatchClaimDecision::InProgress {
                            job_id: entry.job_id,
                            lease_expires_at_ms: expires_at,
                        }));
                    }
                    tx.execute(
                        "UPDATE job_dispatch_ledger
                         SET status = 'ambiguous',
                             ambiguous_ever = 1,
                             owner_lease_id = NULL,
                             lease_expires_at_ms = NULL,
                             updated_at_ms = ?1
                         WHERE job_id = ?2 AND dispatch_epoch = ?3 AND status = 'submitting'",
                        params![now_ms, entry.job_id, entry.dispatch_epoch],
                    )?;
                    return Ok(DbClaimResult::ExpiredToAmbiguous {
                        entry,
                        reason: "previous submit lease expired before reaching a confirmed state"
                            .to_owned(),
                    });
                }
                "ambiguous" => {
                    return Ok(DbClaimResult::Decision(
                        DispatchClaimDecision::FrozenAmbiguous {
                            job_id: entry.job_id,
                            reason: "media generation entered ambiguous fail-closed state"
                                .to_owned(),
                        },
                    ));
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
                        tx.execute(
                            "UPDATE job_dispatch_ledger
                             SET status = 'ambiguous',
                                 ambiguous_ever = 1,
                                 owner_lease_id = NULL,
                                 lease_expires_at_ms = NULL,
                                 updated_at_ms = ?1
                             WHERE job_id = ?2 AND dispatch_epoch = ?3",
                            params![now_ms, entry.job_id, entry.dispatch_epoch],
                        )?;
                        return Ok(DbClaimResult::ExpiredToAmbiguous {
                            entry,
                            reason: "accepted dispatch ledger row is missing remote_job_id"
                                .to_owned(),
                        });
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
                        return Ok(DbClaimResult::Decision(
                            DispatchClaimDecision::FrozenAmbiguous {
                                job_id: entry.job_id,
                                reason: "dispatch frozen: prior ambiguity lacks unbilled proof"
                                    .to_owned(),
                            },
                        ));
                    } else if entry.active_request_key().is_some() {
                        tx.execute(
                            "UPDATE job_dispatch_ledger
                             SET active_request_key = NULL
                             WHERE job_id = ?1",
                            [&entry.job_id],
                        )?;
                    }
                }
                "completed" => {
                    if explicit_idempotency {
                        if replay_candidate.is_none() {
                            replay_candidate = Some(entry);
                        }
                    } else if expected_min_slot.is_some_and(|min| attempt >= min) {
                        return Ok(DbClaimResult::Decision(
                            DispatchClaimDecision::ConcurrentTakeover {
                                job_id: entry.job_id,
                            },
                        ));
                    }
                }
                "failed" => {}
                other => {
                    return Err(os_db::DbError::InvalidData(format!(
                        "unsupported dispatch ledger status `{other}` for job `{}`",
                        entry.job_id
                    )));
                }
            }
        }

        if let Some(entry) = resume_candidate {
            return Ok(DbClaimResult::Decision(DispatchClaimDecision::Resume {
                entry,
            }));
        }
        if let Some(entry) = replay_candidate {
            return Ok(DbClaimResult::Decision(DispatchClaimDecision::Replay {
                entry,
            }));
        }
        let Some(attempt_index) = first_free else {
            return Err(os_db::DbError::InvalidData(
                "exceeded dispatch ledger attempt probe limit for request_key".into(),
            ));
        };

        let request_key = if attempt_index == 0 {
            base_key.to_owned()
        } else {
            format!("{base_key}#r{attempt_index}")
        };
        let mut intent = intent_template.clone();
        intent.request_key = Some(request_key);
        let claimed =
            insert_submitting_intent_tx(tx, &intent, options, protocol_transform_version, now_ms)?;

        Ok(DbClaimResult::Decision(DispatchClaimDecision::Claimed {
            entry: claimed,
            attempt_index,
        }))
    })
}

pub(crate) fn claim_resume_poll_lease(
    db: &OsDb,
    job_id: &str,
    expected_epoch: i64,
    lease_ttl_ms: i64,
    now_ms: i64,
) -> Result<ResumePollLeaseDecision, PoolError> {
    let sql = format!("SELECT {SELECT_COLS} FROM job_dispatch_ledger WHERE job_id = ?1 LIMIT 1");
    write(db, |tx| {
        let Some(mut entry) = tx.query_row(&sql, [job_id], dispatch_from_row).optional()? else {
            return Ok(ResumePollLeaseDecision::NotResumable(format!(
                "dispatch `{job_id}` not found"
            )));
        };
        if entry.dispatch_epoch != expected_epoch {
            return Ok(ResumePollLeaseDecision::NotResumable(format!(
                "dispatch `{job_id}` epoch advanced from {expected_epoch} to {}",
                entry.dispatch_epoch
            )));
        }
        if !matches!(entry.status.as_str(), "accepted" | "resolved")
            || entry
                .remote_job_id
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
        {
            return Ok(ResumePollLeaseDecision::NotResumable(format!(
                "dispatch `{job_id}` is in non-resumable status `{}`",
                entry.status
            )));
        }
        if let Some(expires_at) = entry.lease_expires_at_ms()
            && expires_at > now_ms
        {
            return Ok(ResumePollLeaseDecision::InProgress {
                job_id: entry.job_id,
                lease_expires_at_ms: expires_at,
            });
        }

        let new_epoch = entry.dispatch_epoch.saturating_add(1);
        let new_lease_id = os_core::id::next_id("dlease");
        let new_expires_at_ms = now_ms.saturating_add(lease_ttl_ms.max(1));
        let changed = tx.execute(
            "UPDATE job_dispatch_ledger
             SET dispatch_epoch = ?1,
                 owner_lease_id = ?2,
                 lease_expires_at_ms = ?3,
                 updated_at_ms = ?4
             WHERE job_id = ?5
               AND dispatch_epoch = ?6
               AND status IN ('accepted', 'resolved')
               AND (lease_expires_at_ms IS NULL OR lease_expires_at_ms <= ?4)",
            params![
                new_epoch,
                new_lease_id,
                new_expires_at_ms,
                now_ms,
                job_id,
                expected_epoch,
            ],
        )?;
        if changed == 0 {
            return Ok(ResumePollLeaseDecision::NotResumable(format!(
                "dispatch `{job_id}` poll lease lost concurrent claim race"
            )));
        }
        entry.dispatch_epoch = new_epoch;
        entry.updated_at_ms = now_ms;
        entry.lease_meta.owner_lease_id = Some(new_lease_id);
        entry.lease_meta.lease_expires_at_ms = Some(new_expires_at_ms);
        Ok(ResumePollLeaseDecision::Claimed { entry })
    })
}

pub(crate) fn renew_dispatch_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: &str,
    extend_ttl_ms: i64,
    now_ms: i64,
) -> Result<bool, PoolError> {
    let new_expires_at_ms = now_ms.saturating_add(extend_ttl_ms.max(1));
    write(db, |tx| {
        let changed = tx.execute(
            "UPDATE job_dispatch_ledger
             SET lease_expires_at_ms = ?1,
                 updated_at_ms = ?2
             WHERE job_id = ?3
               AND dispatch_epoch = ?4
               AND owner_lease_id = ?5
               AND status IN ('submitting', 'accepted', 'resolved')",
            params![
                new_expires_at_ms,
                now_ms,
                job_id,
                dispatch_epoch,
                owner_lease_id,
            ],
        )?;
        Ok(changed > 0)
    })
}

pub(crate) fn verify_dispatch_lease_owner(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
) -> Result<bool, PoolError> {
    db.with_conn(|conn| {
        let ok: bool = match owner_lease_id {
            Some(lease_id) => conn.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM job_dispatch_ledger
                    WHERE job_id = ?1
                      AND dispatch_epoch = ?2
                      AND status IN ('submitting', 'accepted', 'resolved')
                      AND owner_lease_id = ?3
                )",
                params![job_id, dispatch_epoch, lease_id],
                |row| row.get(0),
            )?,
            None => conn.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM job_dispatch_ledger
                    WHERE job_id = ?1
                      AND dispatch_epoch = ?2
                      AND status IN ('submitting', 'accepted', 'resolved')
                )",
                params![job_id, dispatch_epoch],
                |row| row.get(0),
            )?,
        };
        Ok(ok)
    })
    .map_err(storage)
}

pub(crate) fn preserve_late_dispatch_confirmation(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    remote_job_id: &str,
    now_ms: i64,
) -> Result<bool, PoolError> {
    if remote_job_id.trim().is_empty() {
        return Ok(false);
    }
    write(db, |tx| {
        let changed = tx.execute(
            "UPDATE job_dispatch_ledger
             SET remote_job_id = ?1,
                 updated_at_ms = ?2
             WHERE job_id = ?3
               AND dispatch_epoch = ?4
               AND status IN ('ambiguous', 'resolved', 'accepted')
               AND (remote_job_id IS NULL OR trim(remote_job_id) = '')",
            params![remote_job_id, now_ms, job_id, dispatch_epoch],
        )?;
        Ok(changed > 0)
    })
}

#[cfg(test)]
pub(crate) fn record_dispatch_accepted_with_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
    remote_job_id: &str,
    now_ms: i64,
) -> Result<(), PoolError> {
    record_dispatch_accepted_with_poll_lease(
        db,
        job_id,
        dispatch_epoch,
        owner_lease_id,
        remote_job_id,
        None,
        now_ms,
    )
}

pub(crate) fn record_dispatch_accepted_with_poll_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
    remote_job_id: &str,
    poll_lease_ttl_ms: Option<i64>,
    now_ms: i64,
) -> Result<(), PoolError> {
    if remote_job_id.trim().is_empty() {
        return Err(PoolError::Storage(
            "remote_job_id must not be empty when accepting dispatch".into(),
        ));
    }
    let poll_expires_at_ms = poll_lease_ttl_ms.map(|ttl| now_ms.saturating_add(ttl.max(1)));
    let changed = write(db, |tx| {
        match owner_lease_id {
            Some(lease_id) => Ok(tx.execute(
                "UPDATE job_dispatch_ledger
                 SET remote_job_id = ?1, status = 'accepted', lease_expires_at_ms = ?2, updated_at_ms = ?3
                 WHERE job_id = ?4 AND dispatch_epoch = ?5 AND status IN ('submitting', 'accepted')
                   AND owner_lease_id = ?6",
                params![remote_job_id, poll_expires_at_ms, now_ms, job_id, dispatch_epoch, lease_id],
            )?),
            None => Ok(tx.execute(
                "UPDATE job_dispatch_ledger
                 SET remote_job_id = ?1, status = 'accepted', lease_expires_at_ms = ?2, updated_at_ms = ?3
                 WHERE job_id = ?4 AND dispatch_epoch = ?5 AND status IN ('submitting', 'accepted')",
                params![remote_job_id, poll_expires_at_ms, now_ms, job_id, dispatch_epoch],
            )?),
        }
    })?;
    if changed == 0 {
        return Err(PoolError::Storage(format!(
            "cannot accept dispatch `{job_id}` (epoch {dispatch_epoch}): missing, lease/epoch mismatch, or already terminal"
        )));
    }
    Ok(())
}

pub(crate) fn record_dispatch_completed_with_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
    output_rel_path: Option<&str>,
    now_ms: i64,
) -> Result<(), PoolError> {
    let changed = write(db, |tx| {
        match owner_lease_id {
            Some(lease_id) => Ok(tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'completed',
                     output_rel_path = COALESCE(?1, output_rel_path),
                     lease_expires_at_ms = NULL,
                     active_request_key = CASE
                         WHEN request_key LIKE 'idem:%' THEN active_request_key
                         ELSE NULL
                     END,
                     updated_at_ms = ?2
                 WHERE job_id = ?3 AND dispatch_epoch = ?4
                   AND status IN ('submitting', 'accepted', 'resolved')
                   AND (owner_lease_id IS NULL OR owner_lease_id = ?5)",
                params![output_rel_path, now_ms, job_id, dispatch_epoch, lease_id],
            )?),
            None => Ok(tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'completed',
                     output_rel_path = COALESCE(?1, output_rel_path),
                     lease_expires_at_ms = NULL,
                     active_request_key = CASE
                         WHEN request_key LIKE 'idem:%' THEN active_request_key
                         ELSE NULL
                     END,
                     updated_at_ms = ?2
                 WHERE job_id = ?3 AND dispatch_epoch = ?4 AND status IN ('submitting', 'accepted', 'resolved')",
                params![output_rel_path, now_ms, job_id, dispatch_epoch],
            )?),
        }
    })?;
    if changed == 0 {
        return Err(PoolError::Storage(format!(
            "cannot complete dispatch `{job_id}` (epoch {dispatch_epoch}): missing, lease/epoch mismatch, or already terminal"
        )));
    }
    Ok(())
}

pub(crate) fn mark_dispatch_ambiguous_with_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
    now_ms: i64,
) -> Result<bool, PoolError> {
    write(db, |tx| {
        let changed = match owner_lease_id {
            Some(lease_id) => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'ambiguous',
                     ambiguous_ever = 1,
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3
                   AND ((status = 'submitting' AND (owner_lease_id = ?4 OR COALESCE(lease_expires_at_ms, 0) <= ?1))
                        OR (status IN ('accepted', 'resolved')
                            AND (owner_lease_id IS NULL OR owner_lease_id = ?4 OR COALESCE(lease_expires_at_ms, 0) <= ?1))
                        OR status = 'ambiguous')",
                params![now_ms, job_id, dispatch_epoch, lease_id],
            )?,
            None => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'ambiguous',
                     ambiguous_ever = 1,
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3",
                params![now_ms, job_id, dispatch_epoch],
            )?,
        };
        Ok(changed > 0)
    })
}

pub(crate) fn expire_submitting_dispatch_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    expected_owner_lease_id: Option<&str>,
    now_ms: i64,
) -> Result<bool, PoolError> {
    write(db, |tx| {
        let changed = match expected_owner_lease_id {
            Some(lease_id) => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'ambiguous',
                     ambiguous_ever = 1,
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3
                   AND status = 'submitting'
                   AND owner_lease_id = ?4
                   AND COALESCE(lease_expires_at_ms, 0) <= ?1",
                params![now_ms, job_id, dispatch_epoch, lease_id],
            )?,
            None => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'ambiguous',
                     ambiguous_ever = 1,
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3
                   AND status = 'submitting'
                   AND owner_lease_id IS NULL
                   AND COALESCE(lease_expires_at_ms, 0) <= ?1",
                params![now_ms, job_id, dispatch_epoch],
            )?,
        };
        Ok(changed > 0)
    })
}

pub(crate) fn mark_dispatch_failed_if_submitting_with_lease(
    db: &OsDb,
    job_id: &str,
    dispatch_epoch: i64,
    owner_lease_id: Option<&str>,
    now_ms: i64,
) -> Result<bool, PoolError> {
    write(db, |tx| {
        let changed = match owner_lease_id {
            Some(lease_id) => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'failed',
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     active_request_key = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3
                   AND status = 'submitting'
                   AND owner_lease_id = ?4",
                params![now_ms, job_id, dispatch_epoch, lease_id],
            )?,
            None => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'failed',
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     active_request_key = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3
                   AND status = 'submitting'",
                params![now_ms, job_id, dispatch_epoch],
            )?,
        };
        Ok(changed > 0)
    })
}

pub(crate) fn is_job_latched_in_ledger(db: &OsDb, job_id: &str) -> Result<bool, PoolError> {
    db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM job_dispatch_ledger
                WHERE job_id = ?1 AND status IN ('ambiguous', 'accepted')
             )",
            [job_id],
            |row| row.get(0),
        )?)
    })
    .map_err(storage)
}
