use super::*;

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
               AND (status IN ('submitting', 'accepted', 'resolved') OR (status='publishing' AND lease_expires_at_ms>?6))",
            params![
                new_expires_at_ms,
                now_ms,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                crate::util::now_ms(),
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
                      AND (status IN ('submitting', 'accepted', 'resolved') OR (status='publishing' AND lease_expires_at_ms>?4))
                      AND owner_lease_id = ?3
                )",
                params![job_id, dispatch_epoch, lease_id, crate::util::now_ms()],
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
                   AND ((status IN ('submitting', 'accepted', 'resolved') AND (owner_lease_id IS NULL OR owner_lease_id=?5))
                     OR (status='publishing' AND owner_lease_id=?5 AND lease_expires_at_ms>?6))",
                params![output_rel_path, now_ms, job_id, dispatch_epoch, lease_id, crate::util::now_ms()],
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
    detail: &str,
    now_ms: i64,
) -> Result<bool, PoolError> {
    let changed = write(db, |tx| {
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
                        OR (status='publishing' AND owner_lease_id=?4 AND lease_expires_at_ms>?1) OR status = 'ambiguous')",
                params![now_ms, job_id, dispatch_epoch, lease_id],
            )?,
            None => tx.execute(
                "UPDATE job_dispatch_ledger
                 SET status = 'ambiguous',
                     ambiguous_ever = 1,
                     owner_lease_id = NULL,
                     lease_expires_at_ms = NULL,
                     updated_at_ms = ?1
                 WHERE job_id = ?2 AND dispatch_epoch = ?3 AND status IN ('submitting','accepted','ambiguous','resolved')",
                params![now_ms, job_id, dispatch_epoch],
            )?,
        };
        if changed > 0 {
            save_dispatch_ambiguity(tx, job_id, detail, now_ms)?;
        }
        Ok(changed > 0)
    })?;
    if changed {
        db.notify_attention_wakeup();
    }
    Ok(changed)
}

pub(crate) fn expire_dispatch_lease(
    db: &OsDb,
    job_id: &str,
    epoch: i64,
    owner: Option<&str>,
    status: &str,
    now: i64,
) -> Result<bool, PoolError> {
    let changed = write(db, |tx| {
        let changed = tx.execute(
            "UPDATE job_dispatch_ledger SET status='ambiguous', ambiguous_ever=1,
            owner_lease_id=NULL, lease_expires_at_ms=NULL, updated_at_ms=?1
            WHERE job_id=?2 AND dispatch_epoch=?3 AND owner_lease_id IS ?4 AND status=?5
            AND status IN ('submitting','publishing') AND COALESCE(lease_expires_at_ms,0)<=?1",
            (now, job_id, epoch, owner, status),
        )?;
        if changed == 1 {
            save_dispatch_ambiguity(tx, job_id, expiry_detail(status), now)?;
        }
        Ok(changed == 1)
    })?;
    if changed {
        db.notify_attention_wakeup();
    }
    Ok(changed)
}

pub(crate) fn mark_dispatch_failed_if_submitting_with_lease(
    db: &OsDb,
    job: &str,
    epoch: i64,
    owner: Option<&str>,
    now: i64,
) -> Result<bool, PoolError> {
    let changed = write(db, |tx| {
        let changed = tx.execute(
            "UPDATE job_dispatch_ledger SET status='ambiguous', ambiguous_ever=1,
            owner_lease_id=NULL, lease_expires_at_ms=NULL, updated_at_ms=?1 WHERE job_id=?2
            AND dispatch_epoch=?3 AND status='submitting' AND (?4 IS NULL OR owner_lease_id=?4)",
            (now, job, epoch, owner),
        )?;
        if changed == 1 {
            save_dispatch_ambiguity(
                tx,
                job,
                "submit failed without confirmation of an unbilled rejection",
                now,
            )?;
        }
        Ok(changed == 1)
    })?;
    if changed {
        db.notify_attention_wakeup();
    }
    Ok(changed)
}

pub(crate) fn mark_dispatch_confirmed_rejected_with_lease(
    db: &OsDb,
    job: &str,
    epoch: i64,
    owner: &str,
) -> Result<bool, PoolError> {
    write(db, |tx| {
        let now = crate::util::now_ms();
        Ok(tx.execute(
            "UPDATE job_dispatch_ledger SET status='failed', upstream_unbilled_proof=1,
            owner_lease_id=NULL, lease_expires_at_ms=NULL, active_request_key=NULL, updated_at_ms=?1
            WHERE job_id=?2 AND dispatch_epoch=?3 AND status='submitting' AND owner_lease_id=?4
            AND lease_expires_at_ms>?1 AND NULLIF(trim(remote_job_id),'') IS NULL",
            (now, job, epoch, owner),
        )? == 1)
    })
}

pub(crate) fn is_job_latched_in_ledger(db: &OsDb, job_id: &str) -> Result<bool, PoolError> {
    db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM job_dispatch_ledger
                WHERE job_id = ?1 AND status IN ('ambiguous', 'accepted', 'publishing')
             )",
            [job_id],
            |row| row.get(0),
        )?)
    })
    .map_err(storage)
}

pub(crate) fn transition_to_publishing_with_lease(
    db: &OsDb,
    job: &str,
    epoch: i64,
    owner: &str,
    ttl: i64,
) -> Result<bool, PoolError> {
    write(db, |tx| {
        let now = crate::util::now_ms();
        Ok(tx.execute(
            "UPDATE job_dispatch_ledger SET status='publishing', updated_at_ms=?1,
        lease_expires_at_ms=MAX(lease_expires_at_ms, ?2)
        WHERE job_id=?3 AND dispatch_epoch=?4 AND owner_lease_id=?5 AND lease_expires_at_ms>?1
        AND status IN ('accepted','resolved','submitting','publishing')",
            params![now, now.saturating_add(ttl.max(1)), job, epoch, owner],
        )? == 1)
    })
}
