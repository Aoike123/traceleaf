//! Small std-only helpers shared by the governance stores.

pub fn now_ms() -> i64 {
    os_core::time::now_ms()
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
