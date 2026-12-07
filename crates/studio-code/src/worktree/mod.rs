//! Git worktree concurrency supervisor.
//!
//! **Exit Gate #4** — every worktree lives under a *dedicated OS worktree root*
//! (default `<temp>/meridian-worktrees`, overridable via `MERIDIAN_WORKTREE_ROOT`).
//! Nothing is ever created inside the user's project directory: no `.meridian/`,
//! no `.vw/`, no scratch database.

mod hidden_scan;
mod merge;
mod supervisor;
mod types;

pub use hidden_scan::{HiddenScanResult, list_user_visible_entries, scan_for_hidden_state};
pub use supervisor::WorktreeSupervisor;
pub use types::{
    MergeReport, ReleaseOutcome, WorktreeConfig, WorktreeRecord, default_worktree_root,
};
#[cfg(test)]
pub(crate) use types::{WORKTREE_ROOT_ENV, handle_from_record, handle_id, now_ms, slugify};

#[cfg(test)]
mod tests;
