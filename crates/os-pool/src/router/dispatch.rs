// Rust guideline compliant 2026-10-09

//! Media dispatch ledger intent, lease CAS transitions, and `#rN` slot probing.

use super::ManagedPoolRouter;
use crate::util::{lock, now_ms};
use crate::{
    DEFAULT_SUBMIT_LEASE_TTL_MS, DispatchIntent, DispatchIntentOptions, DispatchLeaseMeta,
    DispatchLedgerEntry, PoolError, pool_db,
};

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
        if let Some(ref rk) = intent.request_key
            && dispatches
                .values()
                .any(|entry| entry.request_key.as_deref() == Some(rk.as_str()))
        {
            return Err(PoolError::Storage(format!(
                "duplicate dispatch request_key `{rk}`"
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
            }),
        };
        dispatches.insert(intent.job_id, entry.clone());
        Ok(entry)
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
        let now = now_ms();
        if let Some(db) = self.attached_db() {
            return pool_db::record_dispatch_accepted_with_lease(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                remote_job_id,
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
        entry.lease_meta.lease_expires_at_ms = None;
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
            "resolved" => true,
            "submitting" | "accepted" => owner_lease_id.is_none_or(|lid| {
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
        if let Some(path) = output_rel_path {
            entry.output_rel_path = Some(path.to_owned());
        }
        entry.updated_at_ms = now;
        Ok(())
    }

    /// Atomically marks a `'submitting'` row as `'failed'` only if `owner_lease_id` matches.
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
            return pool_db::mark_dispatch_failed_if_submitting_with_lease(
                &db,
                job_id,
                dispatch_epoch,
                owner_lease_id,
                now,
            );
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Ok(false);
        };
        let lease_matches = owner_lease_id.is_none_or(|lid| entry.owner_lease_id() == Some(lid));
        if entry.dispatch_epoch == dispatch_epoch && entry.status == "submitting" && lease_matches {
            entry.status = "failed".to_owned();
            entry.lease_meta.owner_lease_id = None;
            entry.lease_meta.lease_expires_at_ms = None;
            entry.updated_at_ms = now;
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
        if let Some(db) = self.attached_db() {
            return pool_db::expire_submitting_dispatch_lease(
                &db,
                job_id,
                dispatch_epoch,
                expected_owner_lease_id,
                now,
            );
        }
        let mut dispatches = lock(&self.inner.dispatches);
        let Some(entry) = dispatches.get_mut(job_id) else {
            return Ok(false);
        };
        if entry.dispatch_epoch == dispatch_epoch
            && entry.status == "submitting"
            && entry.owner_lease_id() == expected_owner_lease_id
            && entry.lease_expires_at_ms().unwrap_or(0) <= now
        {
            entry.status = "ambiguous".to_owned();
            entry.lease_meta.ambiguous_ever = true;
            entry.lease_meta.owner_lease_id = None;
            entry.lease_meta.lease_expires_at_ms = None;
            entry.updated_at_ms = now;
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn is_job_latched_in_ledger_sync(&self, job_id: &str) -> Result<bool, PoolError> {
        if let Some(db) = self.attached_db() {
            return pool_db::is_job_latched_in_ledger(&db, job_id);
        }
        Ok(lock(&self.inner.dispatches)
            .get(job_id)
            .is_some_and(|e| matches!(e.status.as_str(), "ambiguous" | "accepted")))
    }
}
