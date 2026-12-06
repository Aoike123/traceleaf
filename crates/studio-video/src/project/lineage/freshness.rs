//! Propagate stale inputs along lineage edges and compare export snapshots.

use super::{EdgeKind, LineageGraph, LineageNode};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

/// Extracts node IDs whose content-bearing fields (`label`, `text`, `asset`,
/// `prompt`, `role`, `productKind`) changed between `before` and `after`.
pub fn extract_edited_node_ids(
    before: &[LineageNode],
    after_patches: &[serde_json::Value],
) -> Vec<String> {
    let before_map: HashMap<&str, serde_json::Value> = before
        .iter()
        .filter_map(|n| serde_json::to_value(n).ok().map(|v| (n.id.as_str(), v)))
        .collect();
    const CONTENT_FIELDS: [&str; 6] = ["label", "text", "asset", "prompt", "role", "productKind"];
    let mut edited = Vec::new();
    let mut seen = HashSet::new();

    for patch in after_patches {
        let Some(obj) = patch.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(prev) = before_map.get(id).and_then(|v| v.as_object()) else {
            continue;
        };
        let touched = CONTENT_FIELDS.iter().any(|&field| {
            let Some(next_val) = obj.get(field) else {
                return false;
            };
            if next_val.is_null() && !prev.contains_key(field) {
                return false;
            }
            prev.get(field) != Some(next_val)
        });
        if touched && seen.insert(id) {
            edited.push(id.to_string());
        }
    }
    edited
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaleRippleEntry {
    pub node_id: String,
    pub via: EdgeKind,
    pub depth: usize,
    pub triggered_by: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaleRippleResult {
    pub source_triggers: Vec<String>,
    pub stale_nodes: Vec<StaleRippleEntry>,
    pub affected_edges: Vec<String>,
}

/// Propagates stale invalidation downstream from `edited_node_ids` along
/// `derive`, `reference`, and `depend` edges (cycle-safe BFS).
pub fn compute_stale_ripple(graph: &LineageGraph, edited_node_ids: &[String]) -> StaleRippleResult {
    let mut triggers = Vec::new();
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();

    for id in edited_node_ids {
        let trimmed = id.trim();
        if trimmed.is_empty() || !graph.nodes.contains_key(trimmed) {
            continue;
        }
        if visited.insert(trimmed.to_string()) {
            triggers.push(trimmed.to_string());
            queue.push_back((trimmed.to_string(), trimmed.to_string(), 0usize));
        }
    }

    let mut stale_nodes = Vec::new();
    let mut affected_edges = Vec::new();
    let mut seen_edges = HashSet::new();
    let adj = graph.adjacency(false);

    while let Some((cur, root_trigger, depth)) = queue.pop_front() {
        for edge in adj.get(cur.as_str()).into_iter().flatten() {
            if !edge.kind.is_lineage() || edge.to.is_empty() {
                continue;
            }
            if !edge.id.is_empty() && seen_edges.insert(&edge.id) {
                affected_edges.push(edge.id.clone());
            }
            if visited.insert(edge.to.clone()) {
                let next_depth = depth + 1;
                stale_nodes.push(StaleRippleEntry {
                    node_id: edge.to.clone(),
                    via: edge.kind,
                    depth: next_depth,
                    triggered_by: root_trigger.clone(),
                });
                queue.push_back((edge.to.clone(), root_trigger.clone(), next_depth));
            }
        }
    }

    StaleRippleResult {
        source_triggers: triggers,
        stale_nodes,
        affected_edges,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFreshnessStatus {
    Fresh,
    Stale,
    SourceMissing,
    ProductMissing,
    ProductModifiedExternally,
    Unrecorded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportFreshness {
    pub status: ExportFreshnessStatus,
    pub label: String,
    pub product_modified_externally: bool,
    pub doc_changed: bool,
    pub code_changed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ExportHashSnapshot {
    pub recorded_doc_hash: Option<String>,
    pub recorded_code_hash: Option<String>,
    pub current_doc_hash: Option<String>,
    pub current_code_hash: Option<String>,
    pub source_exists: Option<bool>,
    pub product_exists: Option<bool>,
    pub product_modified_externally: bool,
}

pub fn compute_export_freshness(snap: &ExportHashSnapshot) -> ExportFreshness {
    if snap.product_exists == Some(false) {
        return ExportFreshness {
            status: ExportFreshnessStatus::ProductMissing,
            label: "产物缺失".to_string(),
            product_modified_externally: false,
            doc_changed: false,
            code_changed: false,
        };
    }
    if snap.product_modified_externally {
        return ExportFreshness {
            status: ExportFreshnessStatus::ProductModifiedExternally,
            label: "产物已被外部修改".to_string(),
            product_modified_externally: true,
            doc_changed: false,
            code_changed: false,
        };
    }
    if snap.source_exists == Some(false) {
        return ExportFreshness {
            status: ExportFreshnessStatus::SourceMissing,
            label: "源缺失".to_string(),
            product_modified_externally: false,
            doc_changed: false,
            code_changed: false,
        };
    }
    let has_recorded = snap
        .recorded_doc_hash
        .as_deref()
        .is_some_and(|s| !s.is_empty())
        || snap
            .recorded_code_hash
            .as_deref()
            .is_some_and(|s| !s.is_empty());
    let has_current = snap.current_doc_hash.is_some() || snap.current_code_hash.is_some();
    if !has_recorded || !has_current {
        return ExportFreshness {
            status: ExportFreshnessStatus::Unrecorded,
            label: "版本未记录".to_string(),
            product_modified_externally: false,
            doc_changed: false,
            code_changed: false,
        };
    }
    let doc_changed = match (&snap.recorded_doc_hash, &snap.current_doc_hash) {
        (Some(rec), Some(cur)) if !rec.is_empty() => rec != cur,
        _ => false,
    };
    let code_changed = match (&snap.recorded_code_hash, &snap.current_code_hash) {
        (Some(rec), Some(cur)) if !rec.is_empty() => rec != cur,
        _ => false,
    };
    if doc_changed || code_changed {
        return ExportFreshness {
            status: ExportFreshnessStatus::Stale,
            label: "源已修改".to_string(),
            product_modified_externally: false,
            doc_changed,
            code_changed,
        };
    }
    let missing_expected_doc = snap
        .recorded_doc_hash
        .as_deref()
        .is_some_and(|s| !s.is_empty())
        && snap.current_doc_hash.is_none();
    let missing_expected_code = snap
        .recorded_code_hash
        .as_deref()
        .is_some_and(|s| !s.is_empty())
        && snap.current_code_hash.is_none();
    if missing_expected_doc || missing_expected_code {
        return ExportFreshness {
            status: ExportFreshnessStatus::Unrecorded,
            label: "版本未记录".to_string(),
            product_modified_externally: false,
            doc_changed: false,
            code_changed: false,
        };
    }
    ExportFreshness {
        status: ExportFreshnessStatus::Fresh,
        label: "与源一致".to_string(),
        product_modified_externally: false,
        doc_changed: false,
        code_changed: false,
    }
}
