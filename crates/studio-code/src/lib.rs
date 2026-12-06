//! Native Rust Code Studio: automatic Git Worktree concurrency isolation, diff/revert, PTY terminal, and file watch.
//!
//! Layering:
//! - [`path_guard`] — traversal / UNC / NUL / symlink-escape rejection (Exit Gate #4 friendly).
//! - [`git`] — argv-array git runner on `std::process::Command` (no shell, no tokio).
//! - [`worktree`] — concurrency supervisor writing **only** under a dedicated OS worktree root.
//! - [`diff`] — `--numstat` + unified hunk parsing and single-file revert.
//! - [`pty`] — [`pty::PtyBackend`] seam with a pipes-based [`pty::CommandPtyRunner`].
//! - [`tools`] — guarded workspace tools.
//! - [`plugin`] — the `StudioPlugin` implementation.

pub mod attention;
pub mod diff;
pub mod error;
pub mod git;
pub mod hash;
pub mod path_guard;
pub mod plugin;
pub mod pty;
pub mod tools;
pub mod worktree;

pub use error::{CodeError, CodeResult};
pub use plugin::CodeStudio;

#[cfg(test)]
mod integration_tests;
