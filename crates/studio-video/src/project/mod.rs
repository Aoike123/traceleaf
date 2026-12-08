//! Video Studio's canvas model, lineage traversals and host-owned project storage.

pub mod annotations;
pub mod groups;
pub mod lineage;
pub mod nodepacks;
pub mod nodetypes;
pub mod plan_normalize;
pub mod store;
pub mod trace;
pub mod trash;

pub use annotations::{
    Annotation, AnnotationAnchor, AnnotationError, AnnotationReply, AnnotationTarget,
    InstancePathStep, MAX_TARGETS, NewAnnotationSpec, RegionBounds, ReplySpec,
    apply_annotation_patch, clean_anchor, clean_targets, describe_anchor, describe_target,
    merge_annotations, prune_annotations, render_comment_tree, sanitize_put_annotation,
    scope_annotations, target_ids,
};
pub use groups::{
    CanvasReference, GroupCriterion, GroupError, GroupLockView, GroupReview, GroupReviewItem,
    GroupState, GroupThreadEntry, ProjectGroup, RefCategory, RefStatus, ReviewVerdict,
    can_move_group_state, category_of, expand_group_targets, extract_refs, groups_for_node,
    prune_missing_group_members,
};
pub use lineage::{
    EdgeKind, EdgeProvenance, ExportFreshness, ExportFreshnessStatus, ExportHashSnapshot,
    IssueSummary, LINEAGE_DEPTH, LineageEdge, LineageError, LineageGraph, LineageHop, LineageNode,
    LineageView, MAX_ISSUES, ProjectIssue, StaleRippleEntry, StaleRippleResult,
    compute_export_freshness, compute_stale_ripple, extract_edited_node_ids, is_protected_edge,
    protected_edge_reason, summarize_issues,
};
pub use nodepacks::{
    LoadedNodePacks, NodePack, PACK_API_VERSION, PackRiskTier, filter_types, load_node_packs,
    load_node_packs_with_builtins, node_type_file,
};
pub use nodetypes::{
    NodeOwner, NodeTypeDef, NodeTypeError, NodeTypeOrigin, PRODUCT_TRACE, TRACE_KINDS,
    TRACE_MAX_DEPTH, TraceKind, TraceSettings, WorkerStatus, builtin_node_types, builtin_registry,
    fallback_node_type, glob_matches, match_score, media_of, normalize_trace, normalize_type,
    resolve_builtin_type, resolve_type, resolve_type_in_map, types_for,
};
pub use plan_normalize::{
    Plan, PlanConfirm, PlanSource, PlanSourceKind, PlanStatus, PlanStep, ShotSpec, StepConfirm,
    flatten_steps, normalize_plan, normalize_shots,
};
pub use store::{
    StoreError, TargetLockGuard, TargetLockMap, VersionedDoc, atomic_write_bytes,
    atomic_write_json, atomic_write_str, locked_read_json, locked_update_json, locked_write_bytes,
    locked_write_json, read_json, read_json_or_default, read_versioned_json, write_versioned_json,
};
pub use trace::{
    TraceEvent, TraceEventKind, TraceRecorder, TraceScopeItem, TraceScopeResult, TraceScopeSkip,
    read_scope, scrub_json_value, scrub_secrets, scrub_secrets_with_literals, trace_rule_of,
};
pub use trash::{
    CrossVolumeOutcome, DELETION_CURSOR_FILE, DeletionCursor, DeletionCursorSince, DeletionRecord,
    ManagedTrashStore, TRASH_JOURNAL_FILE, TRASH_META_FILE, TRASH_PAYLOAD_DIR, TrashEntry,
    TrashError, TrashJournal, TrashJournalState, TrashLedger, is_valid_trash_id,
};

#[cfg(test)]
mod tests;
