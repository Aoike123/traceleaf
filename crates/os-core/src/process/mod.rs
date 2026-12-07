//! Cross-platform process-tree supervision and bounded stream readers.
//!
//! Ensures descendant processes (shells, CLI helpers, Remotion/Chromium children)
//! are bound to a Windows Job Object or Unix process group and terminated cleanly
//! without blocking Tokio worker threads.

mod async_tree;
mod streams;
mod sync_tree;
#[cfg(windows)]
mod windows_job;

pub use async_tree::AsyncProcessTree;
pub use streams::{DEFAULT_MAX_LINE_BYTES, read_bounded_line, read_bounded_to_end};
pub use sync_tree::ProcessTree;
#[cfg(windows)]
pub use windows_job::windows_async;
