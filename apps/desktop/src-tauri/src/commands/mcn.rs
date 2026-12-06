use std::collections::BTreeMap;

use os_db::{Account, ContentCalendarSlot, OsDb};
use os_scheduler::{
    AttentionSummary, Department, DepartmentStats, QaCheckCode, QaGateReport, QaRubricConfig,
    QaRun, QaVerdict, TicketState, TicketStore, VideoQaMetrics, sort_tickets_by_sla,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::playbooks::PlaybookRun;
use super::{AppState, CommandError, now_ms};

#[derive(Serialize)]
pub struct AccountView {
    id: String,
    name: String,
    platform: String,
    workspace_id: Option<String>,
    tier_id: String,
    daily_spend_usd: f64,
    daily_cap_usd: f64,
    monthly_spend_usd: f64,
    monthly_cap_usd: f64,
    frozen: bool,
    circuit_reason: Option<String>,
    calendar: Vec<CalendarSlot>,
}

#[derive(Serialize)]
struct CalendarSlot {
    project_id: String,
    title: String,
    scheduled_at_ms: i64,
    status: String,
    method_id: Option<String>,
    thread_id: Option<String>,
    run: Option<PlaybookRun>,
}

fn calendar_run(
    db: &OsDb,
    slot: &ContentCalendarSlot,
) -> Result<Option<PlaybookRun>, CommandError> {
    let (Some(thread), Some(method)) = (&slot.thread_id, &slot.method_id) else {
        return Ok(None);
    };
    let Some(thread) = db.thread(thread)? else {
        return Ok(None);
    };
    let Some(workflow) = db.workflow(&thread.workspace_id)? else {
        return Ok(None);
    };
    if workflow.method_id.as_ref() != Some(method) {
        return Ok(None);
    }
    let live: Value = serde_json::from_str(&workflow.state_json)
        .map_err(|e| CommandError::Database(e.to_string()))?;
    // Older live plans have no pinned version. Expose their calendar slot without
    // attributing it to the currently published method revision.
    let (Some(version), Some(step)) = (live["version"].as_i64(), workflow.active_phase) else {
        return Ok(None);
    };
    let stored = db.with_conn(|conn| {
        Ok(conn.query_row(
        "SELECT run_override_json FROM playbook_runs WHERE id=?1 AND method_id=?2 AND version=?3",
        params![thread.id, method, version], |r| r.get::<_, Option<String>>(0),
    ).optional()?.flatten())
    })?;
    Ok(Some(PlaybookRun {
        id: thread.id,
        workspace_id: thread.workspace_id,
        method_id: method.clone(),
        version,
        step_id: step,
        worktree_id: None,
        instruction: None,
        scope: Some(json!({"kind":"account", "id":slot.account_id})),
        run_override: stored
            .map(|raw| serde_json::from_str(&raw))
            .transpose()
            .map_err(|e| CommandError::Database(e.to_string()))?,
    }))
}

pub(super) fn accounts(state: &AppState) -> Result<Vec<AccountView>, CommandError> {
    let now = now_ms();
    state
        .db
        .list_accounts(None)?
        .into_iter()
        .map(|a| {
            let current = os_governance::account_budget_at(&state.db, &a.account_id, now)?;
            account_view(&state.db, current)
        })
        .collect()
}

fn account_view(db: &OsDb, a: Account) -> Result<AccountView, CommandError> {
    let mut calendar = Vec::new();
    for slot in db.list_content_calendar(&a.account_id)? {
        let run = calendar_run(db, &slot)?;
        calendar.push(CalendarSlot {
            project_id: slot.slot_id,
            title: slot.title,
            scheduled_at_ms: slot.scheduled_for,
            status: slot.status,
            method_id: slot.method_id,
            thread_id: slot.thread_id,
            run,
        });
    }
    Ok(AccountView {
        id: a.account_id,
        name: a.name,
        platform: a.platform,
        workspace_id: a.workspace_id,
        tier_id: a
            .profile_tier
            .as_deref()
            .unwrap_or("balanced")
            .to_ascii_lowercase(),
        daily_spend_usd: a.spent_today_usd,
        daily_cap_usd: a.daily_budget_usd,
        monthly_spend_usd: a.spent_month_usd,
        monthly_cap_usd: a.monthly_budget_usd,
        frozen: a.circuit_broken,
        circuit_reason: a.circuit_reason,
        calendar,
    })
}

#[tauri::command]
pub fn set_account_circuit_breaker(
    state: tauri::State<'_, AppState>,
    account_id: String,
    frozen: bool,
) -> Result<AccountView, CommandError> {
    let account = os_governance::set_account_circuit_breaker(&state.db, &account_id, frozen)?;
    account_view(&state.db, account)
}

#[derive(Serialize)]
pub struct TicketView {
    id: String,
    from_dept: Department,
    to_dept: Department,
    account_id: Option<String>,
    title: String,
    state: &'static str,
    status: TicketState,
    priority: os_scheduler::TicketPriority,
    assigned_thread_id: Option<String>,
    payload_json: Value,
}

pub(super) fn tickets(state: &AppState) -> Result<Vec<TicketView>, CommandError> {
    let mut tickets = state
        .scheduler
        .tickets()
        .list_all()
        .map_err(os_core::OsError::from)?;
    sort_tickets_by_sla(&mut tickets, now_ms());
    Ok(tickets
        .into_iter()
        .map(|t| TicketView {
            id: t.id,
            from_dept: t.from_dept,
            to_dept: t.to_dept,
            account_id: t.account_id,
            title: t.title,
            status: t.state,
            priority: t.priority,
            assigned_thread_id: t.assigned_thread_id,
            payload_json: t.payload_json,
            state: match t.state {
                TicketState::Open => "queued",
                TicketState::Claimed | TicketState::InProgress => "active",
                TicketState::Blocked | TicketState::Escalated => "blocked",
                TicketState::Completed => "done",
            },
        })
        .collect())
}

#[derive(Serialize)]
pub struct DepartmentDigest {
    #[serde(flatten)]
    stats: DepartmentStats,
    completed: usize,
    blocked: usize,
    pending: usize,
    output_tokens: u64,
    reasoning_tokens: u64,
    generated_at_ms: i64,
    attention_items: Vec<AttentionSummary>,
}

pub(super) fn digest(state: &AppState) -> Result<Vec<DepartmentDigest>, CommandError> {
    let report = state.scheduler.ceo_digest(now_ms())?;
    let mut items: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for item in report.attention_items {
        items.entry(item.department).or_default().push(item);
    }
    Ok(report
        .department_stats
        .into_iter()
        .map(|stats| DepartmentDigest {
            completed: stats.completed_tickets,
            blocked: stats.blocked_tickets + stats.escalated_tickets,
            pending: stats.open_tickets + stats.claimed_tickets + stats.in_progress_tickets,
            output_tokens: 0,
            reasoning_tokens: 0,
            generated_at_ms: report.generated_at_ms,
            attention_items: items.remove(&stats.department).unwrap_or_default(),
            stats,
        })
        .collect())
}

#[derive(Deserialize)]
pub(super) struct EvaluateQaRequest {
    #[serde(alias = "projectId")]
    project_id: String,
    #[serde(alias = "methodId")]
    method_id: String,
    version: i64,
    metrics: Option<VideoQaMetrics>,
    #[serde(alias = "accountId")]
    account_id: Option<String>,
    #[serde(alias = "reportId")]
    report_id: Option<String>,
}

#[derive(Serialize)]
pub struct QaReportView {
    #[serde(flatten)]
    report: QaGateReport,
    threshold: u8,
    decision: &'static str,
    rubric: Vec<RubricItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact: Option<QaArtifact>,
}

#[derive(Serialize)]
struct QaArtifact {
    workspace_id: String,
    relative_path: String,
}

#[derive(Serialize)]
struct RubricItem {
    label: &'static str,
    detail: String,
    score: f64,
    maximum: u8,
    passed: bool,
}

impl From<QaGateReport> for QaReportView {
    fn from(report: QaGateReport) -> Self {
        use QaCheckCode::*;
        let s = &report.dimensions;
        let mut rubric = Vec::new();
        for (code, label, score, maximum) in [
            (ScriptHookWeak, "Script hook", s.hook_quality_pts, 20),
            (
                AudioLoudnessOutOfRange,
                "Audio loudness",
                s.audio_loudness_pts,
                15,
            ),
            (
                BlackFrameRatioExceeded,
                "Black frames",
                s.black_frame_pts,
                20,
            ),
            (
                SubtitleCoverageInsufficient,
                "Subtitle coverage",
                s.subtitle_coverage_pts,
                15,
            ),
            (
                ResolutionParityMismatch,
                "Resolution",
                s.resolution_parity_pts,
                15,
            ),
            (BannedMetadataDetected, "Metadata", s.metadata_clean_pts, 15),
            (CostBudgetExceeded, "Cost limit", 0.0, 0),
            (NewMethodTrialRequiresCeo, "Canary approval", 0.0, 0),
        ] {
            let failure = report.failure_reasons.iter().find(|r| r.code == code);
            if maximum > 0 || failure.is_some() {
                rubric.push(RubricItem {
                    label,
                    score,
                    maximum,
                    passed: failure.is_none(),
                    detail: failure
                        .map(|r| format!("{} ({} / {})", r.message, r.actual, r.expected))
                        .unwrap_or_default(),
                });
            }
        }
        Self {
            decision: if report.verdict == QaVerdict::Pass {
                "await_publish_approval"
            } else {
                "needs_review"
            },
            threshold: QaRubricConfig::default().pass_score_threshold,
            artifact: None,
            report,
            rubric,
        }
    }
}

pub(super) fn evaluate(
    state: &AppState,
    request: EvaluateQaRequest,
) -> Result<QaReportView, CommandError> {
    if request.project_id.trim().is_empty()
        || request.method_id.trim().is_empty()
        || request.version < 1
    {
        return Err(CommandError::InvalidArgument(
            "QA requires a project, method and positive version".into(),
        ));
    }
    let slot = state.db.content_slot(&request.project_id)?;
    let owner = slot.as_ref().map(|s| s.account_id.as_str());
    if request
        .account_id
        .as_deref()
        .zip(owner)
        .is_some_and(|(a, b)| a != b)
    {
        return Err(CommandError::InvalidArgument(
            "QA account differs from calendar slot".into(),
        ));
    }
    let run = QaRun {
        run_id: &request.project_id,
        account_id: request.account_id.as_deref().or(owner),
        method_id: &request.method_id,
        method_version: request.version,
    };
    if let Some(metrics) = request.metrics {
        let id = request
            .report_id
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        return Ok(state
            .scheduler
            .record_qa(&id, &run, &metrics, now_ms())?
            .into());
    }
    if let Some(report) = state.scheduler.latest_qa_report(&run)? {
        return Ok(report.into());
    }
    let head = state
        .db
        .sop_method(run.method_id)?
        .ok_or_else(|| CommandError::NotFound(format!("SOP {}", run.method_id)))?;
    let snapshot = state
        .db
        .sop_method_version(run.method_id, run.method_version)?;
    if snapshot.is_none() && head.version != run.method_version {
        return Err(CommandError::NotFound(format!(
            "SOP {} v{}",
            run.method_id, run.method_version
        )));
    }
    // Return the recorded video path for probing. Only submitted measurements
    // contribute to persisted reports and canary outcomes.
    let artifact = state.db.with_conn(|conn| Ok(conn.query_row(
        "SELECT workspace_id, output_rel_path FROM telemetry_media_jobs WHERE deliverable_id=?1 AND studio_id='video'
         AND status='completed' AND (lower(substr(output_rel_path,-4)) IN ('.mp4','.mov','.mkv')
                                    OR lower(substr(output_rel_path,-5))='.webm')
         AND (?2 IS NULL OR workspace_id=(SELECT workspace_id FROM accounts WHERE account_id=?2)
              OR workspace_id=(SELECT t.workspace_id FROM content_calendar s
                               JOIN threads t ON t.id=s.thread_id WHERE s.slot_id=?1))
         ORDER BY (operation='export') DESC, coalesce(finished_at_ms,created_at_ms) DESC, job_id LIMIT 1",
        params![run.run_id, run.account_id], |r| Ok(QaArtifact { workspace_id: r.get(0)?, relative_path: r.get(1)? }),
    ).optional()?))?;
    let mut metrics = VideoQaMetrics::unmeasured(run.run_id);
    metrics.is_new_method_trial = snapshot.is_some_and(|v| v.canary_state == "canary");
    let mut view = QaReportView::from(os_scheduler::evaluate_qa_gate(&metrics));
    view.artifact = artifact;
    Ok(view)
}
