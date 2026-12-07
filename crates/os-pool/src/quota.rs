//! Subscription-pool quota guard.
//!
//! When every subscription endpoint for the primary pool is exhausted, the
//! guard switches selection to the fallback API pool. It keeps returning the
//! fallback until `resets_at_ms`, then automatically recovers to the primary
//! pool without an explicit operator action.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::util::{lock, now_ms, saturating_add_ms};
use crate::{EndpointOutcome, QuotaWindowKind};

/// Default pause used when an upstream quota error omits `resets_at_ms`.
pub const DEFAULT_QUOTA_PAUSE_MS: u64 = 5 * 60 * 60 * 1_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolSelection {
    Subscription { pool_id: String },
    FallbackApi { pool_id: String },
}

impl PoolSelection {
    pub fn pool_id(&self) -> &str {
        match self {
            PoolSelection::Subscription { pool_id } | PoolSelection::FallbackApi { pool_id } => {
                pool_id
            }
        }
    }

    pub fn is_fallback(&self) -> bool {
        matches!(self, PoolSelection::FallbackApi { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaGuardSnapshot {
    pub primary_pool_id: String,
    pub fallback_pool_id: String,
    pub exhausted: bool,
    pub resets_at_ms: Option<i64>,
    pub exhaustions: u64,
    pub window: Option<QuotaWindowKind>,
}

#[derive(Clone, Debug, Default)]
struct GuardState {
    exhausted: bool,
    resets_at_ms: Option<i64>,
    exhaustions: u64,
    window: Option<QuotaWindowKind>,
}

fn recover_if_expired(state: &mut GuardState, now_ms: i64) {
    if state.exhausted
        && state
            .resets_at_ms
            .is_some_and(|resets_at_ms| now_ms >= resets_at_ms)
    {
        state.exhausted = false;
        state.resets_at_ms = None;
        state.window = None;
    }
}

struct GuardInner {
    primary_pool_id: String,
    fallback_pool_id: String,
    state: Mutex<GuardState>,
}

/// Tracks subscription exhaustion and exposes the current pool selection.
#[derive(Clone)]
pub struct QuotaGuard {
    inner: Arc<GuardInner>,
}

impl fmt::Debug for QuotaGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock(&self.inner.state);
        f.debug_struct("QuotaGuard")
            .field("primary_pool_id", &self.inner.primary_pool_id)
            .field("fallback_pool_id", &self.inner.fallback_pool_id)
            .field("exhausted", &state.exhausted)
            .field("resets_at_ms", &state.resets_at_ms)
            .field("exhaustions", &state.exhaustions)
            .finish()
    }
}

impl QuotaGuard {
    pub fn new(primary_pool_id: impl Into<String>, fallback_pool_id: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(GuardInner {
                primary_pool_id: primary_pool_id.into(),
                fallback_pool_id: fallback_pool_id.into(),
                state: Mutex::new(GuardState::default()),
            }),
        }
    }

    pub fn primary_pool_id(&self) -> &str {
        &self.inner.primary_pool_id
    }

    pub fn fallback_pool_id(&self) -> &str {
        &self.inner.fallback_pool_id
    }

    /// Current selection evaluated at the wall clock.
    pub fn current(&self) -> PoolSelection {
        self.select_at(now_ms())
    }

    pub fn select(&self) -> PoolSelection {
        self.current()
    }

    /// Deterministic selection used by tests and schedulers.
    pub fn select_at(&self, now_ms: i64) -> PoolSelection {
        let mut state = lock(&self.inner.state);
        recover_if_expired(&mut state, now_ms);

        if state.exhausted {
            PoolSelection::FallbackApi {
                pool_id: self.inner.fallback_pool_id.clone(),
            }
        } else {
            PoolSelection::Subscription {
                pool_id: self.inner.primary_pool_id.clone(),
            }
        }
    }

    /// Alias with a clearer name for scheduler call sites.
    pub fn select_pool(&self, now_ms: i64) -> PoolSelection {
        self.select_at(now_ms)
    }

    pub fn mark_exhausted(
        &self,
        resets_at_ms: Option<i64>,
        window: QuotaWindowKind,
    ) -> PoolSelection {
        self.mark_exhausted_at(now_ms(), resets_at_ms, window)
    }

    pub fn record_exhausted(
        &self,
        resets_at_ms: Option<i64>,
        window: QuotaWindowKind,
    ) -> PoolSelection {
        self.mark_exhausted(resets_at_ms, window)
    }

    /// Mark the subscription pool exhausted until `resets_at_ms` (or a safe
    /// default pause when the upstream omitted the reset timestamp).
    pub fn mark_exhausted_at(
        &self,
        now_ms: i64,
        resets_at_ms: Option<i64>,
        window: QuotaWindowKind,
    ) -> PoolSelection {
        let reset =
            resets_at_ms.unwrap_or_else(|| saturating_add_ms(now_ms, DEFAULT_QUOTA_PAUSE_MS));
        let mut state = lock(&self.inner.state);
        state.exhausted = true;
        state.resets_at_ms = Some(reset);
        state.exhaustions = state.exhaustions.saturating_add(1);
        state.window = Some(window);
        PoolSelection::FallbackApi {
            pool_id: self.inner.fallback_pool_id.clone(),
        }
    }

    /// Feed the guard directly from an endpoint outcome.
    pub fn observe_outcome(&self, outcome: &EndpointOutcome) -> PoolSelection {
        match outcome {
            EndpointOutcome::QuotaExhausted {
                resets_at_ms,
                window,
            } => self.mark_exhausted(*resets_at_ms, *window),
            _ => self.current(),
        }
    }

    pub fn is_exhausted_at(&self, now_ms: i64) -> bool {
        self.select_at(now_ms).is_fallback()
    }

    pub fn is_exhausted(&self) -> bool {
        self.is_exhausted_at(now_ms())
    }

    pub fn resets_at_ms(&self) -> Option<i64> {
        lock(&self.inner.state).resets_at_ms
    }

    pub fn exhaustions(&self) -> u64 {
        lock(&self.inner.state).exhaustions
    }

    /// Manual recovery (normally unnecessary: resets recover automatically).
    pub fn clear(&self) {
        let mut state = lock(&self.inner.state);
        state.exhausted = false;
        state.resets_at_ms = None;
        state.window = None;
    }

    pub fn snapshot(&self) -> QuotaGuardSnapshot {
        let now = now_ms();
        let mut state = lock(&self.inner.state);
        // Lazily apply auto-recovery before exposing the snapshot.
        recover_if_expired(&mut state, now);
        QuotaGuardSnapshot {
            primary_pool_id: self.inner.primary_pool_id.clone(),
            fallback_pool_id: self.inner.fallback_pool_id.clone(),
            exhausted: state.exhausted,
            resets_at_ms: state.resets_at_ms,
            exhaustions: state.exhaustions,
            window: state.window,
        }
    }
}

/// Thread-safe registry of [`QuotaGuard`] instances keyed by `primary_pool_id`.
#[derive(Clone, Default)]
pub struct QuotaGuardRegistry {
    guards: Arc<Mutex<HashMap<String, QuotaGuard>>>,
}

impl fmt::Debug for QuotaGuardRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let guards = lock(&self.guards);
        f.debug_struct("QuotaGuardRegistry")
            .field("count", &guards.len())
            .finish()
    }
}

impl QuotaGuardRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &self,
        primary_pool_id: impl Into<String>,
        fallback_pool_id: impl Into<String>,
    ) -> QuotaGuard {
        let primary = primary_pool_id.into();
        let fallback = fallback_pool_id.into();
        let mut guards = lock(&self.guards);
        if let Some(existing) = guards.get(&primary)
            && existing.fallback_pool_id() == fallback
        {
            return existing.clone();
        }
        let guard = QuotaGuard::new(primary.clone(), fallback);
        guards.insert(primary, guard.clone());
        guard
    }

    /// Registers a primary -> fallback quota guard if absent, or updates the fallback pool
    /// when the existing guard is not currently exhausted.
    ///
    /// Preserves active exhaustion state if the primary pool is already exhausted, and
    /// returns `None` if either pool ID is empty or both refer to the same pool.
    pub fn register_if_absent(
        &self,
        primary_pool_id: &str,
        fallback_pool_id: &str,
    ) -> Option<QuotaGuard> {
        let primary = primary_pool_id.trim();
        let fallback = fallback_pool_id.trim();
        if primary.is_empty() || fallback.is_empty() || primary == fallback {
            return None;
        }
        let mut guards = lock(&self.guards);
        if let Some(existing) = guards.get(primary)
            && (existing.fallback_pool_id() == fallback || existing.is_exhausted())
        {
            return Some(existing.clone());
        }
        let guard = QuotaGuard::new(primary.to_owned(), fallback.to_owned());
        guards.insert(primary.to_owned(), guard.clone());
        Some(guard)
    }

    /// Ensures the leading adaptive pool pair in `pool_chain` is registered without
    /// clobbering any active exhaustion state.
    pub fn sync_pool_chain(&self, pool_chain: &[String]) -> Option<QuotaGuard> {
        let mut pools = pool_chain
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let primary = pools.next()?;
        let fallback = pools.find(|p| *p != primary)?;
        self.register_if_absent(primary, fallback)
    }

    pub fn get(&self, primary_pool_id: &str) -> Option<QuotaGuard> {
        lock(&self.guards).get(primary_pool_id).cloned()
    }

    pub fn get_or_register(
        &self,
        primary_pool_id: &str,
        fallback_pool_id: Option<&str>,
    ) -> Option<QuotaGuard> {
        let mut guards = lock(&self.guards);
        if let Some(existing) = guards.get(primary_pool_id) {
            return Some(existing.clone());
        }
        let fallback = fallback_pool_id.filter(|fb| !fb.trim().is_empty())?;
        let guard = QuotaGuard::new(primary_pool_id.to_owned(), fallback.to_owned());
        guards.insert(primary_pool_id.to_owned(), guard.clone());
        Some(guard)
    }

    pub fn select_pool(&self, primary_pool_id: &str) -> Option<PoolSelection> {
        self.get(primary_pool_id).map(|guard| guard.select())
    }

    /// Returns whether `primary_pool_id` is currently marked exhausted at `now_ms`.
    pub fn is_exhausted_at(&self, primary_pool_id: &str, now_ms: i64) -> bool {
        self.get(primary_pool_id)
            .is_some_and(|guard| guard.is_exhausted_at(now_ms))
    }

    pub fn mark_exhausted(
        &self,
        primary_pool_id: &str,
        resets_at_ms: Option<i64>,
        window: QuotaWindowKind,
    ) -> Option<PoolSelection> {
        self.get(primary_pool_id)
            .map(|guard| guard.mark_exhausted(resets_at_ms, window))
    }

    pub fn observe_outcome(
        &self,
        primary_pool_id: &str,
        outcome: &EndpointOutcome,
    ) -> Option<PoolSelection> {
        self.get(primary_pool_id)
            .map(|guard| guard.observe_outcome(outcome))
    }

    pub fn snapshots(&self) -> Vec<QuotaGuardSnapshot> {
        let guards: Vec<QuotaGuard> = {
            let guards = lock(&self.guards);
            guards.values().cloned().collect()
        };
        let mut snapshots: Vec<QuotaGuardSnapshot> =
            guards.iter().map(QuotaGuard::snapshot).collect();
        snapshots.sort_by(|a, b| a.primary_pool_id.cmp(&b.primary_pool_id));
        snapshots
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<QuotaGuard>();
    assert_send_sync::<QuotaGuardRegistry>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn quota_guard_switches_to_fallback_and_recovers_after_reset() {
        let guard = QuotaGuard::new("subscription-pool", "fallback-api-pool");

        assert_eq!(
            guard.select_at(1_000),
            PoolSelection::Subscription {
                pool_id: "subscription-pool".to_string()
            }
        );

        let selected = guard.mark_exhausted_at(1_000, Some(5_000), QuotaWindowKind::FiveHour);
        assert_eq!(
            selected,
            PoolSelection::FallbackApi {
                pool_id: "fallback-api-pool".to_string()
            }
        );
        assert_eq!(guard.exhaustions(), 1);

        assert_eq!(
            guard.select_at(4_999),
            PoolSelection::FallbackApi {
                pool_id: "fallback-api-pool".to_string()
            }
        );
        assert!(guard.is_exhausted_at(4_999));
        assert_eq!(
            guard.select_at(5_000),
            PoolSelection::Subscription {
                pool_id: "subscription-pool".to_string()
            }
        );
        assert!(!guard.is_exhausted_at(5_000));
        assert_eq!(guard.resets_at_ms(), None);
    }

    #[tokio::test]
    async fn missing_reset_timestamp_uses_bounded_default_pause() {
        let guard = QuotaGuard::new("sub", "api");
        guard.mark_exhausted_at(10_000, None, QuotaWindowKind::Weekly);
        let reset = guard
            .resets_at_ms()
            .expect("default reset must be recorded");
        assert_eq!(reset, 10_000 + DEFAULT_QUOTA_PAUSE_MS as i64);
        assert!(guard.is_exhausted_at(reset - 1));
        assert!(!guard.is_exhausted_at(reset));
    }

    #[tokio::test]
    async fn quota_outcome_is_observed_without_manual_wiring() {
        let guard = QuotaGuard::new("sub", "api");
        let selected = guard.observe_outcome(&EndpointOutcome::QuotaExhausted {
            resets_at_ms: Some(now_ms() + 60_000),
            window: QuotaWindowKind::FiveHour,
        });
        assert!(selected.is_fallback());
        assert_eq!(selected.pool_id(), "api");

        // Non-quota outcomes while exhausted keep the fallback until reset.
        let still_fallback = guard.observe_outcome(&EndpointOutcome::Ok { latency_ms: 12 });
        assert!(still_fallback.is_fallback());

        guard.clear();
        assert!(!guard.is_exhausted());
        let recovered = guard.observe_outcome(&EndpointOutcome::Ok { latency_ms: 12 });
        assert!(!recovered.is_fallback());
        assert_eq!(recovered.pool_id(), "sub");
    }

    #[test]
    fn registry_snapshots_are_sorted_and_auto_recover_past_reset() {
        let registry = QuotaGuardRegistry::new();
        assert!(registry.get_or_register("ignored", None).is_none());
        assert!(registry.get_or_register("ignored", Some("   ")).is_none());

        let g_b = registry
            .get_or_register("pool-b", Some("api-b"))
            .expect("valid fallback registers guard");
        let g_a = registry.register("pool-a", "api-a");

        g_a.mark_exhausted_at(1_000, Some(2_000), QuotaWindowKind::FiveHour);
        g_b.mark_exhausted_at(now_ms(), Some(now_ms() + 60_000), QuotaWindowKind::Weekly);

        let snapshots = registry.snapshots();
        assert_eq!(snapshots.len(), 2);
        assert_eq!(snapshots[0].primary_pool_id, "pool-a");
        assert!(
            !snapshots[0].exhausted,
            "expired guard must auto-recover in snapshot"
        );
        assert_eq!(snapshots[0].exhaustions, 1);
        assert_eq!(snapshots[0].resets_at_ms, None);

        assert_eq!(snapshots[1].primary_pool_id, "pool-b");
        assert!(snapshots[1].exhausted);
        assert_eq!(snapshots[1].window, Some(QuotaWindowKind::Weekly));
    }

    #[tokio::test]
    async fn registry_handles_concurrent_updates_and_snapshots_without_deadlock() {
        let registry = QuotaGuardRegistry::new();
        let future_reset = now_ms() + 60_000;
        let mut tasks = tokio::task::JoinSet::new();
        for worker in 0..8 {
            let reg = registry.clone();
            tasks.spawn(async move {
                let primary = format!("sub-{}", worker % 3);
                let fallback = format!("api-{}", worker % 3);
                let guard = reg.register(primary.clone(), fallback);
                for iter in 0..25 {
                    if iter % 5 == 0 {
                        let _ = reg.mark_exhausted(
                            &primary,
                            Some(future_reset),
                            QuotaWindowKind::FiveHour,
                        );
                    } else {
                        let _ = reg.select_pool(&primary);
                    }
                    if iter % 7 == 0 {
                        let _ = reg.snapshots();
                    }
                    let _ = guard.is_exhausted();
                }
            });
        }
        while let Some(res) = tasks.join_next().await {
            res.expect("concurrent worker must not panic");
        }
        let snaps = registry.snapshots();
        assert_eq!(snaps.len(), 3);
        assert!(snaps.iter().all(|s| s.exhaustions > 0));
    }

    #[test]
    fn register_if_absent_preserves_exhaustion_and_updates_when_recovered() {
        let registry = QuotaGuardRegistry::new();
        assert!(registry.register_if_absent("", "api-a").is_none());
        assert!(registry.register_if_absent("sub-a", "").is_none());
        assert!(registry.register_if_absent("sub-a", "sub-a").is_none());
        assert!(registry.sync_pool_chain(&["sub-a".into()]).is_none());

        let guard = registry
            .sync_pool_chain(&["sub-a".into(), "api-a".into(), "api-b".into()])
            .expect("sync_pool_chain registers leading pair");
        assert_eq!(guard.fallback_pool_id(), "api-a");

        // Exhaust primary pool: subsequent register_if_absent preserves active exhaustion & fallback.
        guard.mark_exhausted_at(now_ms(), Some(now_ms() + 60_000), QuotaWindowKind::FiveHour);
        let preserved = registry
            .register_if_absent("sub-a", "api-b")
            .expect("returns existing guard");
        assert!(preserved.is_exhausted());
        assert_eq!(preserved.fallback_pool_id(), "api-a");

        // After recovery, register_if_absent updates to the new fallback cleanly.
        guard.clear();
        let updated = registry
            .register_if_absent("sub-a", "api-b")
            .expect("updates fallback once not exhausted");
        assert!(!updated.is_exhausted());
        assert_eq!(updated.fallback_pool_id(), "api-b");
    }
}
