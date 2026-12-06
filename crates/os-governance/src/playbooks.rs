//! Publication and audit history for unified SOPs. The full definition is
//! preserved, including templates and step fields unknown to this version.
use crate::{GateEvaluator, SopDistiller, SopMethodRecord, now_ms, roles::method_overrides};
use os_core::OsError;
use os_db::{OsDb, SopMethod, SopMethodVersion};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Database initialization also installs these defaults for existing DAO clients.
pub fn seed_playbook_defaults(db: &OsDb) -> Result<(), OsError> {
    Ok(db.seed_playbook_defaults()?)
}

#[derive(Deserialize)]
struct MethodHeader<'a> {
    id: &'a str,
    scope: &'a str,
    title: &'a str,
    version: i64,
}

fn header(definition: &Value) -> Result<MethodHeader<'_>, OsError> {
    let head = MethodHeader::deserialize(definition)
        .map_err(|e| OsError::InvalidArgument(format!("invalid SOP header: {e}")))?;
    if head.version < 1 || [head.id, head.scope, head.title].iter().any(|s| s.trim().is_empty()) {
        return Err(OsError::InvalidArgument("SOP requires an id, scope, title and positive version".into()));
    }
    Ok(head)
}

fn steps(definition: &Value) -> Result<Vec<(&str, &Value)>, OsError> {
    let Some(value) = definition.get("steps") else { return Ok(Vec::new()) };
    let list = value.as_array().ok_or_else(|| OsError::InvalidArgument("SOP steps must be an array".into()))?;
    let mut ids = HashSet::new();
    list.iter().map(|step| {
        // Distilled SOPs predating unified playbooks also used lists of step names.
        let id = step.get("id").or_else(|| step.get("step_id")).and_then(Value::as_str)
            .or_else(|| step.as_str()).filter(|s| !s.trim().is_empty())
            .ok_or_else(|| OsError::InvalidArgument("SOP step requires an id".into()))?;
        if !ids.insert(id) {
            return Err(OsError::InvalidArgument(format!("duplicate SOP step {id}")));
        }
        Ok((id, step))
    }).collect()
}

fn snapshot(method: &SopMethod, definition_json: String, changelog: &str, author: &str) -> SopMethodVersion {
    SopMethodVersion {
        version_id: format!("{}:v{}", method.id, method.version),
        method_id: method.id.clone(),
        version_num: method.version,
        definition_json,
        changelog: changelog.into(),
        canary_state: "active".into(),
        created_by: author.into(),
        created_at: method.updated_at_ms,
    }
}

fn parse_stored(raw: &str) -> Result<Value, OsError> {
    serde_json::from_str(raw).map_err(|e| OsError::Storage(format!("invalid stored SOP JSON: {e}")))
}

/// A method from migration 0001 kept its header and gates in separate columns.
fn baseline(db: &OsDb, old: &SopMethod) -> Result<SopMethodVersion, OsError> {
    if let Some(version) = db.sop_method_version(&old.id, old.version)? {
        return Ok(version);
    }
    let body = SopMethodRecord::try_from(old)?.unified_definition();
    Ok(snapshot(old, body.to_string(), "Imported existing SOP", "migration"))
}

fn publish(
    db: &OsDb,
    definition: &Value,
    current: Option<&SopMethod>,
    changelog: &str,
    created_by: &str,
) -> Result<SopMethodVersion, OsError> {
    let metadata = header(definition)?;
    let next = db.next_sop_method_version(metadata.id)?;
    // A reviewed edit may name the next revision of the active head, which
    // a canary has since occupied. Preserve the trial and publish a fresh snapshot.
    let from_active =
        current.is_some_and(|old| old.version.checked_add(1) == Some(metadata.version));
    let promoting =
        if metadata.version < next && current.is_some_and(|old| metadata.version > old.version) {
            db.sop_method_version(metadata.id, metadata.version)?
                .filter(|v| v.canary_state == "canary")
                .map(|v| parse_stored(&v.definition_json))
                .transpose()?
                .is_some_and(|body| body == *definition)
        } else {
            false
        };
    if metadata.version != next && !from_active && !promoting {
        return Err(OsError::Conflict(format!(
            "{} v{} is not the next revision",
            metadata.id, metadata.version
        )));
    }
    if created_by.trim().is_empty() {
        return Err(OsError::InvalidArgument(
            "SOP publication requires an author".into(),
        ));
    }
    let mut published = definition.clone();
    published["version"] = json!(next);
    let method = SopMethod {
        id: metadata.id.into(),
        studio_id: metadata.scope.into(),
        title: metadata.title.into(),
        version: next,
        method_json: published.to_string(),
        gates_json: definition
            .get("gates")
            .map_or_else(|| "[]".into(), Value::to_string),
        updated_at_ms: now_ms(),
    };
    let version = snapshot(&method, method.method_json.clone(), changelog, created_by);
    let prior = current.map(|old| baseline(db, old)).transpose()?;
    if !db.commit_sop_method_version(&method, &version, current.zip(prior.as_ref()))? {
        return Err(OsError::Conflict(format!(
            "SOP {} changed during publication",
            method.id
        )));
    }
    Ok(version)
}

/// Publish a reviewed edit or canary as a new immutable active revision.
/// A stale edit must be reviewed against the current version before retrying.
pub fn publish_method_version(
    db: &OsDb, definition: &Value, changelog: &str, created_by: &str,
) -> Result<SopMethodVersion, OsError> {
    let metadata = header(definition)?;
    let steps = steps(definition)?;
    if steps.is_empty() {
        return Err(OsError::InvalidArgument("a unified SOP requires at least one step".into()));
    }
    for (id, step) in steps {
        for field in ["title", "owner_role"] {
            if step.get(field).and_then(Value::as_str).is_none_or(|s| s.trim().is_empty()) {
                return Err(OsError::InvalidArgument(format!("SOP step {id} requires {field}")));
            }
        }
    }
    method_overrides(definition)?;
    if let Some(gates) = definition.get("gates") {
        GateEvaluator::from_value(gates.clone())?;
    }
    if SopDistiller::redact_json(definition, &[]).0 != *definition {
        return Err(OsError::InvalidArgument("redact SOP credentials before publication".into()));
    }
    let current = db.sop_method(metadata.id)?;
    publish(db, definition, current.as_ref(), changelog, created_by)
}

fn load_version(db: &OsDb, id: &str, number: i64) -> Result<SopMethodVersion, OsError> {
    if let Some(version) = db.sop_method_version(id, number)? {
        return Ok(version);
    }
    if let Some(head) = db.sop_method(id)?.filter(|h| h.version == number) {
        return baseline(db, &head);
    }
    Err(OsError::NotFound(format!("SOP {id} v{number}")))
}

/// Restore the selected definition, title, scope and gates as a new publication.
pub fn rollback_method_version(
    db: &OsDb,
    method_id: &str,
    target_version: i64,
    created_by: &str,
) -> Result<SopMethodVersion, OsError> {
    let current = db
        .sop_method(method_id)?
        .ok_or_else(|| OsError::NotFound(format!("SOP {method_id}")))?;
    let target = load_version(db, method_id, target_version)?;
    let mut definition = parse_stored(&target.definition_json)?;
    if header(&definition)?.id != method_id || definition["version"] != target_version {
        return Err(OsError::Storage(format!(
            "snapshot header mismatch for {method_id} v{target_version}"
        )));
    }
    let next = db.next_sop_method_version(method_id)?;
    definition["version"] = json!(next);
    publish(
        db,
        &definition,
        Some(&current),
        &format!("Rollback to v{target_version}"),
        created_by,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepChange {
    Added,
    Removed,
    Modified,
    Moved,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MethodStepDiff {
    pub step_id: String,
    pub change: StepChange,
    pub before_index: Option<usize>,
    pub after_index: Option<usize>,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

/// Compare by stable step id. Inserting or removing a step does not turn the
/// following unchanged steps into moves. Indexes refer to the actual versions.
pub fn diff_method_versions(
    db: &OsDb, method_id: &str, from: i64, to: i64,
) -> Result<Vec<MethodStepDiff>, OsError> {
    let before = parse_stored(&load_version(db, method_id, from)?.definition_json)?;
    let after = parse_stored(&load_version(db, method_id, to)?.definition_json)?;
    let old_steps = steps(&before)?;
    let new_steps = steps(&after)?;
    let new_ids: HashSet<_> = new_steps.iter().map(|(id, _)| *id).collect();
    let mut common = HashMap::new();
    let mut diff = Vec::new();
    for (index, (id, step)) in old_steps.into_iter().enumerate() {
        if new_ids.contains(id) {
            common.insert(id, (common.len(), index, step));
        } else {
            diff.push(MethodStepDiff { step_id: id.into(), change: StepChange::Removed,
                before_index: Some(index), after_index: None, before: Some(step.clone()), after: None });
        }
    }
    let mut rank = 0;
    for (index, (id, step)) in new_steps.into_iter().enumerate() {
        let (change, before_index, before) = match common.get(id) {
            Some(&(old_rank, old_index, old_step)) => {
                rank += 1;
                if old_step != step {
                    (StepChange::Modified, Some(old_index), Some(old_step.clone()))
                } else if old_rank != rank - 1 {
                    (StepChange::Moved, Some(old_index), Some(old_step.clone()))
                } else {
                    continue;
                }
            }
            None => (StepChange::Added, None, None),
        };
        diff.push(MethodStepDiff { step_id: id.into(), change, before_index,
            after_index: Some(index), before, after: Some(step.clone()) });
    }
    Ok(diff)
}
