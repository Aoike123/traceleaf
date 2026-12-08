use super::*;

impl ManagedPoolRouter {
    /// Atomically acquires an exclusive poll/publish lease (`owner_lease_id` + bumped `dispatch_epoch`)
    /// for resuming an `'accepted'` or `'resolved'` dispatch row.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite update fails.
    pub fn claim_resume_poll_lease(
        &self,
        job_id: &str,
        expected_epoch: i64,
        lease_ttl_ms: i64,
    ) -> Result<ResumePollLeaseDecision, PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::claim_resume_poll_lease(
                &db,
                job_id,
                expected_epoch,
                lease_ttl_ms,
                now,
            );
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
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
            && expires_at > now
        {
            return Ok(ResumePollLeaseDecision::InProgress {
                job_id: entry.job_id.clone(),
                lease_expires_at_ms: expires_at,
            });
        }
        entry.dispatch_epoch = entry.dispatch_epoch.saturating_add(1);
        let new_lease_id = os_core::id::next_id("dlease");
        let new_expires = now.saturating_add(lease_ttl_ms.max(1));
        entry.lease_meta.owner_lease_id = Some(new_lease_id);
        entry.lease_meta.lease_expires_at_ms = Some(new_expires);
        entry.updated_at_ms = now;
        Ok(ResumePollLeaseDecision::Claimed {
            entry: entry.clone(),
        })
    }

    /// Renews an active submit/poll lease heartbeat for `(job_id, dispatch_epoch, owner_lease_id)`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite update fails.
    pub fn renew_dispatch_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: &str,
        extend_ttl_ms: i64,
    ) -> Result<bool, PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::renew_dispatch_lease(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                extend_ttl_ms,
                now,
            );
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Ok(false);
        };
        if entry.dispatch_epoch == dispatch_epoch
            && entry.owner_lease_id() == Some(owner_lease_id)
            && (matches!(
                entry.status.as_str(),
                "submitting" | "accepted" | "resolved"
            ) || (entry.status == "publishing"
                && entry
                    .lease_expires_at_ms()
                    .is_some_and(|expires| expires > now)))
        {
            entry.lease_meta.lease_expires_at_ms = Some(now.saturating_add(extend_ttl_ms.max(1)));
            entry.updated_at_ms = now;
            return Ok(true);
        }
        Ok(false)
    }

    /// Verifies that `(job_id, dispatch_epoch, owner_lease_id)` still owns an active non-terminal
    /// dispatch row prior to writing workspace artifacts.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite query fails.
    pub fn verify_dispatch_lease_owner(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: Option<&str>,
    ) -> Result<bool, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::verify_dispatch_lease_owner(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
            );
        }
        let dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get(job_id) else {
            return Ok(false);
        };
        let publishing = entry.status == "publishing"
            && owner_lease_id.is_some()
            && entry
                .lease_expires_at_ms()
                .is_some_and(|expires| expires > now_ms());
        Ok(entry.dispatch_epoch == dispatch_epoch
            && (publishing
                || matches!(
                    entry.status.as_str(),
                    "submitting" | "accepted" | "resolved"
                ))
            && owner_lease_id.is_none_or(|lid| entry.owner_lease_id() == Some(lid)))
    }

    /// Preserves a late upstream `remote_job_id` confirmation onto an `'ambiguous'` or `'resolved'`
    /// row for reconciliation when the submit lease expired before POST returned.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite update fails.
    pub fn preserve_late_dispatch_confirmation(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        remote_job_id: &str,
    ) -> Result<bool, PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::preserve_late_dispatch_confirmation(
                &db,
                job_id,
                dispatch_epoch,
                remote_job_id,
                now,
            );
        }
        if remote_job_id.trim().is_empty() {
            return Ok(false);
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Ok(false);
        };
        if entry.dispatch_epoch == dispatch_epoch
            && matches!(entry.status.as_str(), "ambiguous" | "resolved" | "accepted")
            && entry
                .remote_job_id
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
        {
            entry.remote_job_id = Some(remote_job_id.to_owned());
            entry.updated_at_ms = now;
            return Ok(true);
        }
        Ok(false)
    }

    /// Atomically records upstream acceptance (`remote_job_id`, `status = 'accepted'`).
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing, epoch mismatches, or is terminal.
    pub fn record_dispatch_accepted(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        remote_job_id: &str,
    ) -> Result<(), PoolError> {
        self.record_dispatch_accepted_with_lease(job_id, dispatch_epoch, None, remote_job_id)
    }

    /// Atomically records upstream acceptance while validating `owner_lease_id` when supplied.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing, epoch/lease mismatches, or is terminal.
    pub fn record_dispatch_accepted_with_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: Option<&str>,
        remote_job_id: &str,
    ) -> Result<(), PoolError> {
        self.record_dispatch_accepted_with_poll_lease(
            job_id,
            dispatch_epoch,
            owner_lease_id,
            remote_job_id,
            None,
        )
    }

    /// Atomically records upstream acceptance and sets an active poll lease deadline when provided.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing, epoch/lease mismatches, or is terminal.
    pub fn record_dispatch_accepted_with_poll_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: Option<&str>,
        remote_job_id: &str,
        poll_lease_ttl_ms: Option<i64>,
    ) -> Result<(), PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::record_dispatch_accepted_with_poll_lease(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                remote_job_id,
                poll_lease_ttl_ms,
                now,
            );
        }
        if remote_job_id.trim().is_empty() {
            return Err(PoolError::Storage(
                "remote_job_id must not be empty when accepting dispatch".into(),
            ));
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Err(PoolError::Storage(format!("dispatch `{job_id}` not found")));
        };
        let lease_matches = owner_lease_id.is_none_or(|lid| entry.owner_lease_id() == Some(lid));
        if entry.dispatch_epoch != dispatch_epoch
            || !lease_matches
            || !matches!(entry.status.as_str(), "submitting" | "accepted")
        {
            return Err(PoolError::Storage(format!(
                "cannot accept dispatch `{job_id}` (epoch {dispatch_epoch})"
            )));
        }
        entry.remote_job_id = Some(remote_job_id.to_owned());
        entry.status = "accepted".to_owned();
        entry.lease_meta.lease_expires_at_ms =
            poll_lease_ttl_ms.map(|ttl| now.saturating_add(ttl.max(1)));
        entry.updated_at_ms = now;
        Ok(())
    }

    /// Transitions a dispatch ledger row to `'completed'` and optionally updates `output_rel_path`.
    ///
    /// Allows transitioning from `'submitting'`, `'accepted'`, or `'resolved'`.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing, epoch mismatches, or is terminal.
    pub fn record_dispatch_completed(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        output_rel_path: Option<&str>,
    ) -> Result<(), PoolError> {
        self.record_dispatch_completed_with_lease(job_id, dispatch_epoch, None, output_rel_path)
    }

    /// Transitions a dispatch ledger row to `'completed'` while validating `owner_lease_id` when supplied.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the dispatch row is missing, epoch/lease mismatches, or is terminal.
    pub fn record_dispatch_completed_with_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: Option<&str>,
        output_rel_path: Option<&str>,
    ) -> Result<(), PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::record_dispatch_completed_with_lease(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                output_rel_path,
                now,
            );
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Err(PoolError::Storage(format!("dispatch `{job_id}` not found")));
        };
        let lease_matches = match entry.status.as_str() {
            "publishing" => {
                owner_lease_id.is_some()
                    && entry.owner_lease_id() == owner_lease_id
                    && entry
                        .lease_expires_at_ms()
                        .is_some_and(|expires| expires > now)
            }
            "submitting" | "accepted" | "resolved" => owner_lease_id.is_none_or(|lid| {
                entry.owner_lease_id().is_none() || entry.owner_lease_id() == Some(lid)
            }),
            _ => false,
        };
        if entry.dispatch_epoch != dispatch_epoch || !lease_matches {
            return Err(PoolError::Storage(format!(
                "cannot complete dispatch `{job_id}` (epoch {dispatch_epoch})"
            )));
        }
        entry.status = "completed".to_owned();
        entry.lease_meta.lease_expires_at_ms = None;
        if !entry
            .request_key
            .as_deref()
            .is_some_and(|rk| rk.starts_with("idem:"))
        {
            entry.lease_meta.active_request_key = None;
        }
        if let Some(path) = output_rel_path {
            entry.output_rel_path = Some(path.to_owned());
        }
        entry.updated_at_ms = now;
        Ok(())
    }

    /// Atomically freezes a failed submission whose upstream billing status is unknown.
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite update fails.
    pub fn mark_dispatch_failed_if_submitting_with_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        owner_lease_id: Option<&str>,
    ) -> Result<bool, PoolError> {
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            let changed = pool_db::mark_dispatch_failed_if_submitting_with_lease(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                now,
            )?;
            if changed {
                self.refresh_breakers_sync()?;
            }
            return Ok(changed);
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Ok(false);
        };
        let lease_matches = owner_lease_id.is_none_or(|lid| entry.owner_lease_id() == Some(lid));
        if entry.dispatch_epoch == dispatch_epoch && entry.status == "submitting" && lease_matches {
            entry.status = "ambiguous".into();
            entry.lease_meta.ambiguous_ever = true;
            entry.lease_meta.owner_lease_id = None;
            entry.lease_meta.lease_expires_at_ms = None;
            entry.updated_at_ms = now;
            let ambiguous = entry.clone();
            drop(dispatches);
            self.record_ambiguous_alert_for_entry(
                &ambiguous,
                "submit failed without confirmation of an unbilled rejection",
                now,
            )?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Atomically transitions an expired `'submitting'` lease to `'ambiguous'` (`ambiguous_ever = 1`).
    ///
    /// # Errors
    ///
    /// Returns [`PoolError::Storage`] if the backing SQLite update fails.
    pub fn expire_submitting_dispatch_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        expected_owner_lease_id: Option<&str>,
        now: i64,
    ) -> Result<bool, PoolError> {
        self.expire_dispatch_lease(
            job_id,
            dispatch_epoch,
            expected_owner_lease_id,
            "submitting",
            now,
        )
    }

    pub(in crate::router) fn expire_dispatch_lease(
        &self,
        job_id: &str,
        dispatch_epoch: i64,
        expected_owner_lease_id: Option<&str>,
        status: &str,
        now: i64,
    ) -> Result<bool, PoolError> {
        if let Some(db) = self.attached_db() {
            let changed = pool_db::expire_dispatch_lease(
                &db,
                job_id,
                dispatch_epoch,
                expected_owner_lease_id,
                status,
                now,
            )?;
            if changed {
                self.refresh_breakers_sync()?;
            }
            return Ok(changed);
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Ok(false);
        };
        if entry.dispatch_epoch == dispatch_epoch
            && entry.status == status
            && entry.owner_lease_id() == expected_owner_lease_id
            && entry.lease_expires_at_ms().unwrap_or(0) <= now
        {
            entry.status = "ambiguous".to_owned();
            entry.lease_meta.ambiguous_ever = true;
            entry.lease_meta.owner_lease_id = None;
            entry.lease_meta.lease_expires_at_ms = None;
            entry.updated_at_ms = now;
            let expired = entry.clone();
            drop(dispatches);
            self.record_ambiguous_alert_for_entry(&expired, pool_db::expiry_detail(status), now)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Reserves the final artifact write for the current live lease. Resume polling cannot
    /// take over a publishing row, including while a publisher is stalled in filesystem I/O.
    pub fn transition_to_publishing_with_lease(
        &self,
        job: &str,
        epoch: i64,
        owner: &str,
        ttl_ms: i64,
    ) -> Result<bool, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::transition_to_publishing_with_lease(&db, job, epoch, owner, ttl_ms);
        }
        let mut rows = lock(&self.inner.dispatches);
        let now = now_ms();
        let Some(row) = rows.get_mut(job) else {
            return Ok(false);
        };
        if row.dispatch_epoch != epoch
            || row.owner_lease_id() != Some(owner)
            || row
                .lease_expires_at_ms()
                .is_none_or(|expires| expires <= now)
            || !matches!(
                row.status.as_str(),
                "accepted" | "resolved" | "submitting" | "publishing"
            )
        {
            return Ok(false);
        }
        row.status = "publishing".into();
        row.lease_meta.lease_expires_at_ms = Some(
            row.lease_expires_at_ms()
                .unwrap_or(now)
                .max(now.saturating_add(ttl_ms.max(1))),
        );
        row.updated_at_ms = now;
        Ok(true)
    }

    /// Releases a submit slot after the provider confirmed that it rejected the job without billing.
    pub fn mark_dispatch_confirmed_rejected_with_lease(
        &self,
        job: &str,
        epoch: i64,
        owner: &str,
    ) -> Result<bool, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::mark_dispatch_confirmed_rejected_with_lease(&db, job, epoch, owner);
        }
        let mut rows = lock(&self.inner.dispatches);
        let now = now_ms();
        let Some(row) = rows.get_mut(job) else {
            return Ok(false);
        };
        if row.status != "submitting"
            || row.dispatch_epoch != epoch
            || row.owner_lease_id() != Some(owner)
            || row.lease_expires_at_ms().is_none_or(|t| t <= now)
            || row
                .remote_job_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
        {
            return Ok(false);
        }
        row.status = "failed".into();
        row.lease_meta.upstream_unbilled_proof = true;
        row.lease_meta.owner_lease_id = None;
        row.lease_meta.lease_expires_at_ms = None;
        row.lease_meta.active_request_key = None;
        row.updated_at_ms = now;
        Ok(true)
    }
}
