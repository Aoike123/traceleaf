//! Small std-only helpers shared by the governance stores.

use std::time::{SystemTime, UNIX_EPOCH};

/// Wall-clock milliseconds since the Unix epoch.
///
/// Meridian deliberately keeps timestamps as plain `i64` milliseconds so the
/// SQLite schema and the TypeScript contracts share one representation.
pub fn now_ms() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    elapsed.as_millis().min(i64::MAX as u128) as i64
}

/// Alias kept for callers that prefer a more explicit timestamp name.
pub fn current_time_ms() -> i64 {
    now_ms()
}

pub(crate) fn normalize_ttl(ttl_ms: i64, default_ttl_ms: i64) -> i64 {
    if ttl_ms > 0 {
        ttl_ms
    } else if default_ttl_ms > 0 {
        default_ttl_ms
    } else {
        1
    }
}

pub(crate) fn normalize_interval(interval_ms: i64, default_interval_ms: i64) -> i64 {
    if interval_ms > 0 {
        interval_ms
    } else if default_interval_ms > 0 {
        default_interval_ms
    } else {
        1
    }
}
