// Rust guideline compliant 2026-10-09

//! Fail-closed media ambiguity breaker tracking and durable synchronization.

use std::collections::{HashMap, HashSet};

use os_db::OsDb;

use super::health::AmbiguousAlert;
use crate::util::now_ms;
use crate::{PoolError, pool_db};

#[derive(Clone)]
pub(super) struct TrackedAlert {
    pub alert: AmbiguousAlert,
    pub driver_id: String,
    pub needs_save: bool,
    pub drained: bool,
}

#[derive(Default)]
pub(super) struct MediaBreakers {
    db: Option<OsDb>,
    records: Vec<TrackedAlert>,
    last_persist_error: Option<String>,
}

pub(super) struct BreakerRefreshSnapshot {
    pub db: Option<OsDb>,
    pub to_save: Vec<TrackedAlert>,
    pub open_ids: Vec<String>,
}

pub(super) struct BreakerRefreshOutput {
    pub saved_ids: HashSet<String>,
    pub open_by_id: HashMap<String, AmbiguousAlert>,
    pub resolved_times: HashMap<String, Option<i64>>,
}

pub(super) fn execute_breaker_refresh(
    db: &OsDb,
    to_save: &[TrackedAlert],
    open_ids: &[String],
) -> Result<BreakerRefreshOutput, PoolError> {
    let mut saved_ids = HashSet::with_capacity(to_save.len());
    for record in to_save {
        pool_db::save_ambiguity(db, &record.alert, &record.driver_id)?;
        saved_ids.insert(record.alert.alert_id.clone());
    }
    let open_by_id: HashMap<String, AmbiguousAlert> = pool_db::open_ambiguities(db)?
        .into_iter()
        .map(|alert| (alert.alert_id.clone(), alert))
        .collect();
    let missing: Vec<&str> = open_ids
        .iter()
        .map(String::as_str)
        .filter(|id| !open_by_id.contains_key(*id))
        .collect();
    // Only an explicit resolution can reopen a job, even if its inbox row disappears.
    let resolved_times = pool_db::resolution_times(db, &missing)?;
    Ok(BreakerRefreshOutput {
        saved_ids,
        open_by_id,
        resolved_times,
    })
}

impl MediaBreakers {
    pub(super) fn with_db(db: OsDb, records: Vec<TrackedAlert>) -> Self {
        Self {
            db: Some(db),
            records,
            last_persist_error: None,
        }
    }

    pub(super) fn db(&self) -> Option<&OsDb> {
        self.db.as_ref()
    }

    pub(super) fn records(&self) -> &[TrackedAlert] {
        &self.records
    }

    pub(super) fn push_alert(&mut self, record: TrackedAlert) {
        self.records.push(record);
    }

    pub(super) fn record_persist_error(&mut self, error: &PoolError) {
        self.last_persist_error = Some(error.to_string());
    }

    pub(super) fn clear_persist_error(&mut self) {
        self.last_persist_error = None;
    }

    pub(super) fn last_persist_error(&self) -> Option<&str> {
        self.last_persist_error.as_deref()
    }

    pub(super) fn snapshot_refresh(&self) -> BreakerRefreshSnapshot {
        let to_save = self
            .records
            .iter()
            .filter(|r| r.needs_save && !r.alert.resolved)
            .cloned()
            .collect();
        let open_ids = self
            .records
            .iter()
            .filter(|r| !r.alert.resolved)
            .map(|r| r.alert.alert_id.clone())
            .collect();
        BreakerRefreshSnapshot {
            db: self.db.clone(),
            to_save,
            open_ids,
        }
    }

    pub(super) fn apply_refresh_result(
        &mut self,
        result: Result<BreakerRefreshOutput, PoolError>,
    ) -> Result<(), PoolError> {
        match result {
            Err(err) => {
                self.last_persist_error = Some(err.to_string());
                Err(err)
            }
            Ok(mut output) => {
                for record in &mut self.records {
                    if output.saved_ids.contains(&record.alert.alert_id) {
                        record.needs_save = false;
                    }
                    if !record.alert.resolved {
                        let _ = output.open_by_id.remove(&record.alert.alert_id);
                        if let Some(&at) = output.resolved_times.get(&record.alert.alert_id) {
                            record.alert.resolved = true;
                            record.alert.resolved_at_ms = at;
                        }
                    }
                }
                let existing_ids: HashSet<String> = self
                    .records
                    .iter()
                    .map(|r| r.alert.alert_id.clone())
                    .collect();
                let mut new_alerts: Vec<AmbiguousAlert> = output
                    .open_by_id
                    .into_values()
                    .filter(|alert| !existing_ids.contains(&alert.alert_id))
                    .collect();
                new_alerts.sort_by(|a, b| {
                    (a.created_at_ms, &a.alert_id).cmp(&(b.created_at_ms, &b.alert_id))
                });
                self.records
                    .extend(new_alerts.into_iter().map(|alert| TrackedAlert {
                        alert,
                        driver_id: "unknown".into(),
                        drained: false,
                        needs_save: false,
                    }));
                self.records.retain(|r| !(r.drained && r.alert.resolved));
                self.last_persist_error = None;
                Ok(())
            }
        }
    }

    pub(super) fn open(&self) -> impl DoubleEndedIterator<Item = &AmbiguousAlert> {
        self.records
            .iter()
            .map(|r| &r.alert)
            .filter(|a| !a.resolved)
    }

    pub(super) fn alerts(&self) -> Vec<AmbiguousAlert> {
        self.records
            .iter()
            .filter(|r| !r.drained)
            .map(|r| r.alert.clone())
            .collect()
    }

    pub(super) fn drain_alerts(&mut self) -> Vec<AmbiguousAlert> {
        let events = self
            .records
            .iter_mut()
            .filter(|r| !r.drained)
            .map(|r| {
                r.drained = true;
                r.alert.clone()
            })
            .collect();
        self.records.retain(|r| !r.alert.resolved);
        events
    }

    pub(super) fn matching_open_ids(
        &self,
        matches: impl Fn(&AmbiguousAlert) -> bool,
    ) -> Vec<String> {
        self.open()
            .filter(|a| matches(a))
            .map(|a| a.alert_id.clone())
            .collect()
    }

    pub(super) fn resolve_in_memory(&mut self, matches: impl Fn(&AmbiguousAlert) -> bool) -> bool {
        let now = now_ms();
        let mut changed = false;
        for record in &mut self.records {
            if !record.alert.resolved && matches(&record.alert) {
                record.alert.resolved = true;
                record.alert.resolved_at_ms = Some(now);
                changed = true;
            }
        }
        self.records.retain(|r| !(r.drained && r.alert.resolved));
        changed
    }
}
