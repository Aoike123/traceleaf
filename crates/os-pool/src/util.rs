//! Small shared helpers for the direct-connect pool runtime.

use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// Wall-clock milliseconds since the Unix epoch.
///
/// The pool deliberately depends only on `std`; no external clock crate is used.
pub(crate) fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis().min(i64::MAX as u128) as i64,
        Err(_) => 0,
    }
}

/// Saturating `i64` millisecond addition.
pub(crate) fn saturating_add_ms(base_ms: i64, delta_ms: u64) -> i64 {
    base_ms.saturating_add(delta_ms.min(i64::MAX as u64) as i64)
}

/// A poison-tolerant mutex lock.
///
/// Router state is plain data; if a panic happened while updating a cooldown
/// counter, recovering the guard is safer than turning every future acquire
/// into a hard failure.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Clamp a quota fraction into `[0.0, 1.0]`, treating NaN/inf as zero.
pub(crate) fn clamp_fraction(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}
