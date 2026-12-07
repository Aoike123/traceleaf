//! Deterministic MCN scheduling engine, cross-department ticket state machine,
//! zero-token Department Head Loop, Auto-QA Video Rubric gate, and SOP Canary guard.

pub mod canary;
pub mod cron;
pub mod head_loop;
pub mod qa_gate;
pub mod sqlite;
pub mod tickets;

pub use canary::{
    CanaryPolicy, CanaryRecommendation, CanaryRunSample, CanaryStatus, SopCanaryGuard,
};
pub use cron::{
    CronError, CronExpr, UtcDateTime, civil_from_days, days_from_civil, days_in_month, is_leap_year,
};
pub use head_loop::{
    AccountBudgetStatus, AttentionSummary, CeoDigestReport, ContentSlot, ContentSlotStatus,
    DepartmentHeadConfig, DepartmentHeadLoop, DepartmentStats, DigestCategory, DigestInput,
    QaFailureSummary, generate_ceo_digest,
};
pub use qa_gate::{
    QaCheckCode, QaDimensionScores, QaFailureReason, QaGateReport, QaRubricConfig, QaSeverity,
    QaVerdict, VideoQaMetrics, evaluate_qa_gate, evaluate_qa_gate_with_config,
};
pub use sqlite::{QaRun, SchedulerDispatch, SqliteScheduler, SqliteTicketStore};
pub use tickets::{
    AnalyticsCalibrationHandoff, Department, DeptTicket, HandoffEnvelope, HandoffKind,
    InMemoryTicketStore, QaReleaseHandoff, ResearchProposalHandoff, TicketError, TicketPriority,
    TicketState, TicketStore, VideoRenderHandoff, sort_tickets_by_sla,
};
