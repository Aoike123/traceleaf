//! Small shared helpers for the direct-connect pool runtime.

use std::sync::{Mutex, MutexGuard};

/// Wall-clock milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> i64 {
    os_core::time::now_ms()
}

/// Saturating `i64` millisecond addition.
pub(crate) fn saturating_add_ms(base_ms: i64, delta_ms: u64) -> i64 {
    base_ms.saturating_add(i64::try_from(delta_ms).unwrap_or(i64::MAX))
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
