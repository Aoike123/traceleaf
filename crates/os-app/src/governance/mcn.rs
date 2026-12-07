use std::collections::{BTreeMap, HashMap};

use os_core::{OsError, time::now_ms};
use os_db::{
    Account, OsDb,
    rusqlite::{OptionalExtension, params},
};
use os_scheduler::{
    QaCheckCode, QaGateReport, QaRubricConfig, QaRun, QaVerdict, TicketState, TicketStore,
    VideoQaMetrics, sort_tickets_by_sla,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    MeridianApp,
    dto::{
        AccountView, CalendarSlot, DepartmentDigest, EvaluateQaRequest, PlaybookRun, QaArtifact,
        QaReportView, RubricItem, TicketView,
    },
    error::AppError,
};

struct CalendarRow {
    account_id: String,
    slot: CalendarSlot,
    workspace: Option<String>,
    state: Option<String>,
    phase: Option<String>,
    run_version: Option<i64>,
    run_override: Option<String>,
}

impl CalendarRow {
    fn live_run(&self) -> Result<Option<PlaybookRun>, AppError> {
        let (Some(raw), Some(method), Some(thread), Some(workspace)) = (
            &self.state,
            &self.slot.method_id,
            &self.slot.thread_id,
            &self.workspace,
        ) else {
            return Ok(None);
        };
        let parse = |raw: &str| {
            serde_json::from_str::<Value>(raw).map_err(|e| AppError::Database(e.to_string()))
        };
        let live = parse(raw)?;
        let (Some(version), Some(step)) = (live["version"].as_i64(), &self.phase) else {
            return Ok(None);
        };
        Ok(Some(PlaybookRun {
            id: thread.clone(),
            workspace_id: workspace.clone(),
            method_id: method.clone(),
            version,
            step_id: step.clone(),
            worktree_id: None,
            instruction: None,
            scope: Some(json!({"kind": "account", "id": self.account_id})),
            run_override: self
                .run_override
                .as_deref()
                .filter(|_| self.run_version == Some(version))
                .map(parse)
                .transpose()?,
        }))
    }
}

fn calendars(
    db: &OsDb,
    account: Option<&str>,
) -> Result<HashMap<String, Vec<CalendarSlot>>, AppError> {
    let rows = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT c.*, t.workspace_id, w.state_json, w.active_phase,
                r.version AS run_version, r.run_override_json
            FROM content_calendar c LEFT JOIN threads t ON t.id=c.thread_id
            LEFT JOIN workflows w ON w.workspace_id=t.workspace_id AND w.method_id=c.method_id
            LEFT JOIN playbook_runs r ON r.id=t.id AND r.method_id=c.method_id
            WHERE ?1 IS NULL OR c.account_id=?1 ORDER BY c.account_id, c.scheduled_for, c.slot_id",
        )?;
        Ok(stmt
            .query_map([account], |r| {
                Ok(CalendarRow {
                    account_id: r.get("account_id")?,
                    slot: CalendarSlot {
                        project_id: r.get("slot_id")?,
                        title: r.get("title")?,
                        scheduled_at_ms: r.get("scheduled_for")?,
                        status: r.get("status")?,
                        method_id: r.get("method_id")?,
                        thread_id: r.get("thread_id")?,
                        run: None,
                    },
                    workspace: r.get("workspace_id")?,
                    state: r.get("state_json")?,
                    phase: r.get("active_phase")?,
                    run_version: r.get("run_version")?,
                    run_override: r.get("run_override_json")?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    })?;
    let mut calendars: HashMap<String, Vec<CalendarSlot>> = HashMap::new();
    for mut row in rows {
        row.slot.run = row.live_run()?;
        calendars.entry(row.account_id).or_default().push(row.slot);
    }
    Ok(calendars)
}

fn account_view(a: Account, calendar: Vec<CalendarSlot>) -> AccountView {
    AccountView {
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
    }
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

impl MeridianApp {
    pub async fn list_accounts(&self) -> Result<Vec<AccountView>, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let accounts = os_governance::account_budgets_at(&db, now_ms())?;
            let mut calendars = calendars(&db, None)?;
            Ok(accounts
                .into_iter()
                .map(|a| {
                    let calendar = calendars.remove(&a.account_id).unwrap_or_default();
                    account_view(a, calendar)
                })
                .collect())
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list accounts failed: {e}")))?
    }

    pub async fn set_account_circuit_breaker(
        &self,
        account_id: &str,
        frozen: bool,
    ) -> Result<AccountView, AppError> {
        let db = self.db.clone();
        let aid = account_id.to_owned();
        tokio::task::spawn_blocking(move || -> Result<AccountView, AppError> {
            let account = os_governance::set_account_circuit_breaker(&db, &aid, frozen)?;
            let calendar = calendars(&db, Some(&aid))?
                .remove(&aid)
                .unwrap_or_default();
            Ok(account_view(account, calendar))
        })
        .await
        .map_err(|e| AppError::Runtime(format!("set account circuit breaker failed: {e}")))?
    }

    pub async fn list_dept_tickets(&self) -> Result<Vec<TicketView>, AppError> {
        let scheduler = self.scheduler.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<TicketView>, AppError> {
            let mut tickets = scheduler
                .tickets()
                .list_all()
                .map_err(OsError::from)?;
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
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list dept tickets failed: {e}")))?
    }

    pub async fn list_ceo_digest(&self) -> Result<Vec<DepartmentDigest>, AppError> {
        let app = self.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<DepartmentDigest>, AppError> {
            let report = app.scheduler.ceo_digest(now_ms())?;
            let tokens_by_studio: HashMap<String, (u64, u64)> = app.db.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT studio_id, COALESCE(SUM(output_tokens), 0), COALESCE(SUM(reasoning_tokens), 0)
                     FROM telemetry_llm_calls GROUP BY studio_id",
                )?;
                let mut map = HashMap::new();
                for row in stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        (
                            u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                            u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                        ),
                    ))
                })? {
                    let (studio, counts) = row?;
                    map.insert(studio, counts);
                }
                Ok(map)
            })?;

            let mut items: BTreeMap<_, Vec<_>> = BTreeMap::new();
            for item in report.attention_items {
                items.entry(item.department).or_default().push(item);
            }
            Ok(report
                .department_stats
                .into_iter()
                .map(|stats| {
                    let (output_tokens, reasoning_tokens) = tokens_by_studio
                        .get(stats.department.as_str())
                        .copied()
                        .unwrap_or((0, 0));
                    DepartmentDigest {
                        completed: stats.completed_tickets,
                        blocked: stats.blocked_tickets + stats.escalated_tickets,
                        pending: stats.open_tickets + stats.claimed_tickets + stats.in_progress_tickets,
                        output_tokens,
                        reasoning_tokens,
                        generated_at_ms: report.generated_at_ms,
                        attention_items: items.remove(&stats.department).unwrap_or_default(),
                        stats,
                    }
                })
                .collect())
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list ceo digest failed: {e}")))?
    }

    pub async fn evaluate_qa_gate(&self, request: EvaluateQaRequest) -> Result<QaReportView, AppError> {
        let app = self.clone();
        tokio::task::spawn_blocking(move || -> Result<QaReportView, AppError> {
            if request.project_id.trim().is_empty()
                || request.method_id.trim().is_empty()
                || request.version < 1
            {
                return Err(AppError::InvalidArgument(
                    "QA requires a project, method and positive version".into(),
                ));
            }
            let slot = app.db.content_slot(&request.project_id)?;
            let owner = slot.as_ref().map(|s| s.account_id.as_str());
            if request
                .account_id
                .as_deref()
                .zip(owner)
                .is_some_and(|(a, b)| a != b)
            {
                return Err(AppError::InvalidArgument(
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
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                return Ok(app
                    .scheduler
                    .record_qa(&id, &run, &metrics, now_ms())?
                    .into());
            }
            if let Some(report) = app.scheduler.latest_qa_report(&run)? {
                return Ok(report.into());
            }
            let head = app
                .db
                .sop_method(run.method_id)?
                .ok_or_else(|| AppError::NotFound(format!("SOP {}", run.method_id)))?;
            let snapshot = app
                .db
                .sop_method_version(run.method_id, run.method_version)?;
            if snapshot.is_none() && head.version != run.method_version {
                return Err(AppError::NotFound(format!(
                    "SOP {} v{}",
                    run.method_id, run.method_version
                )));
            }
            let artifact = app.db.with_conn(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT workspace_id, output_rel_path FROM telemetry_media_jobs
                         WHERE deliverable_id=?1 AND studio_id='video' AND status='completed'
                           AND (lower(substr(output_rel_path,-4)) IN ('.mp4','.mov','.mkv')
                                OR lower(substr(output_rel_path,-5))='.webm')
                           AND (?2 IS NULL OR workspace_id=(SELECT workspace_id FROM accounts WHERE account_id=?2)
                                OR workspace_id=(SELECT t.workspace_id FROM content_calendar s
                                                 JOIN threads t ON t.id=s.thread_id WHERE s.slot_id=?1))
                         ORDER BY (operation='export') DESC, coalesce(finished_at_ms,created_at_ms) DESC, job_id LIMIT 1",
                        params![run.run_id, run.account_id],
                        |r| {
                            Ok(QaArtifact {
                                workspace_id: r.get(0)?,
                                relative_path: r.get(1)?,
                            })
                        },
                    )
                    .optional()?)
            })?;
            let mut metrics = VideoQaMetrics::unmeasured(run.run_id);
            metrics.is_new_method_trial = snapshot.is_some_and(|v| v.canary_state == "canary");
            let mut view = QaReportView::from(os_scheduler::evaluate_qa_gate(&metrics));
            view.artifact = artifact;
            Ok(view)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("evaluate qa gate failed: {e}")))?
    }
}
