//! Dedicated Remotion render gate.
//!
//! **Isolation invariant**: MP4 exports acquire a slot from a dedicated
//! `Arc<Semaphore>` clamped to `1..=2`, so a heavy Remotion export can never starve
//! control-plane RPCs (canvas reads, driver listings) or the 60fps preview path —
//! those never touch this gate.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Lower bound of the render concurrency clamp.
pub const MIN_RENDER_LIMIT: usize = 1;
/// Upper bound of the render concurrency clamp.
pub const MAX_RENDER_LIMIT: usize = 2;

/// Clamps a requested render concurrency into `1..=2`.
///
/// Mirrors `clampRenderLimit` in `workers/video-node/src/render-queue.ts`, but
/// handles `0` and non-finite inputs fail-safe (never below 1).
pub fn clamp_render_limit(limit: usize) -> usize {
    limit.clamp(MIN_RENDER_LIMIT, MAX_RENDER_LIMIT)
}

/// Snapshot of the gate counters (mirrors `RenderQueueStats`).
pub type RenderGateStats = crate::protocol::RenderQueueStats;

struct Waiting(Arc<RenderGate>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.queued.fetch_sub(1, Ordering::SeqCst);
    }
}

/// An acquired render slot.
///
/// Dropping the permit releases the slot immediately, so a panicking or cancelled
/// export can never leak capacity (the "crash = zero deadlock" invariant).
pub struct RenderPermit {
    _permit: OwnedSemaphorePermit,
    gate: Arc<RenderGate>,
}

impl std::fmt::Debug for RenderPermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderPermit")
            .field("limit", &self.gate.limit())
            .finish_non_exhaustive()
    }
}

impl RenderPermit {
    /// Clamped limit of the owning gate.
    pub fn limit(&self) -> usize {
        self.gate.limit()
    }

    /// Records a successful export and releases its slot.
    pub fn complete(self) {
        self.gate.completed.fetch_add(1, Ordering::SeqCst);
    }

    /// Records a failed export and releases its slot.
    pub fn fail(self) {
        self.gate.record_failure();
    }
}

impl Drop for RenderPermit {
    fn drop(&mut self) {
        // The owned permit drops after this method, so the next holder sees
        // this slot removed from the active count before it can acquire it.
        self.gate.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Isolated render semaphore plus live counters.
#[derive(Debug)]
pub struct RenderGate {
    semaphore: Arc<Semaphore>,
    limit: usize,
    active: AtomicU32,
    queued: AtomicU32,
    completed: AtomicU32,
    failed: AtomicU32,
    peak_active: AtomicU32,
    acquired_total: AtomicU64,
}

impl RenderGate {
    /// Creates a gate with the given requested limit, clamped into `1..=2`.
    pub fn new(requested_limit: usize) -> Arc<Self> {
        let limit = clamp_render_limit(requested_limit);
        Arc::new(Self {
            semaphore: Arc::new(Semaphore::new(limit)),
            limit,
            active: AtomicU32::new(0),
            queued: AtomicU32::new(0),
            completed: AtomicU32::new(0),
            failed: AtomicU32::new(0),
            peak_active: AtomicU32::new(0),
            acquired_total: AtomicU64::new(0),
        })
    }

    /// Clamped limit.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Currently available slots.
    pub fn available(&self) -> usize {
        self.semaphore.available_permits()
    }

    /// Total permits ever handed out.
    pub fn acquired_total(&self) -> u64 {
        self.acquired_total.load(Ordering::SeqCst)
    }

    /// Highest observed concurrency.
    pub fn peak_active(&self) -> u32 {
        self.peak_active.load(Ordering::SeqCst)
    }

    /// Live counter snapshot.
    pub fn stats(&self) -> RenderGateStats {
        RenderGateStats {
            limit: self.limit as u32,
            active: self.active.load(Ordering::SeqCst),
            queued: self.queued.load(Ordering::SeqCst),
            completed: self.completed.load(Ordering::SeqCst),
            failed: self.failed.load(Ordering::SeqCst),
            peak_active: self.peak_active.load(Ordering::SeqCst),
        }
    }

    pub(crate) fn record_failure(&self) {
        self.failed.fetch_add(1, Ordering::SeqCst);
    }

    /// Waits for a render slot.
    ///
    /// The returned [`RenderPermit`] releases the slot on drop, and the caller is
    /// expected to call [`RenderPermit::complete`] or [`RenderPermit::fail`].
    pub fn acquire(
        self: &Arc<Self>,
    ) -> impl Future<Output = Result<RenderPermit, RenderGateError>> + Send + 'static {
        self.queued.fetch_add(1, Ordering::SeqCst);
        let waiting = Waiting(self.clone());
        async move {
            let permit = waiting
                .0
                .semaphore
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| RenderGateError::Closed)?;
            let held = waiting.0.hold(permit);
            drop(waiting);
            Ok(held)
        }
    }

    /// Non-blocking variant; returns `None` when no slot is free.
    ///
    /// Not counted as `queued` because the caller never waited.
    pub fn try_acquire(self: &Arc<Self>) -> Option<RenderPermit> {
        let permit = Arc::clone(&self.semaphore).try_acquire_owned().ok()?;
        Some(self.hold(permit))
    }

    fn hold(self: &Arc<Self>, permit: OwnedSemaphorePermit) -> RenderPermit {
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak_active.fetch_max(active, Ordering::SeqCst);
        self.acquired_total.fetch_add(1, Ordering::SeqCst);
        RenderPermit {
            _permit: permit,
            gate: Arc::clone(self),
        }
    }
}

/// Render gate failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderGateError {
    /// The semaphore was closed while waiting for a slot.
    Closed,
}

impl std::fmt::Display for RenderGateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => write!(f, "render gate closed while waiting for a slot"),
        }
    }
}

impl std::error::Error for RenderGateError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Minimal executor for the async gate tests (the crate has no dev-dependencies).
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        use std::sync::Arc as StdArc;
        use std::task::{Context, Poll, Wake, Waker};

        struct NoopWake;
        impl Wake for NoopWake {
            fn wake(self: StdArc<Self>) {}
        }

        let waker = Waker::from(StdArc::new(NoopWake));
        let mut cx = Context::from_waker(&waker);
        let mut future = Box::pin(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(value) => return value,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    #[test]
    fn clamps_into_one_through_two() {
        assert_eq!(clamp_render_limit(0), 1);
        assert_eq!(clamp_render_limit(1), 1);
        assert_eq!(clamp_render_limit(2), 2);
        assert_eq!(clamp_render_limit(3), 2);
        assert_eq!(clamp_render_limit(usize::MAX), 2);
        assert_eq!(RenderGate::new(0).limit(), 1);
        assert_eq!(RenderGate::new(10).limit(), 2);
        assert_eq!(RenderGate::new(2).limit(), 2);
    }

    #[test]
    fn peak_concurrency_never_exceeds_the_clamped_limit() {
        for requested in [0usize, 1, 2, 5, 64] {
            let gate = RenderGate::new(requested);
            let limit = gate.limit();
            let observed = Arc::new(AtomicUsize::new(0));
            let peak = Arc::new(AtomicUsize::new(0));

            let mut handles = Vec::new();
            for _ in 0..8 {
                let gate = Arc::clone(&gate);
                let observed = Arc::clone(&observed);
                let peak = Arc::clone(&peak);
                handles.push(std::thread::spawn(move || {
                    block_on(async move {
                        let permit = gate.acquire().await.expect("acquire");
                        let now = observed.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(2));
                        observed.fetch_sub(1, Ordering::SeqCst);
                        permit.complete();
                    })
                }));
            }
            for handle in handles {
                handle.join().expect("thread");
            }

            let peak_observed = peak.load(Ordering::SeqCst);
            assert!(
                peak_observed <= limit,
                "requested={requested} limit={limit} peak={peak_observed}"
            );
            assert_eq!(gate.stats().active, 0, "no permit may leak");
            assert_eq!(gate.stats().queued, 0, "no waiter may leak");
            assert_eq!(gate.stats().completed, 8);
            assert!(gate.peak_active() >= peak_observed as u32);
            assert!(gate.peak_active() <= limit as u32);
        }
    }

    #[test]
    fn permits_are_released_on_drop_even_without_complete() {
        let gate = RenderGate::new(1);
        {
            let _permit = gate.try_acquire().expect("slot free");
            assert_eq!(gate.available(), 0);
            assert_eq!(gate.stats().active, 1);
        }
        assert_eq!(gate.available(), 1);
        assert_eq!(gate.stats().active, 0);
        assert_eq!(gate.stats().queued, 0);
        assert_eq!(
            gate.stats().completed,
            0,
            "drop alone must not count as success"
        );
    }

    #[test]
    fn try_acquire_returns_none_when_saturated() {
        let gate = RenderGate::new(2);
        let first = gate.try_acquire().expect("first");
        let second = gate.try_acquire().expect("second");
        assert!(gate.try_acquire().is_none());
        assert_eq!(gate.stats().active, 2);
        assert_eq!(gate.peak_active(), 2);
        drop(first);
        drop(second);
        assert_eq!(gate.stats().active, 0);
        assert!(gate.try_acquire().is_some());
    }

    #[test]
    fn failure_counter_is_tracked_separately() {
        let gate = RenderGate::new(1);
        block_on(async {
            let permit = gate.acquire().await.expect("acquire");
            permit.fail();
        });
        assert_eq!(gate.stats().failed, 1);
        assert_eq!(gate.stats().completed, 0);
    }

    #[test]
    fn stats_serialize_to_the_worker_wire_shape() {
        let stats = RenderGateStats {
            limit: 2,
            active: 1,
            queued: 0,
            completed: 3,
            failed: 1,
            peak_active: 2,
        };
        let json = serde_json::to_value(stats).expect("serialize");
        assert_eq!(json["limit"], 2);
        assert_eq!(json["active"], 1);
        assert_eq!(json["queued"], 0);
        assert_eq!(json["completed"], 3);
        assert_eq!(json["failed"], 1);
        assert_eq!(json["peak_active"], 2);
    }

    #[test]
    fn gate_error_is_displayable() {
        assert_eq!(
            RenderGateError::Closed.to_string(),
            "render gate closed while waiting for a slot"
        );
    }
}
