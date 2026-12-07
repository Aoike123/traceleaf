//! Shared wall-clock time helpers.

use std::time::{SystemTime, UNIX_EPOCH};

/// Wall-clock milliseconds since the Unix epoch.
/// Clamped to `i64::MAX` to match the SQLite schema and TypeScript contracts.
pub fn now_ms() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    elapsed.as_millis().min(i64::MAX as u128) as i64
}

/// Wall-clock milliseconds as `u64` for file/trash metadata timestamps.
pub fn now_ms_u64() -> u64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    elapsed.as_millis().min(u64::MAX as u128) as u64
}
