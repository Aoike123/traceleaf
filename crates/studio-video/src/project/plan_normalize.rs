//! Deterministic plan and shot normalization (`shared/plan-normalize.ts`).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

const TITLE_MAX: usize = 200;
const DETAIL_MAX: usize = 2000;
const NOTE_MAX: usize = 500;
const CHECKPOINT_MAX: usize = 300;
const NAME_MAX: usize = 160;
const PATH_MAX: usize = 500;
const ID_MAX: usize = 48;
const TOP_MAX: usize = 60;
const CHILD_MAX: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanStatus {
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}

impl PlanStatus {
    pub fn from_str_or_default(s: Option<&str>) -> Self {
        match s {
            Some("running") => Self::Running,
            Some("done") => Self::Done,
            Some("failed") => Self::Failed,
            Some("skipped") => Self::Skipped,
            _ => Self::Pending,
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Pending => "待办",
            Self::Running => "进行中",
            Self::Done => "完成",
            Self::Failed => "失败",
            Self::Skipped => "跳过",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanSourceKind {
    Skill,
    User,
    Agent,
    Chat,
}

impl PlanSourceKind {
    pub fn from_str_or_default(s: Option<&str>) -> Self {
        match s {
            Some("skill") => Self::Skill,
            Some("user") => Self::User,
            Some("chat") => Self::Chat,
            _ => Self::Agent,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSource {
    pub kind: PlanSourceKind,
    pub name: String,
    pub path: String,
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepConfirm {
    Waiting,
    Ok,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanConfirm {
    None,
    Waiting,
    Confirmed,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub id: String,
    pub title: String,
    pub status: PlanStatus,
    #[serde(default)]
    pub children: Vec<PlanStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detour_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint_stale: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm: Option<StepConfirm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_skill: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evolved: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_id: Option<String>,
    pub title: String,
    pub source: PlanSource,
    pub steps: Vec<PlanStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm: Option<PlanConfirm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

fn clean_text(v: Option<&serde_json::Value>, max_chars: usize) -> String {
    let raw = match v {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Bool(b)) => b.to_string(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    };
    raw.replace("\r\n", "\n")
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

fn opt_text(v: Option<&serde_json::Value>, max_chars: usize) -> Option<String> {
    let s = clean_text(v, max_chars);
    if s.is_empty() { None } else { Some(s) }
}

fn is_valid_step_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= ID_MAX
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

#[derive(Default)]
struct StepIds {
    used: HashSet<String>,
    max_suffix: HashMap<String, usize>,
}

impl StepIds {
    // Both "sNN" and "<root>.NN" fallback IDs depend on the largest suffix
    // already seen, including supplied IDs with leading zeroes.
    fn insert(&mut self, id: String) {
        let numbered = id
            .split_once('.')
            .map(|(root, suffix)| (format!("{root}."), suffix))
            .or_else(|| id.strip_prefix('s').map(|suffix| ("s".to_owned(), suffix)));
        if let Some((prefix, digits)) = numbered
            && !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && let Ok(n) = digits.parse::<usize>()
        {
            let max = self.max_suffix.entry(prefix).or_default();
            *max = (*max).max(n);
        }
        self.used.insert(id);
    }

    fn next(&self, prefix: &str) -> String {
        let mut n = self.max_suffix.get(prefix).copied().unwrap_or(0) + 1;
        loop {
            let id = format!("{prefix}{n}");
            if !self.used.contains(&id) {
                return id;
            }
            n += 1;
        }
    }
}

fn normalize_source(raw: Option<&serde_json::Value>) -> PlanSource {
    if let Some(serde_json::Value::String(name)) = raw {
        return PlanSource {
            kind: PlanSourceKind::Skill,
            name: name
                .replace("\r\n", "\n")
                .trim()
                .chars()
                .take(NAME_MAX)
                .collect(),
            path: String::new(),
            note: String::new(),
        };
    }
    let obj = raw.and_then(|v| v.as_object());
    PlanSource {
        kind: PlanSourceKind::from_str_or_default(
            obj.and_then(|o| o.get("kind")).and_then(|v| v.as_str()),
        ),
        name: clean_text(obj.and_then(|o| o.get("name")), NAME_MAX),
        path: clean_text(obj.and_then(|o| o.get("path")), PATH_MAX),
        note: clean_text(obj.and_then(|o| o.get("note")), NOTE_MAX),
    }
}

fn normalize_step(
    raw: &serde_json::Value,
    fallback_id: &str,
    ids: &mut StepIds,
    depth: u8,
) -> Option<PlanStep> {
    let obj = raw.as_object()?;
    let title = clean_text(obj.get("title"), TITLE_MAX);
    if title.is_empty() {
        return None;
    }

    let candidate = obj.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let mut id = if is_valid_step_id(candidate) && !ids.used.contains(candidate) {
        candidate.to_string()
    } else {
        fallback_id.to_string()
    };
    if id.is_empty() || ids.used.contains(&id) {
        let prefix = if depth > 0 {
            let root = fallback_id.split('.').next().unwrap_or("s");
            format!("{root}.")
        } else {
            "s".to_string()
        };
        id = ids.next(&prefix);
    }
    ids.insert(id.clone());

    let status = PlanStatus::from_str_or_default(obj.get("status").and_then(|v| v.as_str()));
    let checkpoint = match obj.get("checkpoint") {
        Some(serde_json::Value::Bool(true)) => Some("需要确认".to_string()),
        Some(serde_json::Value::Bool(false)) | None => None,
        other => opt_text(other, CHECKPOINT_MAX),
    };
    let checkpoint_stale = if checkpoint.is_some()
        && obj.get("checkpointStale").and_then(|v| v.as_bool()) == Some(true)
    {
        Some(true)
    } else {
        None
    };

    let confirm = match obj.get("confirm").and_then(|v| v.as_str()) {
        Some("waiting") => Some(StepConfirm::Waiting),
        Some("ok") => Some(StepConfirm::Ok),
        _ => None,
    };

    let round = obj
        .get("round")
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite() && *n >= 1.0)
        .map(|n| n.floor() as u64);

    let evolved = if obj.get("evolved").and_then(|v| v.as_bool()) == Some(true) {
        Some(true)
    } else {
        None
    };

    let children = if depth < 1 {
        obj.get("children")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .take(CHILD_MAX)
                    .enumerate()
                    .filter_map(|(i, child)| {
                        normalize_step(child, &format!("{id}.{}", i + 1), ids, depth + 1)
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    Some(PlanStep {
        id,
        title,
        status,
        children,
        phase_id: opt_text(obj.get("phaseId"), ID_MAX),
        detour_id: opt_text(obj.get("detourId"), ID_MAX),
        detail: opt_text(obj.get("detail"), DETAIL_MAX),
        note: opt_text(obj.get("note"), NOTE_MAX),
        node: opt_text(obj.get("node"), ID_MAX),
        group: opt_text(obj.get("group"), ID_MAX),
        checkpoint,
        checkpoint_stale,
        confirm,
        round,
        source: opt_text(obj.get("source"), 64),
        origin_skill: opt_text(obj.get("originSkill"), NAME_MAX),
        evolved,
        capability_id: opt_text(obj.get("capabilityId"), 80),
    })
}

/// Deterministically normalizes a raw JSON plan object: invalid statuses fall back
/// to `Pending`, duplicate/invalid step IDs are renumbered, and strings are bounded.
pub fn normalize_plan(raw: &serde_json::Value, now: Option<u64>) -> Plan {
    let obj = raw.as_object();
    let mut used = StepIds::default();
    let steps = obj
        .and_then(|o| o.get("steps"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .take(TOP_MAX)
                .enumerate()
                .filter_map(|(i, step)| normalize_step(step, &format!("s{}", i + 1), &mut used, 0))
                .collect()
        })
        .unwrap_or_default();

    let created_at = obj
        .and_then(|o| o.get("createdAt"))
        .and_then(|v| v.as_u64())
        .filter(|&n| n > 0)
        .or(now.filter(|&n| n > 0));
    let updated_at = obj
        .and_then(|o| o.get("updatedAt"))
        .and_then(|v| v.as_u64())
        .filter(|&n| n > 0)
        .or(created_at);

    let confirm = match obj.and_then(|o| o.get("confirm")).and_then(|v| v.as_str()) {
        Some("none") => Some(PlanConfirm::None),
        Some("waiting") => Some(PlanConfirm::Waiting),
        Some("confirmed") => Some(PlanConfirm::Confirmed),
        Some("rejected") => Some(PlanConfirm::Rejected),
        _ => None,
    };

    Plan {
        created_at,
        updated_at,
        phase_id: opt_text(obj.and_then(|o| o.get("phaseId")), ID_MAX),
        title: clean_text(obj.and_then(|o| o.get("title")), TITLE_MAX),
        source: normalize_source(obj.and_then(|o| o.get("source"))),
        steps,
        confirm,
        note: opt_text(obj.and_then(|o| o.get("note")), NOTE_MAX),
    }
}

/// Flattens top-level steps and their children in pre-order.
pub fn flatten_steps(steps: &[PlanStep]) -> Vec<&PlanStep> {
    let mut out = Vec::new();
    for s in steps {
        out.push(s);
        for c in &s.children {
            out.push(c);
        }
    }
    out
}

// ── Deterministic shot normalization ──

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotSpec {
    #[serde(default)]
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default = "default_shot_duration")]
    pub duration_sec: f64,
    #[serde(default = "default_shot_fps")]
    pub fps: u32,
    #[serde(default)]
    pub order: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

fn default_shot_duration() -> f64 {
    5.0
}

fn default_shot_fps() -> u32 {
    30
}

/// Deterministically normalizes a slice of shots: sorts by `(order, original_index)`,
/// re-indexes `order` `0..N`, assigns unique `shot_001` IDs when missing/duplicated,
/// clamps `duration_sec` (`>= 0.1`, 3 decimal places) and `fps` (`1..=240`).
pub fn normalize_shots(shots: &[ShotSpec]) -> Vec<ShotSpec> {
    let mut indexed: Vec<(usize, &ShotSpec)> = shots.iter().enumerate().collect();
    indexed.sort_by_key(|(idx, s)| (s.order, *idx));

    let mut used = HashSet::new();
    let mut out = Vec::with_capacity(indexed.len());
    // The starting order only increases, so each occupied fallback suffix is probed once.
    let mut next_suffix = 1;
    for (new_order, (_, shot)) in indexed.into_iter().enumerate() {
        let trimmed_id = shot.id.trim();
        let id = if is_valid_step_id(trimmed_id) && !used.contains(trimmed_id) {
            trimmed_id.to_string()
        } else {
            next_suffix = next_suffix.max(new_order + 1);
            loop {
                let candidate = format!("shot_{next_suffix:03}");
                next_suffix += 1;
                if !used.contains(&candidate) {
                    break candidate;
                }
            }
        };
        used.insert(id.clone());

        let duration_sec = if shot.duration_sec.is_finite() && shot.duration_sec > 0.0 {
            ((shot.duration_sec * 1000.0).round() / 1000.0).clamp(0.1, 86_400.0)
        } else {
            default_shot_duration()
        };
        let fps = if shot.fps == 0 {
            default_shot_fps()
        } else {
            shot.fps.clamp(1, 240)
        };

        let clean_opt = |v: &Option<String>, max_len: usize| -> Option<String> {
            v.as_deref()
                .map(|s| {
                    s.replace("\r\n", "\n")
                        .trim()
                        .chars()
                        .take(max_len)
                        .collect::<String>()
                })
                .filter(|s| !s.is_empty())
        };

        out.push(ShotSpec {
            id,
            label: clean_opt(&shot.label, TITLE_MAX),
            duration_sec,
            fps,
            order: new_order,
            asset: clean_opt(&shot.asset, PATH_MAX),
            prompt: clean_opt(&shot.prompt, DETAIL_MAX),
            notes: clean_opt(&shot.notes, NOTE_MAX),
        });
    }
    out
}
