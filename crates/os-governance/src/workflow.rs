//! Workflow live-plan validation, `gates.json` parsing, and anti-self-approval.
//!
//! A live plan is intentionally small and rolling: it must contain between 2
//! and 6 steps. Gates are stored as structured JSON and are evaluated by
//! program code, never by free-form prose. A gate that became ready in turn
//! `N` can only be approved in turn `N + 1` or later.

mod gates;
pub use gates::{GateEvaluator, evaluate_gate_decision};

use std::collections::HashSet;

use os_core::OsError;
use os_db::{
    DbError, OsDb,
    rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior},
};
use serde::{Deserialize, Serialize};

use crate::WorkflowGateDecision;
use crate::util::now_ms;

pub const MIN_LIVE_PLAN_STEPS: usize = 2;
pub const MAX_LIVE_PLAN_STEPS: usize = 6;

pub const WORKFLOW_STEP_PENDING: &str = "pending";
pub const WORKFLOW_STEP_IN_PROGRESS: &str = "in_progress";
pub const WORKFLOW_STEP_DONE: &str = "done";
pub const WORKFLOW_STEP_BLOCKED: &str = "blocked";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStep {
    pub id: String,
    pub title: String,
    pub phase: String,
    pub status: String,
}

impl WorkflowStep {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        phase: impl Into<String>,
        status: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            phase: phase.into(),
            status: status.into(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateSpec {
    #[serde(alias = "after_step")]
    pub phase: String,
    #[serde(default, alias = "programmatic_checks")]
    pub required_packs: Vec<String>,
    #[serde(default)]
    pub human_confirm: bool,
}

impl GateSpec {
    pub fn new(phase: impl Into<String>, required_packs: Vec<String>, human_confirm: bool) -> Self {
        Self {
            phase: phase.into(),
            required_packs,
            human_confirm,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowRecord {
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub studio_id: String,
    #[serde(default)]
    pub method_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    #[serde(default)]
    pub active_phase: String,
    #[serde(default)]
    pub high_water_phase: String,
    #[serde(default)]
    pub ready_turn_seq: i64,
    #[serde(default)]
    pub current_turn_seq: i64,
    #[serde(default)]
    pub steps: Vec<WorkflowStep>,
    #[serde(default)]
    pub gates: Vec<GateSpec>,
}

impl WorkflowRecord {
    pub fn validate(&self) -> Result<(), OsError> {
        validate_workflow_record(self)
    }
}

/// The persisted live plan and its gate definitions share one representation.
pub type LivePlan = WorkflowRecord;
pub type WorkflowState = WorkflowRecord;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GateEvaluationRequest {
    pub phase: String,
    pub ready_turn_seq: i64,
    pub current_turn_seq: i64,
    pub available_packs: Vec<String>,
    pub human_confirmed: bool,
}

impl GateEvaluationRequest {
    pub fn new(
        phase: impl Into<String>,
        ready_turn_seq: i64,
        current_turn_seq: i64,
        available_packs: Vec<String>,
        human_confirmed: bool,
    ) -> Self {
        Self {
            phase: phase.into(),
            ready_turn_seq,
            current_turn_seq,
            available_packs,
            human_confirmed,
        }
    }
}

/// Validate the rolling live plan: 2-6 steps, unique non-empty ids, non-empty
/// titles/phases, and a known status.
pub fn validate_live_plan(steps: &[WorkflowStep]) -> Result<(), OsError> {
    if !(MIN_LIVE_PLAN_STEPS..=MAX_LIVE_PLAN_STEPS).contains(&steps.len()) {
        return Err(OsError::InvalidArgument(format!(
            "LIVE_PLAN_STEP_COUNT: expected {MIN_LIVE_PLAN_STEPS}-{MAX_LIVE_PLAN_STEPS} steps, got {}",
            steps.len()
        )));
    }

    let mut ids = HashSet::new();
    for (index, step) in steps.iter().enumerate() {
        let id = step.id.trim();
        if id.is_empty() {
            return Err(OsError::InvalidArgument(format!(
                "LIVE_PLAN_STEP_ID: step {index} has an empty id"
            )));
        }
        if !ids.insert(id) {
            return Err(OsError::InvalidArgument(format!(
                "LIVE_PLAN_STEP_ID: duplicate step id `{id}`"
            )));
        }
        if step.title.trim().is_empty() {
            return Err(OsError::InvalidArgument(format!(
                "LIVE_PLAN_STEP_TITLE: step `{id}` has an empty title"
            )));
        }
        if step.phase.trim().is_empty() {
            return Err(OsError::InvalidArgument(format!(
                "LIVE_PLAN_STEP_PHASE: step `{id}` has an empty phase"
            )));
        }
        let status_is_valid = step.status == WORKFLOW_STEP_PENDING
            || step.status == WORKFLOW_STEP_IN_PROGRESS
            || step.status == WORKFLOW_STEP_DONE
            || step.status == WORKFLOW_STEP_BLOCKED;
        if !status_is_valid {
            return Err(OsError::InvalidArgument(format!(
                "LIVE_PLAN_STEP_STATUS: step `{id}` has invalid status `{}`",
                step.status
            )));
        }
    }

    Ok(())
}

pub fn validate_workflow_record(record: &WorkflowRecord) -> Result<(), OsError> {
    if record.workspace_id.trim().is_empty() {
        return Err(OsError::InvalidArgument(
            "WORKFLOW_WORKSPACE_ID: workspace_id must not be empty".to_string(),
        ));
    }
    if record.studio_id.trim().is_empty() {
        return Err(OsError::InvalidArgument(
            "WORKFLOW_STUDIO_ID: studio_id must not be empty".to_string(),
        ));
    }
    if record.ready_turn_seq < 0 || record.current_turn_seq < 0 {
        return Err(OsError::InvalidArgument(
            "WORKFLOW_TURN_SEQ: turn sequences must be non-negative".to_string(),
        ));
    }
    if record.version.is_some_and(|version| version < 1) {
        return Err(OsError::InvalidArgument(
            "WORKFLOW_VERSION: version must be positive".to_string(),
        ));
    }
    validate_live_plan(&record.steps)?;
    gates::validate_gate_specs(&record.gates)?;
    Ok(())
}

const SELECT_WORKFLOW_SQL: &str = r#"
SELECT studio_id, method_id, method_version, active_phase, high_water_phase, state_json
  FROM workflows
 WHERE workspace_id = ?1
"#;

const UPSERT_WORKFLOW_SQL: &str = r#"
INSERT INTO workflows
    (workspace_id, studio_id, method_id, method_version, active_phase, high_water_phase, state_json, updated_at_ms)
VALUES
    (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
ON CONFLICT(workspace_id) DO UPDATE SET
    studio_id = excluded.studio_id,
    method_id = excluded.method_id,
    method_version = excluded.method_version,
    active_phase = excluded.active_phase,
    high_water_phase = excluded.high_water_phase,
    state_json = excluded.state_json,
    updated_at_ms = excluded.updated_at_ms
"#;

#[derive(Clone)]
pub struct WorkflowEngine {
    db: OsDb,
}

impl WorkflowEngine {
    pub fn new(db: OsDb) -> Self {
        Self { db }
    }

    pub fn open(db: OsDb) -> Self {
        Self::new(db)
    }

    pub fn db(&self) -> &OsDb {
        &self.db
    }

    pub fn validate_live_plan(steps: &[WorkflowStep]) -> Result<(), OsError> {
        crate::workflow::validate_live_plan(steps)
    }

    pub fn validate_plan(&self, steps: &[WorkflowStep]) -> Result<(), OsError> {
        validate_live_plan(steps)
    }

    pub fn validate_record(&self, record: &WorkflowRecord) -> Result<(), OsError> {
        validate_workflow_record(record)
    }

    fn write<T>(
        &self,
        action: impl FnOnce(&Connection) -> Result<T, OsError>,
    ) -> Result<T, OsError> {
        self.db.with_conn(|conn| {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let result = action(&tx);
            if result.is_ok() {
                tx.commit()?;
            }
            Ok(result)
        })?
    }

    fn save_on(conn: &Connection, record: &WorkflowRecord) -> Result<(), OsError> {
        validate_workflow_record(record)?;

        let state_json = serde_json::to_string(record)
            .map_err(|error| OsError::InvalidArgument(format!("WORKFLOW_STATE: {error}")))?;
        let active_phase = if record.active_phase.is_empty() {
            None
        } else {
            Some(record.active_phase.as_str())
        };
        let high_water_phase = if record.high_water_phase.is_empty() {
            None
        } else {
            Some(record.high_water_phase.as_str())
        };
        let updated_at_ms = now_ms();

        conn.execute(
            UPSERT_WORKFLOW_SQL,
            (
                record.workspace_id.as_str(),
                record.studio_id.as_str(),
                record.method_id.as_deref(),
                record.version,
                active_phase,
                high_water_phase,
                state_json.as_str(),
                updated_at_ms,
            ),
        )
        .map_err(DbError::from)?;

        Ok(())
    }

    pub fn save_workflow(&self, record: &WorkflowRecord) -> Result<(), OsError> {
        self.write(|conn| {
            let mut record = record.clone();
            if let Some(current) = Self::load_on(conn, &record.workspace_id)? {
                record.ready_turn_seq = record.ready_turn_seq.max(current.ready_turn_seq);
            }
            Self::save_on(conn, &record)
        })
    }

    pub fn upsert_workflow(&self, record: &WorkflowRecord) -> Result<(), OsError> {
        self.save_workflow(record)
    }

    pub fn save(&self, record: &WorkflowRecord) -> Result<(), OsError> {
        self.save_workflow(record)
    }

    pub fn load(&self, workspace_id: &str) -> Result<Option<WorkflowRecord>, OsError> {
        self.load_workflow(workspace_id)
    }

    pub fn load_workflow(&self, workspace_id: &str) -> Result<Option<WorkflowRecord>, OsError> {
        self.db
            .with_conn(|conn| Ok(Self::load_on(conn, workspace_id)))?
    }

    fn load_on(conn: &Connection, workspace_id: &str) -> Result<Option<WorkflowRecord>, OsError> {
        if workspace_id.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "workspace_id must not be empty".to_string(),
            ));
        }

        let stored = conn
            .query_row(SELECT_WORKFLOW_SQL, (workspace_id,), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })
            .optional()
            .map_err(DbError::from)?;

        let Some((
            studio_id,
            method_id,
            method_version,
            active_phase,
            high_water_phase,
            state_json,
        )) = stored
        else {
            return Ok(None);
        };

        let mut record: WorkflowRecord = serde_json::from_str(&state_json).map_err(|error| {
            OsError::Storage(format!(
                "WORKFLOW_STATE_CORRUPT: workspace `{workspace_id}`: {error}"
            ))
        })?;
        record.workspace_id = workspace_id.to_string();
        record.studio_id = studio_id;
        record.method_id = method_id;
        record.version = method_version.or(record.version);
        if let Some(active_phase) = active_phase {
            record.active_phase = active_phase;
        }
        if let Some(high_water_phase) = high_water_phase {
            record.high_water_phase = high_water_phase;
        }

        Ok(Some(record))
    }

    pub fn get_workflow(&self, workspace_id: &str) -> Result<Option<WorkflowRecord>, OsError> {
        self.load_workflow(workspace_id)
    }

    pub fn delete_workflow(&self, workspace_id: &str) -> Result<bool, OsError> {
        self.write(|conn| {
            let changed = conn
                .execute(
                    "DELETE FROM workflows WHERE workspace_id = ?1",
                    (workspace_id,),
                )
                .map_err(DbError::from)?;
            Ok(changed > 0)
        })
    }

    fn update_workflow(
        &self,
        workspace_id: &str,
        change: impl FnOnce(&mut WorkflowRecord),
    ) -> Result<WorkflowRecord, OsError> {
        self.write(|conn| {
            let mut record = Self::load_on(conn, workspace_id)?.ok_or_else(|| {
                OsError::NotFound(format!("WORKFLOW_NOT_FOUND: workspace `{workspace_id}`"))
            })?;
            change(&mut record);
            Self::save_on(conn, &record)?;
            Ok(record)
        })
    }

    pub fn advance_turn(&self, workspace_id: &str) -> Result<WorkflowRecord, OsError> {
        self.update_workflow(workspace_id, |record| {
            record.current_turn_seq = record.current_turn_seq.saturating_add(1);
        })
    }

    pub fn begin_next_turn(&self, workspace_id: &str) -> Result<WorkflowRecord, OsError> {
        self.advance_turn(workspace_id)
    }

    pub fn next_turn(&self, workspace_id: &str) -> Result<WorkflowRecord, OsError> {
        self.advance_turn(workspace_id)
    }

    pub fn roll_live_plan(
        &self,
        workspace_id: &str,
        steps: Vec<WorkflowStep>,
    ) -> Result<WorkflowRecord, OsError> {
        validate_live_plan(&steps)?;
        self.update_workflow(workspace_id, |record| record.steps = steps)
    }

    pub fn mark_gate_ready(
        &self,
        workspace_id: &str,
        ready_turn_seq: i64,
    ) -> Result<WorkflowRecord, OsError> {
        if ready_turn_seq < 0 {
            return Err(OsError::InvalidArgument(
                "WORKFLOW_TURN_SEQ: ready_turn_seq must be non-negative".to_string(),
            ));
        }
        self.update_workflow(workspace_id, |record| {
            record.ready_turn_seq = record.ready_turn_seq.max(ready_turn_seq);
        })
    }

    pub fn gate_evaluator(&self, workspace_id: &str) -> Result<Option<GateEvaluator>, OsError> {
        let Some(record) = self.load_workflow(workspace_id)? else {
            return Ok(None);
        };
        Ok(Some(GateEvaluator::new(record.gates)?))
    }

    pub fn evaluate_gate(
        &self,
        workspace_id: &str,
        phase: &str,
        available_packs: &[String],
        human_confirmed: bool,
    ) -> Result<WorkflowGateDecision, OsError> {
        let record = self.load_workflow(workspace_id)?.ok_or_else(|| {
            OsError::NotFound(format!("WORKFLOW_NOT_FOUND: workspace `{workspace_id}`"))
        })?;
        Self::evaluate_record_gate(&record, phase, available_packs, human_confirmed)
    }

    pub fn evaluate_record_gate(
        record: &WorkflowRecord,
        phase: &str,
        available_packs: &[String],
        human_confirmed: bool,
    ) -> Result<WorkflowGateDecision, OsError> {
        gates::validate_gate_specs(&record.gates)?;
        let decision = match record.gates.iter().find(|gate| gate.phase == phase) {
            Some(gate) => evaluate_gate_decision(
                gate,
                record.ready_turn_seq,
                record.current_turn_seq,
                available_packs,
                human_confirmed,
            ),
            None => WorkflowGateDecision::Blocked {
                reason: format!("GATE_NOT_FOUND: no gate declared for phase `{phase}`"),
            },
        };
        Ok(decision)
    }
}
