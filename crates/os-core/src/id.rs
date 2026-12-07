//! Monotonic-ish process-unique identifier generator.

use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Generates a compact, collision-resistant ID prefixed with `kind`.
pub fn next_id(kind: &str) -> String {
    let ts = crate::time::now_ms();
    let pid = std::process::id();
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{kind}-{ts:x}-{pid:x}-{seq:x}")
}
