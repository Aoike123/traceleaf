//! Single-cycle auto-wake fuse.
//!
//! Auto-wake is a deliberately conservative feature: it is disabled unless an
//! operator explicitly enables it, and even then it may fire at most once per
//! quota cycle. A new cycle re-arms the fuse; disabling and re-enabling it does
//! not.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::util::lock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoWakePhase {
    Disabled,
    Armed,
    Spent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoWakeSnapshot {
    pub enabled: bool,
    pub cycle_id: Option<String>,
    pub fired_in_cycle: bool,
    pub fire_count: u64,
    pub last_fired_at_ms: Option<i64>,
}

#[derive(Debug, Default)]
struct AutoWakeInner {
    enabled: bool,
    cycle_id: Option<String>,
    fired_in_cycle: bool,
    fire_count: u64,
    last_fired_at_ms: Option<i64>,
}

/// At-most-once-per-cycle fuse, disabled by default.
#[derive(Debug, Clone)]
pub struct AutoWake {
    inner: Arc<Mutex<AutoWakeInner>>,
}

impl AutoWake {
    /// Strictly disabled by default.
    pub fn new() -> Self {
        Self::with_enabled(false)
    }

    pub fn with_enabled(enabled: bool) -> Self {
        Self {
            inner: Arc::new(Mutex::new(AutoWakeInner {
                enabled,
                ..AutoWakeInner::default()
            })),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        lock(self.inner.as_ref()).enabled = enabled;
    }

    pub fn enable(&self) {
        self.set_enabled(true);
    }

    pub fn disable(&self) {
        self.set_enabled(false);
    }

    pub fn is_enabled(&self) -> bool {
        lock(self.inner.as_ref()).enabled
    }

    pub fn phase(&self) -> AutoWakePhase {
        let inner = lock(self.inner.as_ref());
        if !inner.enabled {
            AutoWakePhase::Disabled
        } else if inner.fired_in_cycle {
            AutoWakePhase::Spent
        } else {
            AutoWakePhase::Armed
        }
    }

    /// Attempt to consume the fuse for `cycle_id`.
    ///
    /// Returns `false` while disabled, and also returns `false` for every call
    /// after the first successful fire in the same cycle.
    pub fn try_fire(&self, cycle_id: &str, now_ms: i64) -> bool {
        let mut inner = lock(self.inner.as_ref());
        if !inner.enabled {
            return false;
        }
        if inner.cycle_id.as_deref() != Some(cycle_id) {
            inner.cycle_id = Some(cycle_id.to_string());
            inner.fired_in_cycle = false;
        }
        if inner.fired_in_cycle {
            return false;
        }
        inner.fired_in_cycle = true;
        inner.fire_count = inner.fire_count.saturating_add(1);
        inner.last_fired_at_ms = Some(now_ms);
        true
    }

    /// Declare a cycle boundary. Calling this repeatedly with the same cycle
    /// id does not re-arm an already spent fuse.
    pub fn begin_cycle(&self, cycle_id: &str) -> bool {
        let mut inner = lock(self.inner.as_ref());
        if inner.cycle_id.as_deref() == Some(cycle_id) {
            return false;
        }
        inner.cycle_id = Some(cycle_id.to_string());
        inner.fired_in_cycle = false;
        true
    }

    pub fn try_wake(&self, cycle_id: &str, now_ms: i64) -> bool {
        self.try_fire(cycle_id, now_ms)
    }

    pub fn is_spent(&self, cycle_id: &str) -> bool {
        let inner = lock(self.inner.as_ref());
        inner.fired_in_cycle && inner.cycle_id.as_deref() == Some(cycle_id)
    }

    pub fn fire_count(&self) -> u64 {
        lock(self.inner.as_ref()).fire_count
    }

    pub fn last_fired_at_ms(&self) -> Option<i64> {
        lock(self.inner.as_ref()).last_fired_at_ms
    }

    pub fn snapshot(&self) -> AutoWakeSnapshot {
        let inner = lock(self.inner.as_ref());
        AutoWakeSnapshot {
            enabled: inner.enabled,
            cycle_id: inner.cycle_id.clone(),
            fired_in_cycle: inner.fired_in_cycle,
            fire_count: inner.fire_count,
            last_fired_at_ms: inner.last_fired_at_ms,
        }
    }

    /// Return to the strict default state.
    pub fn reset(&self) {
        let mut inner = lock(self.inner.as_ref());
        *inner = AutoWakeInner::default();
    }
}

impl Default for AutoWake {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn auto_wake_is_disabled_by_default_and_single_shot_per_cycle() {
        let fuse = AutoWake::new();
        assert!(!fuse.is_enabled());
        assert_eq!(fuse.phase(), AutoWakePhase::Disabled);
        assert!(!fuse.try_fire("cycle-1", 1_000));
        assert!(!fuse.try_fire("cycle-1", 1_001));
        assert_eq!(fuse.fire_count(), 0);

        fuse.set_enabled(true);
        assert_eq!(fuse.phase(), AutoWakePhase::Armed);
        assert!(fuse.try_fire("cycle-1", 1_002));
        assert!(!fuse.try_fire("cycle-1", 1_003));
        assert_eq!(fuse.phase(), AutoWakePhase::Spent);
        assert!(fuse.is_spent("cycle-1"));

        // A genuine cycle boundary re-arms exactly once.
        assert!(fuse.try_fire("cycle-2", 1_004));
        assert!(!fuse.try_fire("cycle-2", 1_005));

        // Disabling and re-enabling is not a cycle boundary.
        fuse.set_enabled(false);
        fuse.set_enabled(true);
        assert!(!fuse.try_fire("cycle-2", 1_006));
        assert_eq!(fuse.fire_count(), 2);
        assert_eq!(fuse.last_fired_at_ms(), Some(1_004));
    }

    #[tokio::test]
    async fn begin_cycle_never_rearms_the_same_cycle() {
        let fuse = AutoWake::with_enabled(true);
        assert!(fuse.begin_cycle("c1"));
        assert!(fuse.try_fire("c1", 10));
        assert!(!fuse.begin_cycle("c1"));
        assert!(!fuse.try_fire("c1", 11));
        assert!(fuse.begin_cycle("c2"));
        assert!(fuse.try_fire("c2", 12));
        assert_eq!(fuse.fire_count(), 2);
    }

    #[tokio::test]
    async fn reset_returns_to_strict_default() {
        let fuse = AutoWake::with_enabled(true);
        assert!(fuse.try_fire("c1", 1));
        assert_eq!(fuse.fire_count(), 1);
        fuse.reset();
        assert!(!fuse.is_enabled());
        assert_eq!(fuse.phase(), AutoWakePhase::Disabled);
        assert_eq!(fuse.fire_count(), 0);
        assert!(!fuse.try_fire("c1", 2));
    }
}
