//! Asset/node lineage DAG, cycle detection, stale-ripple propagation, export freshness, and issue summaries.

mod freshness;
pub use freshness::{
    ExportFreshness, ExportFreshnessStatus, ExportHashSnapshot, StaleRippleEntry,
    StaleRippleResult, compute_export_freshness, compute_stale_ripple, extract_edited_node_ids,
};

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use thiserror::Error;

pub const LINEAGE_DEPTH: usize = 4;
pub const MAX_ISSUES: usize = 60;
pub const MAX_ISSUE_REASON_CHARS: usize = 300;
const SUPERSEDE_MAX_STEPS: usize = 32;

#[derive(Debug, Error)]
pub enum LineageError {
    #[error("missing node `{0}` referenced by edge")]
    MissingNode(String),
    #[error("edge `{from}` -> `{to}` would introduce a cycle")]
    CycleDetected { from: String, to: String },
    #[error("edge `{0}` is protected and cannot be removed by `{1}`")]
    ProtectedEdge(String, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeKind {
    Supersede,
    Derive,
    Reference,
    Depend,
}

impl EdgeKind {
    pub fn is_lineage(self) -> bool {
        matches!(self, Self::Derive | Self::Reference | Self::Depend)
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Supersede => "替代",
            Self::Derive => "派生",
            Self::Reference => "引用",
            Self::Depend => "依赖",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EdgeProvenance {
    Export,
    Generate,
    RefApply,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineageNode {
    pub id: String,
    #[serde(default)]
    pub asset: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub w: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default)]
    pub broken: bool,
}

impl LineageNode {
    pub fn new(id: impl Into<String>, asset: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            asset: asset.into(),
            label: None,
            x: 0.0,
            y: 0.0,
            w: None,
            h: None,
            role: None,
            product_kind: None,
            prompt: None,
            broken: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineageEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<EdgeProvenance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageHop {
    pub node: String,
    pub via: EdgeKind,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineageView {
    pub upstream: Vec<LineageHop>,
    pub downstream: Vec<LineageHop>,
    pub latest: String,
}

/// Directed lineage graph over canvas nodes and edges.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LineageGraph {
    pub nodes: HashMap<String, LineageNode>,
    pub edges: Vec<LineageEdge>,
}

impl LineageGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_nodes_and_edges(
        nodes: impl IntoIterator<Item = LineageNode>,
        edges: impl IntoIterator<Item = LineageEdge>,
    ) -> Self {
        let mut graph = Self::new();
        for node in nodes {
            graph.nodes.insert(node.id.clone(), node);
        }
        graph.edges = edges.into_iter().collect();
        graph
    }

    pub fn add_node(&mut self, node: LineageNode) {
        self.nodes.insert(node.id.clone(), node);
    }

    /// Inserts an edge after verifying endpoints exist and no cycle is created.
    pub fn add_edge(&mut self, edge: LineageEdge) -> Result<(), LineageError> {
        if !self.nodes.contains_key(&edge.from) {
            return Err(LineageError::MissingNode(edge.from));
        }
        if !self.nodes.contains_key(&edge.to) {
            return Err(LineageError::MissingNode(edge.to));
        }
        if self.would_create_cycle(&edge.from, &edge.to) {
            return Err(LineageError::CycleDetected {
                from: edge.from,
                to: edge.to,
            });
        }
        self.edges.push(edge);
        Ok(())
    }

    pub fn has_path(&self, from_id: &str, to_id: &str) -> bool {
        if from_id.is_empty() || to_id.is_empty() {
            return false;
        }
        if from_id == to_id {
            return true;
        }
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for e in &self.edges {
            if !e.from.is_empty() && !e.to.is_empty() {
                adj.entry(e.from.as_str()).or_default().push(e.to.as_str());
            }
        }
        let mut seen = HashSet::new();
        seen.insert(from_id);
        let mut q = VecDeque::new();
        q.push_back(from_id);
        while let Some(cur) = q.pop_front() {
            if let Some(nexts) = adj.get(cur) {
                for &next in nexts {
                    if next == to_id {
                        return true;
                    }
                    if seen.insert(next) {
                        q.push_back(next);
                    }
                }
            }
        }
        false
    }

    /// Shortest directed path between `from_id` and `to_id`, inclusive.
    pub fn path_between(&self, from_id: &str, to_id: &str) -> Option<Vec<String>> {
        if from_id.is_empty() || to_id.is_empty() {
            return None;
        }
        if from_id == to_id {
            return Some(vec![from_id.to_string()]);
        }
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for e in &self.edges {
            adj.entry(e.from.as_str()).or_default().push(e.to.as_str());
        }
        let mut prev: HashMap<&str, Option<&str>> = HashMap::new();
        prev.insert(from_id, None);
        let mut q = VecDeque::new();
        q.push_back(from_id);
        while let Some(cur) = q.pop_front() {
            if cur == to_id {
                let mut path = Vec::new();
                let mut cursor = Some(to_id);
                while let Some(node) = cursor {
                    path.push(node.to_string());
                    cursor = prev.get(node).copied().flatten();
                }
                path.reverse();
                return Some(path);
            }
            if let Some(nexts) = adj.get(cur) {
                for &next in nexts {
                    if !prev.contains_key(next) {
                        prev.insert(next, Some(cur));
                        q.push_back(next);
                    }
                }
            }
        }
        None
    }

    pub fn would_create_cycle(&self, from_id: &str, to_id: &str) -> bool {
        from_id == to_id || self.has_path(to_id, from_id)
    }

    /// Index once per traversal. Vectors preserve the canvas edge order at each node.
    pub(super) fn adjacency(&self, incoming: bool) -> HashMap<&str, Vec<&LineageEdge>> {
        let mut by_node = HashMap::<&str, Vec<_>>::new();
        for edge in &self.edges {
            let key = if incoming { &edge.to } else { &edge.from };
            by_node.entry(key).or_default().push(edge);
        }
        by_node
    }

    pub(super) fn supersessions(&self) -> HashMap<&str, &str> {
        let mut next = HashMap::new();
        for e in &self.edges {
            if e.kind == EdgeKind::Supersede {
                next.entry(e.from.as_str()).or_insert(e.to.as_str());
            }
        }
        next
    }

    /// Detects any directed cycles in the graph, returning node ID cycles.
    pub fn detect_cycles(&self) -> Vec<Vec<String>> {
        let adj = self.adjacency(false);
        let mut visited = HashSet::new();
        let mut active = HashMap::<&str, usize>::new();
        let mut cycles = Vec::new();
        for root in self.edges.iter().map(|e| e.from.as_str()) {
            if !visited.insert(root) {
                continue;
            }
            let mut stack = vec![(root, 0)];
            active.insert(root, 0);
            while let Some((node, index)) = stack.last_mut() {
                let Some(edge) = adj.get(*node).and_then(|edges| edges.get(*index)) else {
                    active.remove(*node);
                    stack.pop();
                    continue;
                };
                *index += 1;
                let next = edge.to.as_str();
                if let Some(&start) = active.get(next) {
                    let mut cycle: Vec<_> = stack[start..]
                        .iter()
                        .map(|(id, _)| id.to_string())
                        .collect();
                    cycle.push(next.to_string());
                    cycles.push(cycle);
                } else if visited.insert(next) {
                    active.insert(next, stack.len());
                    stack.push((next, 0));
                }
            }
        }
        cycles
    }

    /// Follows `supersede` edges forward to the latest node ID (bounded against cycles).
    pub fn latest_of(&self, node_id: &str) -> String {
        latest_in(&self.supersessions(), node_id).to_owned()
    }

    /// Walks upstream (`derive`, `reference`, `depend`) up to `max_depth` hops.
    pub fn upstream(&self, node_id: &str, max_depth: usize) -> Vec<LineageHop> {
        self.walk_lineage(node_id, max_depth, true)
    }

    /// Walks downstream (`derive`, `reference`, `depend`) up to `max_depth` hops.
    pub fn downstream(&self, node_id: &str, max_depth: usize) -> Vec<LineageHop> {
        self.walk_lineage(node_id, max_depth, false)
    }

    fn walk_lineage(&self, node_id: &str, max_depth: usize, upstream: bool) -> Vec<LineageHop> {
        let id = node_id.trim();
        if id.is_empty() || max_depth == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        let adj = self.adjacency(upstream);
        let mut seen = HashSet::from([id]);
        let mut frontier = vec![id];

        for depth in 1..=max_depth {
            if frontier.is_empty() {
                break;
            }
            let mut next_frontier = Vec::new();
            for cur in frontier {
                for e in adj.get(cur).into_iter().flatten() {
                    if !e.kind.is_lineage() || e.from.is_empty() || e.to.is_empty() {
                        continue;
                    }
                    let other = if upstream {
                        e.from.as_str()
                    } else {
                        e.to.as_str()
                    };
                    if !seen.insert(other) {
                        continue;
                    }
                    out.push(LineageHop {
                        node: other.to_string(),
                        via: e.kind,
                        depth,
                    });
                    next_frontier.push(other);
                }
            }
            frontier = next_frontier;
        }
        out
    }

    /// Computes upstream, downstream, and supersede latest for `node_id`.
    pub fn lineage_of(&self, node_id: &str) -> LineageView {
        LineageView {
            upstream: self.upstream(node_id, LINEAGE_DEPTH),
            downstream: self.downstream(node_id, LINEAGE_DEPTH),
            latest: self.latest_of(node_id),
        }
    }
}

pub(super) fn latest_in<'a>(next: &HashMap<&str, &'a str>, node: &'a str) -> &'a str {
    let mut current = node.trim();
    let mut seen = HashSet::from([current]);
    for _ in 0..SUPERSEDE_MAX_STEPS {
        let Some(&successor) = next.get(current) else {
            break;
        };
        if current.is_empty() || !seen.insert(successor) {
            break;
        }
        current = successor;
    }
    current
}

pub fn protected_edge_reason(edge: &LineageEdge, actor: &str) -> Option<&'static str> {
    if actor != "agent" && actor != "subagent" {
        return None;
    }
    match edge.provenance {
        Some(EdgeProvenance::Export | EdgeProvenance::Generate) => Some(
            "该连线记录了系统渲染/生成衍生事实，不能由助手解除；如需整理画布，可调整排版或移除过期的成片节点。",
        ),
        Some(EdgeProvenance::RefApply) => Some(
            "该连线记录了参考模板导入引用事实，不能由助手解除；如未采用该参考，请通过 references 将其状态改为 excluded（保留溯源证据）。",
        ),
        _ => None,
    }
}

pub fn is_protected_edge(edge: &LineageEdge, actor: &str) -> bool {
    protected_edge_reason(edge, actor).is_some()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIssue {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub reason: String,
    pub at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueSummary {
    pub issues: Vec<ProjectIssue>,
    pub total: usize,
    pub dismissed: usize,
}

fn clean_issue_reason(raw: &str) -> String {
    let first = raw
        .lines()
        .map(str::trim)
        .find(|line| {
            !line.is_empty()
                && !line.starts_with("at ")
                && !line.starts_with("诊断:")
                && !line.starts_with("诊断：")
        })
        .unwrap_or("");
    let stripped = first
        .trim_start_matches(|c: char| c.is_whitespace())
        .strip_prefix("Error:")
        .or_else(|| first.strip_prefix("错误："))
        .or_else(|| first.strip_prefix("错误:"))
        .unwrap_or(first)
        .trim();
    let count = stripped.chars().count();
    if count > MAX_ISSUE_REASON_CHARS {
        let head: String = stripped.chars().take(MAX_ISSUE_REASON_CHARS - 1).collect();
        format!("{head}…")
    } else {
        stripped.to_string()
    }
}

/// Aggregates, enriches (with broken-asset checks if `project_root` & `graph`
/// are supplied), deduplicates, filters dismissed IDs, and sorts project issues.
pub fn summarize_issues(
    raw_issues: Vec<ProjectIssue>,
    dismissed_ids: &HashSet<String>,
    project_root: Option<&Path>,
    graph: Option<&LineageGraph>,
) -> IssueSummary {
    let valid_nodes: HashSet<&str> = graph
        .map(|g| g.nodes.keys().map(String::as_str).collect())
        .unwrap_or_default();

    let mut out: Vec<ProjectIssue> = raw_issues
        .into_iter()
        .map(|mut item| {
            item.title = item.title.chars().take(120).collect();
            item.reason = clean_issue_reason(&item.reason);
            if graph.is_some() {
                item.node = item.node.filter(|n| valid_nodes.contains(n.as_str()));
            }
            item.group = item.group.filter(|g| !g.is_empty());
            item
        })
        .collect();

    if let Some(g) = graph {
        for node in g.nodes.values() {
            if node.asset.is_empty() {
                continue;
            }
            let gone =
                node.broken || project_root.is_some_and(|root| !root.join(&node.asset).exists());
            if !gone {
                continue;
            }
            let base = node.asset.rsplit('/').next().unwrap_or(&node.asset);
            out.push(ProjectIssue {
                id: format!("broken:{}", node.id),
                kind: "broken".to_string(),
                title: format!("文件不见了：{base}"),
                reason: format!("{}：移回原处会自动恢复，也可以从画布移除", node.asset),
                at: 0,
                node: Some(node.id.clone()),
                group: None,
            });
        }
    }

    let total_raw = out.len();
    let mut visible: Vec<ProjectIssue> = out
        .into_iter()
        .filter(|item| !dismissed_ids.contains(&item.id))
        .collect();
    let dismissed = total_raw.saturating_sub(visible.len());
    visible.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
    let total = visible.len();
    visible.truncate(MAX_ISSUES);

    IssueSummary {
        issues: visible,
        total,
        dismissed,
    }
}
