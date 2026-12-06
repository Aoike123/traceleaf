//! Structured trace recorder with secret scrubbing via `os_core::RedactionDfa`
//! plus upstream read-scope traversal (`read_scope`).

use crate::project::groups::{CanvasReference, RefStatus};
use crate::project::lineage::{EdgeKind, LineageGraph, LineageNode, latest_in};
use crate::project::nodetypes::{
    NodeTypeDef, PRODUCT_TRACE, TRACE_KINDS, TraceKind, TraceSettings, resolve_type,
};
use os_core::RedactionDfa;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

/// Scrubs API keys (`sk-...`), Bearer tokens, and OAuth JSON tokens using `os_core::RedactionDfa`.
pub fn scrub_secrets(input: &str) -> String {
    let mut dfa = RedactionDfa::default();
    let mut out = dfa.push_chunk(input);
    out.push_str(&dfa.flush());
    out
}

/// Scrubs both explicit literal secrets and `os_core::RedactionDfa` token patterns.
pub fn scrub_secrets_with_literals(input: &str, literals: &[String]) -> String {
    let mut text = input.to_string();
    for secret in literals {
        if !secret.is_empty() && text.contains(secret.as_str()) {
            text = text.replace(secret.as_str(), "****");
        }
    }
    scrub_secrets(&text)
}

/// Recursively scrubs string values inside a `serde_json::Value`.
pub fn scrub_json_value(value: &serde_json::Value, literals: &[String]) -> serde_json::Value {
    match value {
        serde_json::Value::String(s) => {
            serde_json::Value::String(scrub_secrets_with_literals(s, literals))
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|v| scrub_json_value(v, literals))
                .collect(),
        ),
        serde_json::Value::Object(map) => {
            let mut next = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                next.insert(k.clone(), scrub_json_value(v, literals));
            }
            serde_json::Value::Object(next)
        }
        other => other.clone(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceEventKind {
    StepStart,
    StepProgress,
    StepDone,
    StepFailed,
    ToolCall,
    ToolResult,
    Note,
}

impl TraceEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StepStart => "step_start",
            Self::StepProgress => "step_progress",
            Self::StepDone => "step_done",
            Self::StepFailed => "step_failed",
            Self::ToolCall => "tool_call",
            Self::ToolResult => "tool_result",
            Self::Note => "note",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceEvent {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub step_id: String,
    pub kind: TraceEventKind,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, serde_json::Value>,
}

/// Structured step-event trace recorder that scrubs sensitive values before storing or formatting.
#[derive(Debug, Clone, Default)]
pub struct TraceRecorder {
    events: Vec<TraceEvent>,
    literals: Vec<String>,
    next_seq: u64,
}

impl TraceRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_literals(literals: Vec<String>) -> Self {
        Self {
            events: Vec::new(),
            literals: literals.into_iter().filter(|s| !s.is_empty()).collect(),
            next_seq: 0,
        }
    }

    pub fn add_secret_literal(&mut self, secret: impl Into<String>) {
        let s = secret.into();
        if !s.is_empty() && !self.literals.contains(&s) {
            self.literals.push(s);
        }
    }

    pub fn record(
        &mut self,
        kind: TraceEventKind,
        step_id: &str,
        message: &str,
        detail: Option<&str>,
    ) -> TraceEvent {
        self.record_with_metadata(kind, step_id, message, detail, BTreeMap::new())
    }

    pub fn record_with_metadata(
        &mut self,
        kind: TraceEventKind,
        step_id: &str,
        message: &str,
        detail: Option<&str>,
        metadata: BTreeMap<String, serde_json::Value>,
    ) -> TraceEvent {
        self.next_seq += 1;
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let scrubbed_meta = metadata
            .into_iter()
            .map(|(k, v)| (k, scrub_json_value(&v, &self.literals)))
            .collect();
        let event = TraceEvent {
            seq: self.next_seq,
            timestamp_ms,
            step_id: scrub_secrets_with_literals(step_id.trim(), &self.literals),
            kind,
            message: scrub_secrets_with_literals(message.trim(), &self.literals),
            detail: detail
                .map(|d| scrub_secrets_with_literals(d.trim(), &self.literals))
                .filter(|d| !d.is_empty()),
            metadata: scrubbed_meta,
        };
        self.events.push(event.clone());
        event
    }

    pub fn events(&self) -> &[TraceEvent] {
        &self.events
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    pub fn format_event(event: &TraceEvent) -> String {
        let mut line = format!(
            "[#{:04} {}] ({}) {}",
            event.seq,
            event.kind.as_str(),
            if event.step_id.is_empty() {
                "-"
            } else {
                &event.step_id
            },
            event.message
        );
        if let Some(detail) = &event.detail {
            line.push_str(" | ");
            line.push_str(detail);
        }
        line
    }

    pub fn format_text(&self) -> String {
        self.events
            .iter()
            .map(Self::format_event)
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn to_jsonl(&self) -> Result<String, serde_json::Error> {
        let mut lines = Vec::with_capacity(self.events.len());
        for ev in &self.events {
            lines.push(serde_json::to_string(ev)?);
        }
        Ok(lines.join("\n"))
    }
}

// ── Read-scope upstream traversal (`shared/trace.ts`) ──

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceScopeItem {
    pub node: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub hop: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<EdgeKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceScopeSkip {
    pub node: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceScopeResult {
    pub start: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<TraceSettings>,
    pub items: Vec<TraceScopeItem>,
    pub files: Vec<String>,
    pub edges: Vec<String>,
    pub skipped: Vec<TraceScopeSkip>,
}

pub fn trace_rule_of(types: &[NodeTypeDef], node: Option<&LineageNode>) -> TraceSettings {
    if node.is_some_and(|n| n.role.as_deref() == Some("product")) {
        return PRODUCT_TRACE;
    }
    let asset = node.map(|n| n.asset.as_str()).unwrap_or("");
    resolve_type(types, asset, None).trace
}

/// Computes the upstream read scope starting at `start_id` according to node type trace rules.
pub fn read_scope(
    graph: &LineageGraph,
    refs: &[CanvasReference],
    types: &[NodeTypeDef],
    start_id: &str,
) -> TraceScopeResult {
    let Some(start) = graph.nodes.get(start_id) else {
        return TraceScopeResult {
            start: start_id.to_string(),
            rule: None,
            items: Vec::new(),
            files: Vec::new(),
            edges: Vec::new(),
            skipped: Vec::new(),
        };
    };

    let rule = trace_rule_of(types, Some(start));
    let ref_map: HashMap<&str, RefStatus> =
        refs.iter().map(|r| (r.node.as_str(), r.status)).collect();
    let is_excluded = |id: &str| ref_map.get(id).copied() == Some(RefStatus::Excluded);

    let mut items: Vec<TraceScopeItem> = Vec::new();
    let mut item_ids: HashSet<String> = HashSet::new();
    let incoming = graph.adjacency(true);
    let supersessions = graph.supersessions();
    let mut used_edges = HashSet::new();
    let mut edges = Vec::new();
    let mut skipped: Vec<TraceScopeSkip> = Vec::new();
    let mut skipped_ids: HashSet<String> = HashSet::new();

    item_ids.insert(start.id.clone());
    items.push(TraceScopeItem {
        node: start.id.clone(),
        asset: (!start.asset.is_empty()).then(|| start.asset.clone()),
        label: start.label.clone(),
        prompt: start.prompt.clone(),
        hop: 0,
        kind: None,
        edge: None,
        from: None,
        why: "任务节点".to_string(),
    });

    for kind in TRACE_KINDS {
        let edge_kind = match kind {
            TraceKind::Derive => EdgeKind::Derive,
            TraceKind::Reference => EdgeKind::Reference,
            TraceKind::Depend => EdgeKind::Depend,
        };
        let depth = rule.depth_for(kind) as usize;
        if depth == 0 {
            continue;
        }
        let mut frontier = vec![start.id.clone()];
        let mut seen: HashSet<String> = frontier.iter().cloned().collect();

        for hop in 1..=depth {
            if frontier.is_empty() {
                break;
            }
            let mut next_frontier = Vec::new();
            for cur in &frontier {
                for edge in incoming.get(cur.as_str()).into_iter().flatten() {
                    if edge.kind != edge_kind {
                        continue;
                    }
                    let latest = latest_in(&supersessions, &edge.from);
                    let target_id = if graph.nodes.contains_key(latest) {
                        latest.to_owned()
                    } else {
                        edge.from.clone()
                    };
                    let Some(target_node) = graph.nodes.get(&target_id) else {
                        continue;
                    };
                    if is_excluded(&target_id) {
                        if skipped_ids.insert(target_id.clone()) {
                            skipped.push(TraceScopeSkip {
                                node: target_id,
                                why: "已排除的参考".to_string(),
                            });
                        }
                        continue;
                    }
                    if !edge.id.is_empty() && used_edges.insert(&edge.id) {
                        edges.push(edge.id.clone());
                    }
                    if item_ids.insert(target_id.clone()) {
                        let why = if target_id != edge.from {
                            format!("{} · 第 {hop} 层（已取替代链最新版）", edge_kind.label_zh())
                        } else {
                            format!("{} · 第 {hop} 层", edge_kind.label_zh())
                        };
                        items.push(TraceScopeItem {
                            node: target_id.clone(),
                            asset: (!target_node.asset.is_empty())
                                .then(|| target_node.asset.clone()),
                            label: target_node.label.clone(),
                            prompt: target_node.prompt.clone(),
                            hop,
                            kind: Some(edge_kind),
                            edge: (!edge.id.is_empty()).then(|| edge.id.clone()),
                            from: Some(cur.clone()),
                            why,
                        });
                    }
                    if !seen.insert(target_id.clone()) {
                        continue;
                    }
                    let stop_here = target_id != start.id
                        && trace_rule_of(types, Some(target_node)).stop
                        && target_node.role.as_deref() != Some("product");
                    if !stop_here {
                        next_frontier.push(target_id);
                    }
                }
            }
            frontier = next_frontier;
        }
    }

    if start.role.as_deref() == Some("product") {
        for edge in incoming.get(start.id.as_str()).into_iter().flatten() {
            if edge.kind == EdgeKind::Supersede {
                continue;
            }
            if ref_map.get(edge.from.as_str()).copied() != Some(RefStatus::Confirmed) {
                continue;
            }
            let Some(ref_node) = graph.nodes.get(&edge.from) else {
                continue;
            };
            if !edge.id.is_empty() && used_edges.insert(&edge.id) {
                edges.push(edge.id.clone());
            }
            if item_ids.insert(ref_node.id.clone()) {
                items.push(TraceScopeItem {
                    node: ref_node.id.clone(),
                    asset: (!ref_node.asset.is_empty()).then(|| ref_node.asset.clone()),
                    label: ref_node.label.clone(),
                    prompt: ref_node.prompt.clone(),
                    hop: 1,
                    kind: Some(edge.kind),
                    edge: (!edge.id.is_empty()).then(|| edge.id.clone()),
                    from: Some(start.id.clone()),
                    why: match edge.kind {
                        EdgeKind::Reference => "参考引用".to_string(),
                        EdgeKind::Derive => "来源派生".to_string(),
                        EdgeKind::Depend => "上游依赖".to_string(),
                        EdgeKind::Supersede => "替代".to_string(),
                    },
                });
            }
        }
    }

    let mut file_seen = HashSet::new();
    let mut files = Vec::new();
    for item in &items {
        if let Some(asset) = &item.asset {
            if file_seen.insert(asset.clone()) {
                files.push(asset.clone());
            }
        }
    }

    TraceScopeResult {
        start: start.id.clone(),
        rule: Some(rule),
        items,
        files,
        edges,
        skipped,
    }
}
