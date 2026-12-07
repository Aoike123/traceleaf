//! Validate gate declarations and enforce next-turn approval.

use super::{GateEvaluationRequest, GateSpec};
use crate::WorkflowGateDecision;
use os_core::OsError;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Clone, Debug, Default)]
pub struct GateEvaluator {
    gates: Vec<GateSpec>,
}

impl GateEvaluator {
    pub fn new(gates: Vec<GateSpec>) -> Result<Self, OsError> {
        validate_gate_specs(&gates)?;
        Ok(Self { gates })
    }

    pub fn empty() -> Self {
        Self { gates: Vec::new() }
    }

    /// Parse either a bare `gates.json` array or a wrapper object with a
    /// `gates` array. A single gate object and a `{ phase: gate }` map are
    /// accepted as convenience forms.
    pub fn parse(json: &str) -> Result<Self, OsError> {
        let value: Value = serde_json::from_str(json)
            .map_err(|error| OsError::InvalidArgument(format!("GATES_SCHEMA: {error}")))?;
        Self::from_value(value)
    }

    pub fn from_json(json: &str) -> Result<Self, OsError> {
        Self::parse(json)
    }

    pub fn parse_gates_json(json: &str) -> Result<Self, OsError> {
        Self::parse(json)
    }

    pub fn from_value(value: Value) -> Result<Self, OsError> {
        Self::from_value_with_fields(value).map(|(evaluator, _)| evaluator)
    }

    /// Return the validated gates together with their original extension fields.
    /// Legacy positional gate arrays carry only the three GateSpec fields.
    pub fn from_value_with_fields(
        value: Value,
    ) -> Result<(Self, Vec<serde_json::Map<String, Value>>), OsError> {
        let entries = match value {
            Value::Array(items) => items,
            Value::Object(mut map) => {
                if let Some(gates) = map.remove("gates") {
                    return Self::from_value_with_fields(gates);
                } else if map.contains_key("phase") || map.contains_key("after_step") {
                    vec![Value::Object(map)]
                } else {
                    let mut items = Vec::with_capacity(map.len());
                    for (phase, spec) in map {
                        let Value::Object(mut object) = spec else {
                            return Err(OsError::InvalidArgument(format!(
                                "GATES_SCHEMA: gate `{phase}` must be an object"
                            )));
                        };
                        if !object.contains_key("after_step") {
                            object.entry("phase").or_insert(Value::String(phase));
                        }
                        items.push(Value::Object(object));
                    }
                    items
                }
            }
            other => {
                return Err(OsError::InvalidArgument(format!(
                    "GATES_SCHEMA: expected an array or object, got {other}"
                )));
            }
        };

        let mut gates = Vec::with_capacity(entries.len());
        let mut fields = Vec::with_capacity(entries.len());
        for entry in entries {
            gates.push(
                GateSpec::deserialize(&entry)
                    .map_err(|error| OsError::InvalidArgument(format!("GATES_SCHEMA: {error}")))?,
            );
            fields.push(match entry {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            });
        }
        Ok((Self::new(gates)?, fields))
    }

    pub fn gates(&self) -> &[GateSpec] {
        &self.gates
    }

    pub fn into_gates(self) -> Vec<GateSpec> {
        self.gates
    }

    pub fn is_empty(&self) -> bool {
        self.gates.is_empty()
    }

    pub fn get(&self, phase: &str) -> Option<&GateSpec> {
        self.gates.iter().find(|gate| gate.phase == phase)
    }

    pub fn evaluate(
        &self,
        phase: &str,
        ready_turn_seq: i64,
        current_turn_seq: i64,
        available_packs: &[String],
        human_confirmed: bool,
    ) -> WorkflowGateDecision {
        match self.get(phase) {
            Some(gate) => evaluate_gate_spec(
                gate,
                ready_turn_seq,
                current_turn_seq,
                available_packs,
                human_confirmed,
            ),
            None => WorkflowGateDecision::Blocked {
                reason: format!("GATE_NOT_FOUND: no gate declared for phase `{phase}`"),
            },
        }
    }

    pub fn evaluate_gate(
        &self,
        phase: &str,
        ready_turn_seq: i64,
        current_turn_seq: i64,
        available_packs: &[String],
        human_confirmed: bool,
    ) -> WorkflowGateDecision {
        self.evaluate(
            phase,
            ready_turn_seq,
            current_turn_seq,
            available_packs,
            human_confirmed,
        )
    }

    pub fn evaluate_request(&self, request: &GateEvaluationRequest) -> WorkflowGateDecision {
        self.evaluate(
            &request.phase,
            request.ready_turn_seq,
            request.current_turn_seq,
            &request.available_packs,
            request.human_confirmed,
        )
    }

    pub fn check(
        &self,
        phase: &str,
        ready_turn_seq: i64,
        current_turn_seq: i64,
        available_packs: &[String],
        human_confirmed: bool,
    ) -> WorkflowGateDecision {
        self.evaluate(
            phase,
            ready_turn_seq,
            current_turn_seq,
            available_packs,
            human_confirmed,
        )
    }
}

pub(super) fn validate_gate_specs(gates: &[GateSpec]) -> Result<(), OsError> {
    let mut phases = HashSet::new();
    for gate in gates {
        let phase = gate.phase.trim();
        if phase.is_empty() {
            return Err(OsError::InvalidArgument(
                "GATES_SCHEMA: gate phase must not be empty".to_string(),
            ));
        }
        if !phases.insert(phase) {
            return Err(OsError::InvalidArgument(format!(
                "GATES_SCHEMA: duplicate gate phase `{phase}`"
            )));
        }

        let mut packs = HashSet::new();
        for pack in &gate.required_packs {
            let pack = pack.trim();
            if pack.is_empty() {
                return Err(OsError::InvalidArgument(format!(
                    "GATES_SCHEMA: gate `{phase}` contains an empty required pack"
                )));
            }
            if !packs.insert(pack) {
                return Err(OsError::InvalidArgument(format!(
                    "GATES_SCHEMA: gate `{phase}` repeats required pack `{pack}`"
                )));
            }
        }
    }
    Ok(())
}

fn evaluate_gate_spec(
    gate: &GateSpec,
    ready_turn_seq: i64,
    current_turn_seq: i64,
    available_packs: &[String],
    human_confirmed: bool,
) -> WorkflowGateDecision {
    // Strict anti-self-approval guard. It applies even when `human_confirmed`
    // is true: a turn cannot confirm a gate that became ready in that same
    // turn. Human-confirm gates surface an AwaitHumanConfirm decision, while
    // programmatic gates are simply Blocked until the next turn.
    if current_turn_seq <= ready_turn_seq {
        let reason = format!(
            "GATE_SELF_APPROVAL: current_turn_seq={current_turn_seq} must be greater than ready_turn_seq={ready_turn_seq}"
        );
        return if gate.human_confirm {
            WorkflowGateDecision::AwaitHumanConfirm { reason }
        } else {
            WorkflowGateDecision::Blocked { reason }
        };
    }

    let available: HashSet<&str> = available_packs.iter().map(String::as_str).collect();
    let missing: Vec<&str> = gate
        .required_packs
        .iter()
        .map(String::as_str)
        .filter(|pack| !available.contains(*pack))
        .collect();
    if !missing.is_empty() {
        return WorkflowGateDecision::Blocked {
            reason: format!(
                "GATE_MISSING_PACKS: phase `{}` is missing required packs: {}",
                gate.phase,
                missing.join(", ")
            ),
        };
    }

    if gate.human_confirm && !human_confirmed {
        return WorkflowGateDecision::AwaitHumanConfirm {
            reason: format!(
                "GATE_HUMAN_CONFIRM_REQUIRED: phase `{}` requires an explicit human confirmation after turn {}",
                gate.phase, ready_turn_seq
            ),
        };
    }

    WorkflowGateDecision::Allow
}

pub fn evaluate_gate_decision(
    gate: &GateSpec,
    ready_turn_seq: i64,
    current_turn_seq: i64,
    available_packs: &[String],
    human_confirmed: bool,
) -> WorkflowGateDecision {
    evaluate_gate_spec(
        gate,
        ready_turn_seq,
        current_turn_seq,
        available_packs,
        human_confirmed,
    )
}
