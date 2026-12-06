//! Structured cross-department ticket state machine, SLA priority ordering,
//! typed handoff payloads, and decoupled `TicketStore` interface.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::Mutex;

use os_core::OsError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TicketError {
    #[error("invalid state transition from {from} to {to}")]
    InvalidTransition { from: TicketState, to: TicketState },
    #[error("invalid handoff route from {from} to {to}")]
    InvalidHandoffRoute { from: Department, to: Department },
    #[error("ticket '{0}' already exists")]
    DuplicateTicket(String),
    #[error("ticket revision conflict: {0}")]
    Conflict(String),
    #[error("ticket '{0}' not found")]
    NotFound(String),
    #[error("missing required field: {0}")]
    MissingField(&'static str),
    #[error("store error: {0}")]
    Store(String),
}

impl From<TicketError> for OsError {
    fn from(value: TicketError) -> Self {
        match value {
            TicketError::InvalidTransition { .. }
            | TicketError::InvalidHandoffRoute { .. }
            | TicketError::MissingField(_) => OsError::InvalidArgument(value.to_string()),
            TicketError::DuplicateTicket(_) | TicketError::Conflict(_) => {
                OsError::Conflict(value.to_string())
            }
            TicketError::NotFound(_) => OsError::NotFound(value.to_string()),
            TicketError::Store(_) => OsError::Storage(value.to_string()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Department {
    Research,
    Video,
    Code,
    Qa,
    Analytics,
    Ops,
}

impl Department {
    pub fn as_str(&self) -> &'static str {
        match self {
            Department::Research => "research",
            Department::Video => "video",
            Department::Code => "code",
            Department::Qa => "qa",
            Department::Analytics => "analytics",
            Department::Ops => "ops",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "research" => Some(Department::Research),
            "video" => Some(Department::Video),
            "code" => Some(Department::Code),
            "qa" => Some(Department::Qa),
            "analytics" => Some(Department::Analytics),
            "ops" => Some(Department::Ops),
            _ => None,
        }
    }
}

impl FromStr for Department {
    type Err = TicketError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_db_str(s).ok_or_else(|| TicketError::Store(format!("unknown department '{s}'")))
    }
}

impl fmt::Display for Department {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketState {
    Open,
    Claimed,
    InProgress,
    Completed,
    Escalated,
    Blocked,
}

impl TicketState {
    pub fn as_str(&self) -> &'static str {
        match self {
            TicketState::Open => "open",
            TicketState::Claimed => "claimed",
            TicketState::InProgress => "in_progress",
            TicketState::Completed => "completed",
            TicketState::Escalated => "escalated",
            TicketState::Blocked => "blocked",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "open" | "queued" => Some(TicketState::Open),
            "claimed" => Some(TicketState::Claimed),
            "in_progress" | "active" => Some(TicketState::InProgress),
            "completed" | "closed" | "done" => Some(TicketState::Completed),
            "escalated" => Some(TicketState::Escalated),
            "blocked" => Some(TicketState::Blocked),
            _ => None,
        }
    }

    pub fn can_transition_to(self, target: Self) -> bool {
        match self {
            TicketState::Open => matches!(
                target,
                TicketState::Claimed | TicketState::Blocked | TicketState::Escalated
            ),
            TicketState::Claimed => matches!(
                target,
                TicketState::InProgress | TicketState::Blocked | TicketState::Escalated
            ),
            TicketState::InProgress => matches!(
                target,
                TicketState::Completed | TicketState::Escalated | TicketState::Blocked
            ),
            TicketState::Blocked => matches!(
                target,
                TicketState::Open | TicketState::InProgress | TicketState::Escalated
            ),
            TicketState::Escalated => matches!(target, TicketState::Open),
            TicketState::Completed => false,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, TicketState::Completed)
    }

    pub fn is_active(self) -> bool {
        !self.is_terminal()
    }
}

impl fmt::Display for TicketState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TicketState {
    type Err = TicketError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_db_str(s)
            .ok_or_else(|| TicketError::Store(format!("unknown ticket state '{s}'")))
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TicketPriority {
    Low = 1,
    #[default]
    Normal = 2,
    High = 3,
    Urgent = 4,
}

impl TicketPriority {
    pub fn as_i32(self) -> i32 {
        self as i32
    }

    pub fn from_i32(value: i32) -> Option<Self> {
        match value {
            1 => Some(TicketPriority::Low),
            2 => Some(TicketPriority::Normal),
            3 => Some(TicketPriority::High),
            4 => Some(TicketPriority::Urgent),
            _ => None,
        }
    }
}

/// Persistent cross-department work ticket matching `dept_tickets` semantics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeptTicket {
    pub id: String,
    pub from_dept: Department,
    pub to_dept: Department,
    pub account_id: Option<String>,
    pub method_id: Option<String>,
    pub deliverable_id: Option<String>,
    pub title: String,
    pub payload_json: Value,
    pub state: TicketState,
    pub priority: TicketPriority,
    pub claimed_by: Option<String>,
    pub assigned_thread_id: Option<String>,
    pub rework_count: u32,
    pub reason: Option<String>,
    pub deadline_ms: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl DeptTicket {
    pub fn new(
        id: impl Into<String>,
        from_dept: Department,
        to_dept: Department,
        account_id: impl Into<String>,
        title: impl Into<String>,
        deadline_ms: i64,
        now_ms: i64,
    ) -> Self {
        Self {
            id: id.into(),
            from_dept,
            to_dept,
            account_id: Some(account_id.into()),
            method_id: None,
            deliverable_id: None,
            title: title.into(),
            payload_json: Value::Null,
            state: TicketState::Open,
            priority: TicketPriority::Normal,
            claimed_by: None,
            assigned_thread_id: None,
            rework_count: 0,
            reason: None,
            deadline_ms,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        }
    }

    pub fn is_overdue(&self, now_ms: i64) -> bool {
        self.state.is_active() && now_ms > self.deadline_ms
    }

    pub fn transition(
        &mut self,
        target: TicketState,
        actor: Option<&str>,
        reason: Option<String>,
        now_ms: i64,
    ) -> Result<(), TicketError> {
        if !self.state.can_transition_to(target) {
            return Err(TicketError::InvalidTransition {
                from: self.state,
                to: target,
            });
        }
        let updated_at = self
            .updated_at_ms
            .checked_add(1)
            .ok_or_else(|| TicketError::Conflict(self.id.clone()))?
            .max(now_ms);
        if target == TicketState::Claimed {
            let worker = actor
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(TicketError::MissingField("claimed_by"))?;
            self.claimed_by = Some(worker.to_string());
        } else if target == TicketState::Open {
            self.claimed_by = None;
        }
        if reason.is_some() {
            self.reason = reason;
        }
        self.state = target;
        self.updated_at_ms = updated_at;
        Ok(())
    }

    pub fn claim(&mut self, worker_id: &str, now_ms: i64) -> Result<(), TicketError> {
        self.transition(TicketState::Claimed, Some(worker_id), None, now_ms)
    }

    pub fn start(&mut self, now_ms: i64) -> Result<(), TicketError> {
        self.transition(TicketState::InProgress, None, None, now_ms)
    }

    pub fn complete(&mut self, summary: Option<String>, now_ms: i64) -> Result<(), TicketError> {
        self.transition(TicketState::Completed, None, summary, now_ms)
    }

    pub fn block(&mut self, reason: impl Into<String>, now_ms: i64) -> Result<(), TicketError> {
        self.transition(TicketState::Blocked, None, Some(reason.into()), now_ms)
    }

    pub fn escalate(&mut self, reason: impl Into<String>, now_ms: i64) -> Result<(), TicketError> {
        self.transition(TicketState::Escalated, None, Some(reason.into()), now_ms)
    }

    /// Compares two tickets by SLA urgency at `now_ms` (smaller = higher scheduling priority):
    /// 1. Overdue tickets first
    /// 2. Higher `TicketPriority` first
    /// 3. Earlier `deadline_ms` first
    /// 4. Earlier `created_at_ms` first
    /// 5. Lexicographical `id` tie-break
    pub fn cmp_sla(&self, other: &Self, now_ms: i64) -> Ordering {
        other
            .is_overdue(now_ms)
            .cmp(&self.is_overdue(now_ms))
            .then_with(|| other.priority.cmp(&self.priority))
            .then_with(|| self.deadline_ms.cmp(&other.deadline_ms))
            .then_with(|| self.created_at_ms.cmp(&other.created_at_ms))
            .then_with(|| self.id.cmp(&other.id))
    }
}

pub fn sort_tickets_by_sla(tickets: &mut [DeptTicket], now_ms: i64) {
    tickets.sort_by(|a, b| a.cmp_sla(b, now_ms));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffKind {
    ResearchToVideo,
    AnalyticsToResearch,
    VideoToQa,
    QaToOps,
}

impl HandoffKind {
    pub fn route(self) -> (Department, Department) {
        match self {
            HandoffKind::ResearchToVideo => (Department::Research, Department::Video),
            HandoffKind::AnalyticsToResearch => (Department::Analytics, Department::Research),
            HandoffKind::VideoToQa => (Department::Video, Department::Qa),
            HandoffKind::QaToOps => (Department::Qa, Department::Ops),
        }
    }

    pub fn from_departments(from: Department, to: Department) -> Option<Self> {
        match (from, to) {
            (Department::Research, Department::Video) => Some(HandoffKind::ResearchToVideo),
            (Department::Analytics, Department::Research) => Some(HandoffKind::AnalyticsToResearch),
            (Department::Video, Department::Qa) => Some(HandoffKind::VideoToQa),
            (Department::Qa, Department::Ops) => Some(HandoffKind::QaToOps),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResearchProposalHandoff {
    pub proposal_id: String,
    pub title: String,
    pub hook_type: String,
    pub angle: String,
    pub reference_urls: Vec<String>,
    pub recommended_method_id: String,
    pub estimated_cost_usd: f64,
    pub dedup_score: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnalyticsCalibrationHandoff {
    pub source_deliverable_id: String,
    pub post_id: String,
    pub net_roi: f64,
    pub retention_3s: f64,
    pub completion_rate: f64,
    pub topic_weight_deltas: HashMap<String, f64>,
    pub sop_diff_summary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VideoRenderHandoff {
    pub deliverable_id: String,
    pub method_id: String,
    pub method_version: i64,
    pub media_rel_path: String,
    pub script_text: String,
    pub cost_usd: f64,
    pub is_new_method_trial: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QaReleaseHandoff {
    pub deliverable_id: String,
    pub qa_score: u8,
    pub platform: String,
    pub scheduled_publish_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "handoff_kind", rename_all = "snake_case")]
pub enum HandoffEnvelope {
    ResearchToVideo(ResearchProposalHandoff),
    AnalyticsToResearch(AnalyticsCalibrationHandoff),
    VideoToQa(VideoRenderHandoff),
    QaToOps(QaReleaseHandoff),
}

impl HandoffEnvelope {
    pub fn kind(&self) -> HandoffKind {
        match self {
            HandoffEnvelope::ResearchToVideo(_) => HandoffKind::ResearchToVideo,
            HandoffEnvelope::AnalyticsToResearch(_) => HandoffKind::AnalyticsToResearch,
            HandoffEnvelope::VideoToQa(_) => HandoffKind::VideoToQa,
            HandoffEnvelope::QaToOps(_) => HandoffKind::QaToOps,
        }
    }

    pub fn route(&self) -> (Department, Department) {
        self.kind().route()
    }

    pub fn into_ticket(
        &self,
        ticket_id: impl Into<String>,
        account_id: impl Into<String>,
        title: impl Into<String>,
        priority: TicketPriority,
        deadline_ms: i64,
        now_ms: i64,
    ) -> Result<DeptTicket, TicketError> {
        let (from_dept, to_dept) = self.route();
        let payload_json =
            serde_json::to_value(self).map_err(|e| TicketError::Store(e.to_string()))?;
        let mut ticket = DeptTicket::new(
            ticket_id,
            from_dept,
            to_dept,
            account_id,
            title,
            deadline_ms,
            now_ms,
        );
        ticket.priority = priority;
        ticket.payload_json = payload_json;
        match self {
            HandoffEnvelope::ResearchToVideo(p) => {
                ticket.method_id = Some(p.recommended_method_id.clone());
            }
            HandoffEnvelope::AnalyticsToResearch(p) => {
                ticket.deliverable_id = Some(p.source_deliverable_id.clone());
            }
            HandoffEnvelope::VideoToQa(p) => {
                ticket.method_id = Some(p.method_id.clone());
                ticket.deliverable_id = Some(p.deliverable_id.clone());
            }
            HandoffEnvelope::QaToOps(p) => {
                ticket.deliverable_id = Some(p.deliverable_id.clone());
            }
        }
        Ok(ticket)
    }
}

/// Shared persistence contract for the in-memory and SQLite department queues.
pub trait TicketStore: Send + Sync {
    fn insert(&self, ticket: DeptTicket) -> Result<(), TicketError>;
    fn get(&self, id: &str) -> Result<Option<DeptTicket>, TicketError>;
    /// Compare against the snapshot read by the caller and return the saved revision.
    fn update(&self, observed: &DeptTicket, ticket: DeptTicket) -> Result<DeptTicket, TicketError>;
    fn list_for_dept(
        &self,
        to_dept: Department,
        states: &[TicketState],
    ) -> Result<Vec<DeptTicket>, TicketError>;
    fn list_all(&self) -> Result<Vec<DeptTicket>, TicketError>;
    fn claim_next(
        &self,
        to_dept: Department,
        worker_id: &str,
        now_ms: i64,
    ) -> Result<Option<DeptTicket>, TicketError>;
}

/// Reference in-memory implementation of [`TicketStore`] for unit tests and staging.
#[derive(Debug, Default)]
pub struct InMemoryTicketStore {
    tickets: Mutex<HashMap<String, DeptTicket>>,
}

impl InMemoryTicketStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl TicketStore for InMemoryTicketStore {
    fn insert(&self, ticket: DeptTicket) -> Result<(), TicketError> {
        let mut guard = self
            .tickets
            .lock()
            .map_err(|_| TicketError::Store("mutex poisoned".to_string()))?;
        if guard.contains_key(&ticket.id) {
            return Err(TicketError::DuplicateTicket(ticket.id));
        }
        guard.insert(ticket.id.clone(), ticket);
        Ok(())
    }

    fn get(&self, id: &str) -> Result<Option<DeptTicket>, TicketError> {
        let guard = self
            .tickets
            .lock()
            .map_err(|_| TicketError::Store("mutex poisoned".to_string()))?;
        Ok(guard.get(id).cloned())
    }

    fn update(
        &self,
        observed: &DeptTicket,
        mut ticket: DeptTicket,
    ) -> Result<DeptTicket, TicketError> {
        let mut guard = self
            .tickets
            .lock()
            .map_err(|_| TicketError::Store("mutex poisoned".to_string()))?;
        let current = guard
            .get(&ticket.id)
            .ok_or_else(|| TicketError::NotFound(ticket.id.clone()))?;
        if observed.id != ticket.id
            || current.state != observed.state
            || current.updated_at_ms != observed.updated_at_ms
        {
            return Err(TicketError::Conflict(ticket.id));
        }
        ticket.updated_at_ms = observed
            .updated_at_ms
            .checked_add(1)
            .ok_or_else(|| TicketError::Conflict(ticket.id.clone()))?
            .max(ticket.updated_at_ms);
        guard.insert(ticket.id.clone(), ticket.clone());
        Ok(ticket)
    }

    fn list_for_dept(
        &self,
        to_dept: Department,
        states: &[TicketState],
    ) -> Result<Vec<DeptTicket>, TicketError> {
        let guard = self
            .tickets
            .lock()
            .map_err(|_| TicketError::Store("mutex poisoned".to_string()))?;
        let items = guard
            .values()
            .filter(|t| t.to_dept == to_dept && (states.is_empty() || states.contains(&t.state)))
            .cloned()
            .collect();
        Ok(items)
    }

    fn list_all(&self) -> Result<Vec<DeptTicket>, TicketError> {
        let guard = self
            .tickets
            .lock()
            .map_err(|_| TicketError::Store("mutex poisoned".to_string()))?;
        Ok(guard.values().cloned().collect())
    }

    fn claim_next(
        &self,
        to_dept: Department,
        worker_id: &str,
        now_ms: i64,
    ) -> Result<Option<DeptTicket>, TicketError> {
        let mut guard = self
            .tickets
            .lock()
            .map_err(|_| TicketError::Store("mutex poisoned".to_string()))?;
        let mut candidates: Vec<DeptTicket> = guard
            .values()
            .filter(|t| t.to_dept == to_dept && t.state == TicketState::Open)
            .cloned()
            .collect();
        if candidates.is_empty() {
            return Ok(None);
        }
        sort_tickets_by_sla(&mut candidates, now_ms);
        let mut chosen = candidates.remove(0);
        chosen.claim(worker_id, now_ms)?;
        guard.insert(chosen.id.clone(), chosen.clone());
        Ok(Some(chosen))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_state_machine_transitions() {
        let mut t = DeptTicket::new(
            "t-1",
            Department::Research,
            Department::Video,
            "acc-1",
            "Tech 60s",
            2_000,
            1_000,
        );

        // Cannot jump straight to InProgress or Completed
        assert!(matches!(
            t.start(1_100),
            Err(TicketError::InvalidTransition {
                from: TicketState::Open,
                to: TicketState::InProgress
            })
        ));
        assert!(matches!(
            t.complete(None, 1_100),
            Err(TicketError::InvalidTransition {
                from: TicketState::Open,
                to: TicketState::Completed
            })
        ));

        // Claim requires non-empty worker
        assert!(matches!(
            t.claim("   ", 1_100),
            Err(TicketError::MissingField("claimed_by"))
        ));

        t.claim("worker-video-1", 1_100).unwrap();
        assert_eq!(t.state, TicketState::Claimed);
        assert_eq!(t.claimed_by.as_deref(), Some("worker-video-1"));

        // Cannot complete directly from Claimed
        assert!(t.complete(None, 1_200).is_err());

        t.start(1_200).unwrap();
        assert_eq!(t.state, TicketState::InProgress);

        // Block -> InProgress -> Completed
        t.block("waiting render slot", 1_300).unwrap();
        assert_eq!(t.state, TicketState::Blocked);
        t.transition(TicketState::InProgress, None, None, 1_400)
            .unwrap();
        t.complete(Some("rendered".into()), 1_500).unwrap();
        assert_eq!(t.state, TicketState::Completed);

        // Completed is terminal
        assert!(t.escalate("too late", 1_600).is_err());
        assert!(t.transition(TicketState::Open, None, None, 1_600).is_err());
    }

    #[test]
    fn sla_priority_and_atomic_claim_order() {
        let store = InMemoryTicketStore::new();
        let now = 10_000;

        let mut low_overdue = DeptTicket::new(
            "t-overdue-low",
            Department::Research,
            Department::Video,
            "acc-1",
            "Overdue low",
            9_000,
            1_000,
        );
        low_overdue.priority = TicketPriority::Low;

        let mut urgent_future = DeptTicket::new(
            "t-urgent",
            Department::Research,
            Department::Video,
            "acc-1",
            "Urgent future",
            15_000,
            2_000,
        );
        urgent_future.priority = TicketPriority::Urgent;

        let mut normal_earlier = DeptTicket::new(
            "t-normal-1",
            Department::Research,
            Department::Video,
            "acc-1",
            "Normal earlier",
            12_000,
            2_000,
        );
        normal_earlier.priority = TicketPriority::Normal;

        store.insert(normal_earlier).unwrap();
        store.insert(urgent_future).unwrap();
        store.insert(low_overdue).unwrap();

        let first = store
            .claim_next(Department::Video, "w1", now)
            .unwrap()
            .unwrap();
        assert_eq!(first.id, "t-overdue-low");

        let second = store
            .claim_next(Department::Video, "w2", now)
            .unwrap()
            .unwrap();
        assert_eq!(second.id, "t-urgent");

        let third = store
            .claim_next(Department::Video, "w3", now)
            .unwrap()
            .unwrap();
        assert_eq!(third.id, "t-normal-1");

        assert!(
            store
                .claim_next(Department::Video, "w4", now)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn cross_department_handoff_envelopes() {
        let r2v = HandoffEnvelope::ResearchToVideo(ResearchProposalHandoff {
            proposal_id: "prop-1".into(),
            title: "AI Chips".into(),
            hook_type: "contrarian".into(),
            angle: "cost per token".into(),
            reference_urls: vec!["https://example.com/rss".into()],
            recommended_method_id: "tech-60s-v3".into(),
            estimated_cost_usd: 1.25,
            dedup_score: 0.12,
        });
        let ticket = r2v
            .into_ticket(
                "tk-r2v",
                "acc-main",
                "Produce AI Chips",
                TicketPriority::High,
                50_000,
                10_000,
            )
            .unwrap();
        assert_eq!(ticket.from_dept, Department::Research);
        assert_eq!(ticket.to_dept, Department::Video);
        assert_eq!(ticket.method_id.as_deref(), Some("tech-60s-v3"));

        assert_eq!(
            HandoffKind::from_departments(Department::Analytics, Department::Research),
            Some(HandoffKind::AnalyticsToResearch)
        );
        assert_eq!(
            HandoffKind::from_departments(Department::Video, Department::Qa),
            Some(HandoffKind::VideoToQa)
        );
        assert_eq!(
            HandoffKind::from_departments(Department::Qa, Department::Ops),
            Some(HandoffKind::QaToOps)
        );
        assert_eq!(
            HandoffKind::from_departments(Department::Research, Department::Ops),
            None
        );
    }
}
