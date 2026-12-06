//! Typed canvas annotations, anchors, patch validation, and agent-facing tree rendering.

mod anchors;
use anchors::clip;
pub use anchors::{
    AnnotationAnchor, InstancePathStep, RegionBounds, clean_anchor, describe_anchor,
};

use crate::project::groups::ProjectGroup;
use crate::project::lineage::LineageNode;
use crate::project::nodetypes::WorkerStatus;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

pub const MAX_TARGETS: usize = 20;
const TEXT_MAX: usize = 4000;
const ANCHOR_JSON_MAX: usize = 2000;

#[derive(Debug, Error)]
pub enum AnnotationError {
    #[error("invalid annotation anchor: {0}")]
    InvalidAnchor(String),
    #[error("invalid annotation target: {0}")]
    InvalidTarget(String),
    #[error("forbidden annotation operation: {0}")]
    Forbidden(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationTarget {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnnotationAnchor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationReply {
    pub text: String,
    pub at: String,
    pub actor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotation {
    pub id: String,
    pub targets: Vec<AnnotationTarget>,
    pub text: String,
    pub at: String,
    #[serde(default)]
    pub resolved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<AnnotationReply>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_status: Option<WorkerStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub escalated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

pub fn describe_target<F>(target: &AnnotationTarget, name_of: F) -> String
where
    F: Fn(&str) -> String,
{
    match &target.anchor {
        Some(anchor) => format!("{}{}", name_of(&target.id), describe_anchor(anchor)),
        None => name_of(&target.id),
    }
}

/// Validates and deduplicates annotation targets against an existence predicate.
pub fn clean_targets<F>(
    raw: Vec<AnnotationTarget>,
    exists: F,
) -> Result<Vec<AnnotationTarget>, AnnotationError>
where
    F: Fn(&str) -> bool,
{
    if raw.is_empty() {
        return Err(AnnotationError::InvalidTarget(
            "批注至少要指向一处".to_string(),
        ));
    }
    if raw.len() > MAX_TARGETS {
        return Err(AnnotationError::InvalidTarget(format!(
            "一条批注最多指向 {MAX_TARGETS} 处"
        )));
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut seen = HashSet::new();
    for target in raw {
        if target.id.is_empty() || !exists(&target.id) {
            return Err(AnnotationError::InvalidTarget(format!(
                "批注要挂在节点或组上：目标不存在（{}）",
                if target.id.is_empty() {
                    "缺 id"
                } else {
                    &target.id
                }
            )));
        }
        let anchor = match target.anchor {
            Some(a) => Some(clean_anchor(a)?),
            None => None,
        };
        let cleaned = AnnotationTarget {
            id: target.id,
            anchor,
        };
        let key = serde_json::to_string(&cleaned).unwrap_or_default();
        if seen.insert(key) {
            out.push(cleaned);
        }
    }
    Ok(out)
}

pub fn target_ids(annotation: &Annotation) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for t in &annotation.targets {
        if seen.insert(t.id.clone()) {
            out.push(t.id.clone());
        }
    }
    out
}

/// Removes targets matching `gone`, dropping annotations that have no remaining targets.
pub fn prune_annotations(annotations: &[Annotation], gone: &HashSet<String>) -> Vec<Annotation> {
    annotations
        .iter()
        .filter_map(|cm| {
            let targets: Vec<AnnotationTarget> = cm
                .targets
                .iter()
                .filter(|t| !gone.contains(&t.id))
                .cloned()
                .collect();
            if targets.is_empty() {
                None
            } else {
                let mut cloned = cm.clone();
                cloned.targets = targets;
                Some(cloned)
            }
        })
        .collect()
}

/// Retains only targets inside `keep` (used for scoped subagent views).
pub fn scope_annotations(annotations: &[Annotation], keep: &HashSet<String>) -> Vec<Annotation> {
    annotations
        .iter()
        .filter_map(|cm| {
            let targets: Vec<AnnotationTarget> = cm
                .targets
                .iter()
                .filter(|t| keep.contains(&t.id))
                .cloned()
                .collect();
            if targets.is_empty() {
                None
            } else {
                let mut cloned = cm.clone();
                cloned.targets = targets;
                Some(cloned)
            }
        })
        .collect()
}

/// Merges restored annotations into `current`, adding any missing targets onto matching IDs.
pub fn merge_annotations(current: &mut Vec<Annotation>, restored: &[Annotation]) {
    let mut by_id = HashMap::new();
    for (i, cm) in current.iter().enumerate() {
        by_id.entry(cm.id.clone()).or_insert(i);
    }
    let mut target_keys = HashMap::new();
    for cm in restored {
        if let Some(&i) = by_id.get(&cm.id) {
            let existing = &mut current[i];
            let keys: &mut HashSet<String> = target_keys.entry(i).or_insert_with(|| {
                existing
                    .targets
                    .iter()
                    .filter_map(|t| serde_json::to_string(t).ok())
                    .collect()
            });
            for t in &cm.targets {
                if let Ok(key) = serde_json::to_string(t) {
                    if keys.insert(key) {
                        existing.targets.push(t.clone());
                    }
                }
            }
        } else {
            by_id.insert(cm.id.clone(), current.len());
            current.push(cm.clone());
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewAnnotationSpec {
    pub targets: Vec<AnnotationTarget>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct ReplySpec {
    pub comment_id: String,
    pub text: String,
    pub kind: Option<String>,
}

static COMMENT_COUNTER: AtomicU64 = AtomicU64::new(1);

fn next_comment_id() -> String {
    let seq = COMMENT_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("c_{:08x}", seq)
}

/// Applies add/reply patches to annotations, enforcing human-only creation.
pub fn apply_annotation_patch<F>(
    annotations: &mut Vec<Annotation>,
    add_comments: &[NewAnnotationSpec],
    replies: &[ReplySpec],
    actor: &str,
    timestamp_iso: &str,
    exists: F,
) -> Result<Vec<String>, AnnotationError>
where
    F: Fn(&str) -> bool,
{
    if !add_comments.is_empty() && actor != "human" {
        return Err(AnnotationError::Forbidden(
            "批注只能由人建：agent 不能新建批注，用 reply 回复人的批注，做完后标记 resolved。"
                .to_string(),
        ));
    }

    let mut created = Vec::new();
    for spec in add_comments {
        let trimmed: String = spec.text.trim().chars().take(TEXT_MAX).collect();
        if trimmed.is_empty() {
            continue;
        }
        let targets = clean_targets(spec.targets.clone(), &exists)?;
        let id = next_comment_id();
        annotations.push(Annotation {
            id: id.clone(),
            targets,
            text: trimmed,
            at: timestamp_iso.to_string(),
            resolved: false,
            resolved_by: None,
            resolved_at: None,
            replies: Vec::new(),
            session_id: None,
            parent_session_id: None,
            worker_status: None,
            last_summary: None,
            escalated: None,
            last_error: None,
        });
        created.push(id);
    }

    let reply_actor = if actor == "human" { "human" } else { "agent" };
    let mut by_id = HashMap::new();
    for cm in annotations.iter_mut() {
        by_id.entry(cm.id.as_str()).or_insert(&mut cm.replies);
    }
    for r in replies {
        let trimmed: String = r.text.trim().chars().take(TEXT_MAX).collect();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(thread) = by_id.get_mut(r.comment_id.as_str()) {
            let kind = if r.kind.as_deref() == Some("reopen") && reply_actor == "human" {
                Some("reopen".to_string())
            } else {
                None
            };
            thread.push(AnnotationReply {
                text: trimmed,
                at: timestamp_iso.to_string(),
                actor: reply_actor.to_string(),
                kind,
            });
        }
    }

    Ok(created)
}

/// Strips client-spoofed session/worker fields and preserves authoritative host fields.
pub fn sanitize_put_annotation(
    incoming: &Annotation,
    existing: Option<&Annotation>,
    actor: &str,
    now_iso: &str,
) -> Annotation {
    let mut out = incoming.clone();
    out.session_id = None;
    out.parent_session_id = None;
    out.worker_status = None;
    out.last_summary = None;
    out.escalated = None;
    out.last_error = None;

    if let Some(prev) = existing {
        out.session_id = prev.session_id.clone();
        out.parent_session_id = prev.parent_session_id.clone();
        out.worker_status = prev.worker_status;
        out.last_summary = prev.last_summary.clone();
        out.escalated = prev.escalated;
        out.last_error = prev.last_error.clone();
        if prev.resolved && out.resolved {
            out.resolved_by = prev.resolved_by.clone();
            out.resolved_at = prev.resolved_at.clone();
        } else if !prev.resolved && out.resolved && actor == "human" {
            out.resolved_by = Some("human".to_string());
            if out
                .resolved_at
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            {
                out.resolved_at = Some(now_iso.to_string());
            }
        }
    } else if out.resolved && actor == "human" {
        out.resolved_by = Some("human".to_string());
        if out
            .resolved_at
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            out.resolved_at = Some(now_iso.to_string());
        }
    }
    out
}

/// Renders a hierarchical annotation tree grouped by `Group -> Node -> Place`.
pub fn render_comment_tree(
    annotations: &[Annotation],
    nodes: &[LineageNode],
    groups: &[ProjectGroup],
    open_only: bool,
) -> String {
    let node_by_id: HashMap<&str, &LineageNode> =
        nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let group_by_id: HashMap<&str, &ProjectGroup> =
        groups.iter().map(|g| (g.id.as_str(), g)).collect();
    let mut primary_group = HashMap::<&str, &ProjectGroup>::new();
    for group in groups {
        for member in &group.members {
            let best = primary_group.entry(member).or_insert(group);
            if group.updated_at > best.updated_at
                || (group.updated_at == best.updated_at && group.id < best.id)
            {
                *best = group;
            }
        }
    }

    let mut lines = Vec::new();
    let mut visible_count = 0usize;
    let mut place_count = 0usize;
    let mut grouped_entries: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for cm in annotations {
        if open_only && cm.resolved {
            continue;
        }
        let mut cm_has_place = false;
        for t in &cm.targets {
            let bucket = if let Some(g) = group_by_id.get(t.id.as_str()) {
                format!("组「{}」{}", g.label, g.id)
            } else if let Some(n) = node_by_id.get(t.id.as_str()) {
                if let Some(primary) = primary_group.get(n.id.as_str()) {
                    format!("组「{}」{}", primary.label, primary.id)
                } else {
                    "未分组".to_string()
                }
            } else {
                continue;
            };
            cm_has_place = true;
            place_count += 1;
            let anchor_desc = t
                .anchor
                .as_ref()
                .map(|a| format!(" · {}", describe_anchor(a)))
                .unwrap_or_default();
            let resolved_tag = if cm.resolved { " ［已解决］" } else { "" };
            let entry = format!(
                "  └─ {}「{}」({}){}{}",
                cm.id,
                clip(&cm.text, 120),
                t.id,
                anchor_desc,
                resolved_tag
            );
            grouped_entries.entry(bucket).or_default().push(entry);
        }
        if cm_has_place {
            visible_count += 1;
        }
    }

    if place_count == 0 {
        return String::new();
    }

    lines.push(if open_only {
        format!("批注树（未解决 {visible_count} 条 / {place_count} 处）")
    } else {
        format!("批注树（共 {visible_count} 条 / {place_count} 处）")
    });
    for (bucket, entries) in grouped_entries {
        lines.push(format!("├─ {bucket}"));
        lines.extend(entries);
    }
    lines.join("\n")
}
