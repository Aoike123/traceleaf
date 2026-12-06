//! Canvas node grouping helpers, group state machine, and reference extraction (`extract_refs`).

use crate::project::lineage::{EdgeKind, EdgeProvenance, LineageEdge, LineageNode};
use crate::project::nodetypes::{NodeTypeDef, resolve_type};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GroupError {
    #[error("invalid group transition from `{from:?}` to `{to:?}`")]
    InvalidTransition { from: GroupState, to: GroupState },
    #[error("group `{0}` not found")]
    NotFound(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupState {
    Idle,
    Queued,
    Running,
    Paused,
    Review,
    Passed,
    Returned,
}

impl GroupState {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Idle => "空闲",
            Self::Queued => "待调度",
            Self::Running => "进行中",
            Self::Paused => "已暂停",
            Self::Review => "待验收",
            Self::Passed => "已通过",
            Self::Returned => "已退回",
        }
    }

    pub fn can_move_to(self, next: Self) -> bool {
        can_move_group_state(self, next)
    }
}

/// Validates group state machine transitions (`shared/groups.ts`).
pub fn can_move_group_state(from: GroupState, to: GroupState) -> bool {
    match from {
        GroupState::Idle => matches!(to, GroupState::Queued),
        GroupState::Queued => matches!(to, GroupState::Idle | GroupState::Running),
        GroupState::Running => matches!(
            to,
            GroupState::Paused | GroupState::Review | GroupState::Queued
        ),
        GroupState::Paused => matches!(
            to,
            GroupState::Queued | GroupState::Running | GroupState::Idle
        ),
        GroupState::Review => matches!(to, GroupState::Passed | GroupState::Returned),
        GroupState::Passed => matches!(to, GroupState::Queued | GroupState::Idle),
        GroupState::Returned => matches!(
            to,
            GroupState::Queued | GroupState::Running | GroupState::Idle
        ),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupCriterion {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupThreadEntry {
    pub at: u64,
    pub actor: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupReviewItem {
    pub criterion: String,
    pub ok: bool,
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewVerdict {
    Pass,
    Return,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupReview {
    pub verdict: ReviewVerdict,
    pub items: Vec<GroupReviewItem>,
    pub reason: String,
    pub actor: String,
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupLockView {
    pub owner: String,
    pub run: String,
    pub since: u64,
    pub until: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectGroup {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub members: Vec<String>,
    pub state: GroupState,
    pub actor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub criteria: Vec<GroupCriterion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<GroupReview>,
    #[serde(default)]
    pub thread: Vec<GroupThreadEntry>,
    #[serde(default)]
    pub round: u32,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub migrated_from: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock: Option<GroupLockView>,
}

impl ProjectGroup {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        members: Vec<String>,
        actor: impl Into<String>,
        now: u64,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            members: dedup_strings(members),
            state: GroupState::Idle,
            actor: actor.into(),
            reason: None,
            criteria: Vec::new(),
            review: None,
            thread: Vec::new(),
            round: 0,
            created_at: now,
            updated_at: now,
            folder: None,
            migrated_from: None,
            lock: None,
        }
    }

    pub fn transition(
        &mut self,
        to: GroupState,
        actor: impl Into<String>,
        reason: Option<String>,
        now: u64,
    ) -> Result<(), GroupError> {
        if !can_move_group_state(self.state, to) {
            return Err(GroupError::InvalidTransition {
                from: self.state,
                to,
            });
        }
        self.state = to;
        self.actor = actor.into();
        self.reason = reason;
        self.updated_at = now;
        if to == GroupState::Queued {
            self.round = self.round.saturating_add(1);
        }
        Ok(())
    }

    pub fn add_member(&mut self, node_id: impl Into<String>, now: u64) -> bool {
        let id = node_id.into();
        if id.is_empty() || self.members.contains(&id) {
            return false;
        }
        self.members.push(id);
        self.updated_at = now;
        true
    }

    pub fn remove_member(&mut self, node_id: &str, now: u64) -> bool {
        let before = self.members.len();
        self.members.retain(|m| m != node_id);
        if self.members.len() != before {
            self.updated_at = now;
            true
        } else {
            false
        }
    }
}

fn dedup_strings(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if !item.is_empty() && seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

/// Removes member node IDs that are no longer present in `valid_node_ids`.
pub fn prune_missing_group_members(
    groups: &mut [ProjectGroup],
    valid_node_ids: &HashSet<String>,
) -> usize {
    let mut pruned = 0;
    for group in groups {
        let before = group.members.len();
        group.members.retain(|id| valid_node_ids.contains(id));
        pruned += before.saturating_sub(group.members.len());
    }
    pruned
}

/// Returns all groups containing `node_id`, ordered by most recently updated first.
pub fn groups_for_node<'a>(groups: &'a [ProjectGroup], node_id: &str) -> Vec<&'a ProjectGroup> {
    let mut matched: Vec<&ProjectGroup> = groups
        .iter()
        .filter(|g| g.members.iter().any(|m| m == node_id))
        .collect();
    matched.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    matched
}

/// Expands a mix of node IDs and group IDs into deduplicated member node IDs.
pub fn expand_group_targets(
    groups: &[ProjectGroup],
    target_ids: &[String],
    valid_node_ids: &HashSet<String>,
) -> Vec<String> {
    let group_map: HashMap<&str, &ProjectGroup> =
        groups.iter().map(|g| (g.id.as_str(), g)).collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut expanded = HashSet::new();
    for id in target_ids {
        if let Some(group) = group_map.get(id.as_str()) {
            if !expanded.insert(id) {
                continue;
            }
            for member in &group.members {
                if valid_node_ids.contains(member) && seen.insert(member.clone()) {
                    out.push(member.clone());
                }
            }
        } else if valid_node_ids.contains(id) && seen.insert(id.clone()) {
            out.push(id.clone());
        }
    }
    out
}

// ── Reference extraction & classification (`shared/refs.ts`) ──

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefStatus {
    Candidate,
    Confirmed,
    Excluded,
}

impl RefStatus {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Candidate => "候选",
            Self::Confirmed => "已确认",
            Self::Excluded => "已排除",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefCategory {
    Picture,
    Sound,
    Text,
    Other,
}

impl RefCategory {
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Picture => "画面",
            Self::Sound => "声音",
            Self::Text => "文稿",
            Self::Other => "其它",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasReference {
    pub node: String,
    pub status: RefStatus,
    pub category: RefCategory,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub category_uncertain: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<String>,
}

/// Maps an asset path and registered node types into a `RefCategory`.
pub fn category_of(types: &[NodeTypeDef], asset: &str) -> RefCategory {
    let type_def = resolve_type(types, asset, None);
    match type_def.media.as_deref() {
        Some("audio") => return RefCategory::Sound,
        Some("video" | "image") => return RefCategory::Picture,
        _ => {}
    }
    if asset.trim().to_ascii_lowercase().ends_with(".voice.json") {
        return RefCategory::Sound;
    }
    match type_def.view.as_str() {
        "video" | "image" | "html" | "script" => RefCategory::Picture,
        "audio" => RefCategory::Sound,
        "markdown" | "text" | "table" => RefCategory::Text,
        _ => RefCategory::Other,
    }
}

/// Extracts and reconciles reference entries from canvas nodes (with `role == "reference"`),
/// `EdgeKind::Reference` edges, and existing reference records.
pub fn extract_refs(
    nodes: &[LineageNode],
    edges: &[LineageEdge],
    existing_refs: &[CanvasReference],
    types: &[NodeTypeDef],
) -> Vec<CanvasReference> {
    let node_map: HashMap<&str, &LineageNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let existing_map: HashMap<&str, &CanvasReference> =
        existing_refs.iter().map(|r| (r.node.as_str(), r)).collect();

    let mut evidence_by_node: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut provenance_by_node: HashMap<&str, String> = HashMap::new();
    for edge in edges {
        if edge.kind == EdgeKind::Reference && node_map.contains_key(edge.from.as_str()) {
            if !edge.id.is_empty() {
                evidence_by_node
                    .entry(edge.from.as_str())
                    .or_default()
                    .push(&edge.id);
            } else {
                evidence_by_node.entry(edge.from.as_str()).or_default();
            }
            if edge.provenance == Some(EdgeProvenance::RefApply) {
                provenance_by_node
                    .entry(edge.from.as_str())
                    .or_insert_with(|| "ref-apply".to_string());
            }
        }
    }

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for node in nodes {
        let node_id = node.id.as_str();
        let existing = existing_map.get(node_id).copied();
        let evidence = evidence_by_node.get(node_id);
        if existing.is_none()
            && node.role.as_deref() != Some("reference")
            && (node.role.as_deref() == Some("product") || evidence.is_none())
        {
            continue;
        }
        if !seen.insert(node_id) {
            continue;
        }
        let category = existing
            .map(|e| e.category)
            .unwrap_or_else(|| category_of(types, &node.asset));
        let status = existing.map(|e| e.status).unwrap_or(RefStatus::Candidate);

        let mut evidence_ids = HashSet::new();
        let evidence = existing
            .into_iter()
            .flat_map(|e| e.evidence.iter().map(String::as_str))
            .chain(evidence.into_iter().flatten().copied())
            .filter(|id| evidence_ids.insert(*id))
            .map(str::to_owned)
            .collect();

        let provenance = existing
            .and_then(|e| e.provenance.clone())
            .or_else(|| provenance_by_node.get(node_id).cloned())
            .or_else(|| Some("manual".to_string()));

        out.push(CanvasReference {
            node: node_id.to_string(),
            status,
            category,
            purpose: existing.and_then(|e| e.purpose.clone()),
            evidence,
            category_uncertain: existing.is_some_and(|e| e.category_uncertain)
                || category == RefCategory::Other,
            provenance,
        });
    }
    out
}
