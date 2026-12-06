//! Deterministic Department Head Loop & zero-token CEO digest generator.
//!
//! Scans structured tickets, content calendar slots, Auto-QA failures, and
//! account budget circuit breakers to produce prioritized `CeoDigestReport` +
//! `AttentionSummary` items with zero LLM token consumption.

use std::collections::BTreeMap;

use os_governance::AttentionKind;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::qa_gate::{QaGateReport, QaVerdict};
use crate::tickets::{Department, DeptTicket, TicketPriority, TicketState};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentSlotStatus {
    Planned,
    InProduction,
    ReadyForQa,
    Published,
    Cancelled,
    Skipped,
}

impl ContentSlotStatus {
    pub fn is_pending_delivery(self) -> bool {
        matches!(
            self,
            ContentSlotStatus::Planned
                | ContentSlotStatus::InProduction
                | ContentSlotStatus::ReadyForQa
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentSlot {
    pub id: String,
    pub account_id: String,
    pub department: Department,
    pub topic_title: String,
    pub topic_hash: String,
    pub scheduled_at_ms: i64,
    pub deliverable_id: Option<String>,
    pub status: ContentSlotStatus,
}

impl ContentSlot {
    pub fn is_overdue(&self, now_ms: i64) -> bool {
        self.status.is_pending_delivery() && now_ms > self.scheduled_at_ms
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QaFailureSummary {
    pub deliverable_id: String,
    pub account_id: Option<String>,
    pub department: Department,
    pub method_id: Option<String>,
    pub score: u8,
    pub verdict: QaVerdict,
    pub reasons: Vec<String>,
    pub created_at_ms: i64,
}

impl QaFailureSummary {
    pub fn from_report(
        report: &QaGateReport,
        account_id: impl Into<String>,
        department: Department,
        method_id: Option<String>,
        created_at_ms: i64,
    ) -> Option<Self> {
        if report.verdict == QaVerdict::Pass {
            return None;
        }
        Some(Self {
            deliverable_id: report.deliverable_id.clone(),
            account_id: Some(account_id.into()),
            department,
            method_id,
            score: report.score,
            verdict: report.verdict,
            reasons: report
                .failure_reasons
                .iter()
                .map(|r| r.message.clone())
                .collect(),
            created_at_ms,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountBudgetStatus {
    pub account_id: String,
    pub department: Department,
    pub daily_spend_usd: f64,
    pub daily_budget_usd: f64,
    pub monthly_spend_usd: f64,
    pub monthly_budget_usd: f64,
    pub circuit_broken: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DigestInput {
    pub generated_at_ms: i64,
    #[serde(default)]
    pub tickets: Vec<DeptTicket>,
    #[serde(default)]
    pub content_slots: Vec<ContentSlot>,
    #[serde(default)]
    pub qa_failures: Vec<QaFailureSummary>,
    #[serde(default)]
    pub account_budgets: Vec<AccountBudgetStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DigestCategory {
    BudgetCircuitBreak,
    QaEscalation,
    TicketEscalated,
    TicketBlocked,
    ReworkWatchdog,
    TicketOverdue,
    ContentSlotOverdue,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AttentionSummary {
    pub id: String,
    pub category: DigestCategory,
    pub attention_kind: AttentionKind,
    pub priority: i32,
    pub department: Department,
    pub account_id: Option<String>,
    pub source_id: String,
    pub summary: String,
    pub recommended_action: String,
    pub payload_json: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepartmentStats {
    pub department: Department,
    pub open_tickets: usize,
    pub claimed_tickets: usize,
    pub in_progress_tickets: usize,
    pub blocked_tickets: usize,
    pub escalated_tickets: usize,
    pub completed_tickets: usize,
    pub overdue_tickets: usize,
    pub overdue_slots: usize,
    pub qa_failures: usize,
    pub circuit_broken_accounts: usize,
}

impl DepartmentStats {
    fn empty(department: Department) -> Self {
        Self {
            department,
            open_tickets: 0,
            claimed_tickets: 0,
            in_progress_tickets: 0,
            blocked_tickets: 0,
            escalated_tickets: 0,
            completed_tickets: 0,
            overdue_tickets: 0,
            overdue_slots: 0,
            qa_failures: 0,
            circuit_broken_accounts: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CeoDigestReport {
    pub generated_at_ms: i64,
    /// Hard architectural guarantee: deterministic loop consumes 0 LLM tokens.
    pub llm_tokens_used: u64,
    pub headline: String,
    pub department_stats: Vec<DepartmentStats>,
    pub attention_items: Vec<AttentionSummary>,
}

impl CeoDigestReport {
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# Meridian CEO Digest\n\n{}\n\n", self.headline));
        if !self.department_stats.is_empty() {
            out.push_str("## Department Summary\n");
            for s in &self.department_stats {
                out.push_str(&format!(
                    "- **{}**: open={} claimed={} in_progress={} blocked={} escalated={} overdue_tickets={} overdue_slots={} qa_failures={} circuit_broken={}\n",
                    s.department,
                    s.open_tickets,
                    s.claimed_tickets,
                    s.in_progress_tickets,
                    s.blocked_tickets,
                    s.escalated_tickets,
                    s.overdue_tickets,
                    s.overdue_slots,
                    s.qa_failures,
                    s.circuit_broken_accounts
                ));
            }
            out.push('\n');
        }
        if !self.attention_items.is_empty() {
            out.push_str("## Prioritized Attention Items\n");
            for item in &self.attention_items {
                out.push_str(&format!(
                    "- [P{}] ({}) {} — {}\n",
                    item.priority, item.department, item.summary, item.recommended_action
                ));
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepartmentHeadConfig {
    pub rework_escalation_threshold: u32,
    pub max_attention_items: usize,
}

impl Default for DepartmentHeadConfig {
    fn default() -> Self {
        Self {
            rework_escalation_threshold: 2,
            max_attention_items: 50,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DepartmentHeadLoop {
    config: DepartmentHeadConfig,
}

impl DepartmentHeadLoop {
    pub fn new(config: DepartmentHeadConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &DepartmentHeadConfig {
        &self.config
    }

    /// Generates a deterministic CEO digest from SQLite snapshots without calling any LLM.
    pub fn generate_ceo_digest(&self, input: &DigestInput) -> CeoDigestReport {
        let now_ms = input.generated_at_ms;
        let mut stats_map: BTreeMap<Department, DepartmentStats> = BTreeMap::new();
        let mut items: Vec<AttentionSummary> = Vec::new();

        // 1. Aggregate tickets & emit attention summaries for escalated/blocked/overdue/rework
        for ticket in &input.tickets {
            let stats = stats_map
                .entry(ticket.to_dept)
                .or_insert_with(|| DepartmentStats::empty(ticket.to_dept));
            match ticket.state {
                TicketState::Open => stats.open_tickets += 1,
                TicketState::Claimed => stats.claimed_tickets += 1,
                TicketState::InProgress => stats.in_progress_tickets += 1,
                TicketState::Blocked => stats.blocked_tickets += 1,
                TicketState::Escalated => stats.escalated_tickets += 1,
                TicketState::Completed => stats.completed_tickets += 1,
            }

            let overdue = ticket.is_overdue(now_ms);
            if overdue {
                stats.overdue_tickets += 1;
            }

            if ticket.state == TicketState::Escalated {
                items.push(AttentionSummary {
                    id: format!("digest:ticket-escalated:{}", ticket.id),
                    category: DigestCategory::TicketEscalated,
                    attention_kind: AttentionKind::Approval,
                    priority: 90 + ticket_priority_bonus(ticket.priority),
                    department: ticket.to_dept,
                    account_id: ticket.account_id.clone(),
                    source_id: ticket.id.clone(),
                    summary: format!(
                        "Escalated ticket '{}' for account {} ({})",
                        ticket.title,
                        ticket.account_id.as_deref().unwrap_or("unassigned"),
                        ticket.reason.as_deref().unwrap_or("no reason recorded")
                    ),
                    recommended_action: "Review escalation reason and unblock or cancel ticket"
                        .to_string(),
                    payload_json: json!({
                        "ticket_id": ticket.id,
                        "from_dept": ticket.from_dept,
                        "to_dept": ticket.to_dept,
                        "rework_count": ticket.rework_count,
                    }),
                });
            } else if ticket.state == TicketState::Blocked {
                items.push(AttentionSummary {
                    id: format!("digest:ticket-blocked:{}", ticket.id),
                    category: DigestCategory::TicketBlocked,
                    attention_kind: AttentionKind::AskUser,
                    priority: 80 + ticket_priority_bonus(ticket.priority),
                    department: ticket.to_dept,
                    account_id: ticket.account_id.clone(),
                    source_id: ticket.id.clone(),
                    summary: format!(
                        "Blocked ticket '{}' for account {} ({})",
                        ticket.title,
                        ticket.account_id.as_deref().unwrap_or("unassigned"),
                        ticket.reason.as_deref().unwrap_or("unspecified blocker")
                    ),
                    recommended_action:
                        "Resolve blocker (e.g., platform login/handoff) or reassign".to_string(),
                    payload_json: json!({
                        "ticket_id": ticket.id,
                        "to_dept": ticket.to_dept,
                        "reason": ticket.reason,
                    }),
                });
            } else if ticket.state.is_active()
                && ticket.rework_count >= self.config.rework_escalation_threshold
            {
                items.push(AttentionSummary {
                    id: format!("digest:ticket-rework:{}", ticket.id),
                    category: DigestCategory::ReworkWatchdog,
                    attention_kind: AttentionKind::PhaseGate,
                    priority: 75 + ticket_priority_bonus(ticket.priority),
                    department: ticket.to_dept,
                    account_id: ticket.account_id.clone(),
                    source_id: ticket.id.clone(),
                    summary: format!(
                        "Ticket '{}' hit {} rework cycles (threshold {})",
                        ticket.title,
                        ticket.rework_count,
                        self.config.rework_escalation_threshold
                    ),
                    recommended_action: "Inspect SOP pitfall notes or approve manual override"
                        .to_string(),
                    payload_json: json!({
                        "ticket_id": ticket.id,
                        "rework_count": ticket.rework_count,
                        "method_id": ticket.method_id,
                    }),
                });
            } else if overdue {
                items.push(AttentionSummary {
                    id: format!("digest:ticket-overdue:{}", ticket.id),
                    category: DigestCategory::TicketOverdue,
                    attention_kind: AttentionKind::PhaseGate,
                    priority: 65 + ticket_priority_bonus(ticket.priority),
                    department: ticket.to_dept,
                    account_id: ticket.account_id.clone(),
                    source_id: ticket.id.clone(),
                    summary: format!(
                        "Overdue {} ticket '{}' ({} ms past SLA deadline)",
                        ticket.state,
                        ticket.title,
                        now_ms.saturating_sub(ticket.deadline_ms)
                    ),
                    recommended_action: "Rebalance pool capacity or deprioritize lower SLA items"
                        .to_string(),
                    payload_json: json!({
                        "ticket_id": ticket.id,
                        "deadline_ms": ticket.deadline_ms,
                        "overdue_ms": now_ms.saturating_sub(ticket.deadline_ms),
                    }),
                });
            }
        }

        // 2. Aggregate overdue ContentSlots
        for slot in &input.content_slots {
            let stats = stats_map
                .entry(slot.department)
                .or_insert_with(|| DepartmentStats::empty(slot.department));
            if slot.is_overdue(now_ms) {
                stats.overdue_slots += 1;
                items.push(AttentionSummary {
                    id: format!("digest:slot-overdue:{}", slot.id),
                    category: DigestCategory::ContentSlotOverdue,
                    attention_kind: AttentionKind::PhaseGate,
                    priority: 60,
                    department: slot.department,
                    account_id: Some(slot.account_id.clone()),
                    source_id: slot.id.clone(),
                    summary: format!(
                        "Overdue content slot '{}' for account {} (status {:?})",
                        slot.topic_title, slot.account_id, slot.status
                    ),
                    recommended_action: "Expedite production or reschedule slot".to_string(),
                    payload_json: json!({
                        "slot_id": slot.id,
                        "scheduled_at_ms": slot.scheduled_at_ms,
                        "deliverable_id": slot.deliverable_id,
                    }),
                });
            }
        }

        // 3. Aggregate QA failures
        for qa in &input.qa_failures {
            if qa.verdict == QaVerdict::Pass {
                continue;
            }
            let stats = stats_map
                .entry(qa.department)
                .or_insert_with(|| DepartmentStats::empty(qa.department));
            stats.qa_failures += 1;

            let (priority, kind, action) = match qa.verdict {
                QaVerdict::EscalateCeo => (
                    95,
                    AttentionKind::Approval,
                    "Review QA report in CEO inbox before releasing deliverable",
                ),
                QaVerdict::NeedsRevision => (
                    70,
                    AttentionKind::PhaseGate,
                    "Route deliverable back to production for targeted revision",
                ),
                QaVerdict::Pass => unreachable!(),
            };

            items.push(AttentionSummary {
                id: format!("digest:qa:{}", qa.deliverable_id),
                category: DigestCategory::QaEscalation,
                attention_kind: kind,
                priority,
                department: qa.department,
                account_id: qa.account_id.clone(),
                source_id: qa.deliverable_id.clone(),
                summary: format!(
                    "QA {:?} (score {}/100) for deliverable {} on account {}: {}",
                    qa.verdict,
                    qa.score,
                    qa.deliverable_id,
                    qa.account_id.as_deref().unwrap_or("unassigned"),
                    if qa.reasons.is_empty() {
                        "check failed".to_string()
                    } else {
                        qa.reasons.join("; ")
                    }
                ),
                recommended_action: action.to_string(),
                payload_json: json!({
                    "deliverable_id": qa.deliverable_id,
                    "score": qa.score,
                    "verdict": qa.verdict,
                    "method_id": qa.method_id,
                    "reasons": qa.reasons,
                }),
            });
        }

        // 4. Aggregate Budget Circuit-Broken accounts
        for budget in &input.account_budgets {
            let stats = stats_map
                .entry(budget.department)
                .or_insert_with(|| DepartmentStats::empty(budget.department));
            let over_daily = budget.daily_spend_usd >= budget.daily_budget_usd;
            let over_monthly = budget.monthly_spend_usd >= budget.monthly_budget_usd;
            if budget.circuit_broken || over_daily || over_monthly {
                stats.circuit_broken_accounts += 1;
                items.push(AttentionSummary {
                    id: format!("digest:budget:{}", budget.account_id),
                    category: DigestCategory::BudgetCircuitBreak,
                    attention_kind: AttentionKind::AmbiguousAlert,
                    priority: 100,
                    department: budget.department,
                    account_id: Some(budget.account_id.clone()),
                    source_id: budget.account_id.clone(),
                    summary: format!(
                        "Budget circuit breaker tripped for account {} (daily ${:.2}/${:.2}, monthly ${:.2}/${:.2})",
                        budget.account_id,
                        budget.daily_spend_usd,
                        budget.daily_budget_usd,
                        budget.monthly_spend_usd,
                        budget.monthly_budget_usd,
                    ),
                    recommended_action:
                        "Auto-dispatch frozen; approve budget raise or wait for next window"
                            .to_string(),
                    payload_json: json!({
                        "account_id": budget.account_id,
                        "daily_spend_usd": budget.daily_spend_usd,
                        "daily_budget_usd": budget.daily_budget_usd,
                        "monthly_spend_usd": budget.monthly_spend_usd,
                        "monthly_budget_usd": budget.monthly_budget_usd,
                        "reason": budget.reason,
                    }),
                });
            }
        }

        // Deterministic sort: highest priority first, then category, then source_id
        items.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.category.cmp(&b.category))
                .then_with(|| a.source_id.cmp(&b.source_id))
                .then_with(|| a.id.cmp(&b.id))
        });

        if items.len() > self.config.max_attention_items {
            items.truncate(self.config.max_attention_items);
        }

        let department_stats: Vec<DepartmentStats> = stats_map.into_values().collect();
        let total_circuit_broken: usize = department_stats
            .iter()
            .map(|s| s.circuit_broken_accounts)
            .sum();
        let total_blocked_or_escalated: usize = department_stats
            .iter()
            .map(|s| s.blocked_tickets + s.escalated_tickets)
            .sum();
        let total_overdue_slots: usize = department_stats.iter().map(|s| s.overdue_slots).sum();
        let total_qa_failures: usize = department_stats.iter().map(|s| s.qa_failures).sum();

        let headline = format!(
            "{} attention items: {} circuit-broken accounts, {} blocked/escalated tickets, {} overdue slots, {} QA failures",
            items.len(),
            total_circuit_broken,
            total_blocked_or_escalated,
            total_overdue_slots,
            total_qa_failures
        );

        CeoDigestReport {
            generated_at_ms: now_ms,
            llm_tokens_used: 0,
            headline,
            department_stats,
            attention_items: items,
        }
    }
}

fn ticket_priority_bonus(priority: TicketPriority) -> i32 {
    match priority {
        TicketPriority::Low => 0,
        TicketPriority::Normal => 2,
        TicketPriority::High => 5,
        TicketPriority::Urgent => 8,
    }
}

/// Top-level convenience wrapper using default [`DepartmentHeadConfig`].
pub fn generate_ceo_digest(input: &DigestInput) -> CeoDigestReport {
    DepartmentHeadLoop::default().generate_ceo_digest(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_aggregates_all_signals_with_zero_llm_tokens() {
        let now = 100_000;

        let mut blocked = DeptTicket::new(
            "tk-blk",
            Department::Qa,
            Department::Ops,
            "acc-1",
            "Publish clip",
            120_000,
            50_000,
        );
        blocked.claim("ops-1", 51_000).unwrap();
        blocked.start(52_000).unwrap();
        blocked.block("platform captcha handoff", 53_000).unwrap();

        let mut rework_ticket = DeptTicket::new(
            "tk-rw",
            Department::Research,
            Department::Video,
            "acc-2",
            "Render clip",
            120_000,
            50_000,
        );
        rework_ticket.rework_count = 2;

        let overdue_slot = ContentSlot {
            id: "slot-1".into(),
            account_id: "acc-1".into(),
            department: Department::Video,
            topic_title: "Weekly AI Recap".into(),
            topic_hash: "abc123".into(),
            scheduled_at_ms: 90_000,
            deliverable_id: None,
            status: ContentSlotStatus::Planned,
        };

        let published_slot = ContentSlot {
            id: "slot-ok".into(),
            account_id: "acc-1".into(),
            department: Department::Video,
            topic_title: "Published Episode".into(),
            topic_hash: "def456".into(),
            scheduled_at_ms: 80_000,
            deliverable_id: Some("deliv-ok".into()),
            status: ContentSlotStatus::Published,
        };

        let qa_fail = QaFailureSummary {
            deliverable_id: "deliv-bad".into(),
            account_id: Some("acc-2".into()),
            department: Department::Qa,
            method_id: Some("tech-60s".into()),
            score: 48,
            verdict: QaVerdict::EscalateCeo,
            reasons: vec!["Black frame ratio exceeded".into()],
            created_at_ms: 95_000,
        };

        let budget_tripped = AccountBudgetStatus {
            account_id: "acc-3".into(),
            department: Department::Video,
            daily_spend_usd: 15.20,
            daily_budget_usd: 15.00,
            monthly_spend_usd: 120.00,
            monthly_budget_usd: 300.00,
            circuit_broken: true,
            reason: Some("daily cap reached".into()),
        };

        let report = generate_ceo_digest(&DigestInput {
            generated_at_ms: now,
            tickets: vec![blocked, rework_ticket],
            content_slots: vec![overdue_slot, published_slot],
            qa_failures: vec![qa_fail],
            account_budgets: vec![budget_tripped],
        });

        assert_eq!(report.llm_tokens_used, 0);
        assert_eq!(report.attention_items.len(), 5);
        assert_eq!(report.attention_items[0].category, DigestCategory::BudgetCircuitBreak);
        assert_eq!(report.attention_items[1].category, DigestCategory::QaEscalation);
        assert_eq!(report.attention_items[2].category, DigestCategory::TicketBlocked);
        assert_eq!(report.attention_items[3].category, DigestCategory::ReworkWatchdog);
        assert_eq!(report.attention_items[4].category, DigestCategory::ContentSlotOverdue);
        assert!(report.to_markdown().contains("Meridian CEO Digest"));
    }

    #[test]
    fn digest_includes_overdue_slot_and_deterministic_ordering() {
        let input = DigestInput {
            generated_at_ms: 50_000,
            tickets: Vec::new(),
            content_slots: vec![
                ContentSlot {
                    id: "slot-b".into(),
                    account_id: "acc-1".into(),
                    department: Department::Video,
                    topic_title: "Slot B".into(),
                    topic_hash: "h2".into(),
                    scheduled_at_ms: 40_000,
                    deliverable_id: None,
                    status: ContentSlotStatus::InProduction,
                },
                ContentSlot {
                    id: "slot-a".into(),
                    account_id: "acc-1".into(),
                    department: Department::Video,
                    topic_title: "Slot A".into(),
                    topic_hash: "h1".into(),
                    scheduled_at_ms: 40_000,
                    deliverable_id: None,
                    status: ContentSlotStatus::Planned,
                },
            ],
            qa_failures: Vec::new(),
            account_budgets: Vec::new(),
        };

        let r1 = generate_ceo_digest(&input);
        let r2 = generate_ceo_digest(&input);
        assert_eq!(r1, r2);
        assert_eq!(r1.attention_items.len(), 2);
        assert_eq!(r1.attention_items[0].source_id, "slot-a");
        assert_eq!(r1.attention_items[1].source_id, "slot-b");
    }
}
