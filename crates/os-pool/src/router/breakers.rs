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

impl MediaBreakers {
    pub(super) fn with_db(db: OsDb, records: Vec<TrackedAlert>) -> Self {
        Self {
            db: Some(db),
            records,
            last_persist_error: None,
        }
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

    pub(super) fn last_persist_error(&self) -> Option<&str> {
        self.last_persist_error.as_deref()
    }

    pub(super) fn refresh(&mut self) -> Result<(), PoolError> {
        let Some(db) = self.db.as_ref() else {
            self.last_persist_error = None;
            return Ok(());
        };
        if let Err(err) = Self::refresh_records(&mut self.records, db) {
            self.last_persist_error = Some(err.to_string());
            return Err(err);
        }
        self.last_persist_error = None;
        Ok(())
    }

    fn refresh_records(records: &mut Vec<TrackedAlert>, db: &OsDb) -> Result<(), PoolError> {
        for record in records
            .iter_mut()
            .filter(|r| r.needs_save && !r.alert.resolved)
        {
            pool_db::save_ambiguity(db, &record.alert, &record.driver_id)?;
            record.needs_save = false;
        }
        let mut open: HashMap<_, _> = pool_db::open_ambiguities(db)?
            .into_iter()
            .map(|alert| (alert.alert_id.clone(), alert))
            .collect();
        let missing: Vec<_> = records
            .iter()
            .filter(|r| !r.alert.resolved)
            .filter(|r| open.remove(&r.alert.alert_id).is_none())
            .map(|r| r.alert.alert_id.as_str())
            .collect();
        // Only an explicit resolution can reopen a job, even if its inbox row disappears.
        let resolved = pool_db::resolution_times(db, &missing)?;
        for record in records.iter_mut().filter(|r| !r.alert.resolved) {
            if let Some(&at) = resolved.get(&record.alert.alert_id) {
                record.alert.resolved = true;
                record.alert.resolved_at_ms = at;
            }
        }
        let mut new: Vec<_> = open.into_values().collect();
        new.sort_by(|a, b| (a.created_at_ms, &a.alert_id).cmp(&(b.created_at_ms, &b.alert_id)));
        records.extend(new.into_iter().map(|alert| TrackedAlert {
            alert,
            driver_id: "unknown".into(),
            drained: false,
            needs_save: false,
        }));
        records.retain(|r| !(r.drained && r.alert.resolved));
        Ok(())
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

    pub(super) fn resolve(
        &mut self,
        matches: impl Fn(&AmbiguousAlert) -> bool,
    ) -> Result<bool, PoolError> {
        self.refresh()?;
        let ids: Vec<_> = self
            .open()
            .filter(|a| matches(a))
            .map(|a| a.alert_id.clone())
            .collect();
        if ids.is_empty() {
            return Ok(false);
        }
        let now = now_ms();
        if let Some(db) = &self.db {
            pool_db::resolve_ambiguities(db, &ids, now)?;
            self.refresh()?;
            let resolved: HashSet<_> = ids.into_iter().collect();
            return Ok(!self.open().any(|a| resolved.contains(&a.alert_id)));
        }
        for record in &mut self.records {
            if !record.alert.resolved && matches(&record.alert) {
                record.alert.resolved = true;
                record.alert.resolved_at_ms = Some(now);
            }
        }
        self.records.retain(|r| !(r.drained && r.alert.resolved));
        Ok(true)
    }
}
