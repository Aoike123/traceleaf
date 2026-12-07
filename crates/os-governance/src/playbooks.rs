//! Publication and audit history for unified SOPs. The full definition is
//! preserved, including templates and step fields unknown to this version.
use crate::{GateEvaluator, SopDistiller, SopMethodRecord, now_ms, roles::method_overrides};
use os_core::OsError;
use os_db::{
    DbError, OsDb, SopMethod, SopMethodVersion,
    rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior},
};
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
    if head.version < 1
        || [head.id, head.scope, head.title]
            .iter()
            .any(|s| s.trim().is_empty())
    {
        return Err(OsError::InvalidArgument(
            "SOP requires an id, scope, title and positive version".into(),
        ));
    }
    Ok(head)
}

fn steps(definition: &Value) -> Result<Vec<(&str, &Value)>, OsError> {
    let Some(value) = definition.get("steps") else {
        return Ok(Vec::new());
    };
    let list = value
        .as_array()
        .ok_or_else(|| OsError::InvalidArgument("SOP steps must be an array".into()))?;
    let mut ids = HashSet::new();
    list.iter()
        .map(|step| {
            // Distilled SOPs predating unified playbooks also used lists of step names.
            let id = step
                .get("id")
                .or_else(|| step.get("step_id"))
                .and_then(Value::as_str)
                .or_else(|| step.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| OsError::InvalidArgument("SOP step requires an id".into()))?;
            if !ids.insert(id) {
                return Err(OsError::InvalidArgument(format!("duplicate SOP step {id}")));
            }
            Ok((id, step))
        })
        .collect()
}

fn snapshot(
    method: &SopMethod,
    definition_json: String,
    changelog: &str,
    author: &str,
) -> SopMethodVersion {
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

/// A legacy method may have a head but no snapshot.
fn baseline(old: &SopMethod) -> Result<SopMethodVersion, OsError> {
    let body = SopMethodRecord::try_from(old)?.unified_definition();
    Ok(snapshot(
        old,
        body.to_string(),
        "Imported existing SOP",
        "migration",
    ))
}

fn method_on(conn: &Connection, id: &str) -> Result<Option<SopMethod>, DbError> {
    Ok(conn
        .query_row(
            "SELECT id, studio_id, title, version, method_json, gates_json, updated_at_ms
           FROM sop_methods WHERE id = ?1",
            [id],
            |row| {
                Ok(SopMethod {
                    id: row.get(0)?,
                    studio_id: row.get(1)?,
                    title: row.get(2)?,
                    version: row.get(3)?,
                    method_json: row.get(4)?,
                    gates_json: row.get(5)?,
                    updated_at_ms: row.get(6)?,
                })
            },
        )
        .optional()?)
}

fn snapshot_on(
    conn: &Connection,
    id: &str,
    number: i64,
) -> Result<Option<SopMethodVersion>, DbError> {
    Ok(conn
        .query_row(
            "SELECT version_id, method_id, version_num, definition_json, changelog, canary_state,
                created_by, created_at
           FROM sop_method_versions WHERE method_id = ?1 AND version_num = ?2",
            (id, number),
            |row| {
                Ok(SopMethodVersion {
                    version_id: row.get(0)?,
                    method_id: row.get(1)?,
                    version_num: row.get(2)?,
                    definition_json: row.get(3)?,
                    changelog: row.get(4)?,
                    canary_state: row.get(5)?,
                    created_by: row.get(6)?,
                    created_at: row.get(7)?,
                })
            },
        )
        .optional()?)
}

fn next_version(
    tx: &Transaction<'_>,
    id: &str,
    current: Option<&SopMethod>,
) -> Result<i64, OsError> {
    let latest: i64 = tx
        .query_row(
            "SELECT coalesce(max(version_num), 0) FROM sop_method_versions WHERE method_id = ?1",
            [id],
            |row| row.get(0),
        )
        .map_err(DbError::from)?;
    latest
        .max(current.map_or(0, |head| head.version))
        .checked_add(1)
        .ok_or_else(|| OsError::Conflict(format!("SOP {id} version exhausted")))
}

fn insert_snapshot(tx: &Transaction<'_>, snapshot: &SopMethodVersion) -> Result<(), DbError> {
    tx.execute(
        "INSERT INTO sop_method_versions (version_id, method_id, version_num, definition_json,
             changelog, canary_state, created_by, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        (
            &snapshot.version_id,
            &snapshot.method_id,
            snapshot.version_num,
            &snapshot.definition_json,
            &snapshot.changelog,
            &snapshot.canary_state,
            &snapshot.created_by,
            snapshot.created_at,
        ),
    )?;
    Ok(())
}

fn publish_revision_on(
    tx: &Transaction<'_>,
    definition: &Value,
    current: Option<&SopMethod>,
    next: i64,
    changelog: &str,
    created_by: &str,
) -> Result<SopMethodVersion, OsError> {
    let metadata = header(definition)?;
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
    let fields = (
        &method.id,
        &method.studio_id,
        &method.title,
        method.version,
        &method.method_json,
        &method.gates_json,
        method.updated_at_ms,
    );
    let changed = if let Some(old) = current {
        if snapshot_on(tx, &old.id, old.version)?.is_none() {
            insert_snapshot(tx, &baseline(old)?)?;
        }
        insert_snapshot(tx, &version)?;
        tx.execute(
            "UPDATE sop_methods SET studio_id = ?2, title = ?3, version = ?4,
                 method_json = ?5, gates_json = ?6, updated_at_ms = ?7 WHERE id = ?1",
            fields,
        )
        .map_err(DbError::from)?
    } else {
        let inserted = tx.execute(
            "INSERT INTO sop_methods (id, studio_id, title, version, method_json, gates_json, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            fields,
        ).map_err(DbError::from)?;
        insert_snapshot(tx, &version)?;
        inserted
    };
    if changed != 1 {
        return Err(OsError::Conflict(format!(
            "SOP {} changed during publication",
            method.id
        )));
    }
    Ok(version)
}

fn validate_publication(definition: &Value) -> Result<MethodHeader<'_>, OsError> {
    let metadata = header(definition)?;
    let steps = steps(definition)?;
    if steps.is_empty() {
        return Err(OsError::InvalidArgument(
            "a unified SOP requires at least one step".into(),
        ));
    }
    for (id, step) in steps {
        for field in ["title", "owner_role"] {
            if step
                .get(field)
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
            {
                return Err(OsError::InvalidArgument(format!(
                    "SOP step {id} requires {field}"
                )));
            }
        }
    }
    method_overrides(definition)?;
    if let Some(gates) = definition.get("gates") {
        GateEvaluator::from_value(gates.clone())?;
    }
    if SopDistiller::redact_json(definition, &[]).0 != *definition {
        return Err(OsError::InvalidArgument(
            "redact SOP credentials before publication".into(),
        ));
    }
    Ok(metadata)
}

fn write_sop_revision(
    db: &OsDb,
    publish: impl FnOnce(&Transaction<'_>) -> Result<SopMethodVersion, OsError>,
) -> Result<SopMethodVersion, OsError> {
    let revision = db.with_conn(|conn| {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let result = publish(&tx);
        if result.is_ok() {
            tx.commit()?;
        }
        Ok(result)
    })??;
    db.notify_attention_wakeup();
    Ok(revision)
}

/// Publish a reviewed edit or canary as a new immutable active revision.
/// A stale edit must be reviewed against the current version before retrying.
pub fn publish_method_version(
    db: &OsDb,
    definition: &Value,
    changelog: &str,
    created_by: &str,
) -> Result<SopMethodVersion, OsError> {
    let metadata = validate_publication(definition)?;
    write_sop_revision(db, |tx| {
        let current = method_on(tx, metadata.id)?;
        let next = next_version(tx, metadata.id, current.as_ref())?;
        // A canary may have reserved the next revision after the active head.
        let from_active = current
            .as_ref()
            .is_some_and(|old| old.version.checked_add(1) == Some(metadata.version));
        if metadata.version != next && !from_active {
            let promoting = metadata.version < next
                && current
                    .as_ref()
                    .is_some_and(|old| metadata.version > old.version)
                && snapshot_on(tx, metadata.id, metadata.version)?
                    .filter(|version| version.canary_state == "canary")
                    .map(|version| parse_stored(&version.definition_json))
                    .transpose()?
                    .is_some_and(|body| body == *definition);
            if !promoting {
                return Err(OsError::Conflict(format!(
                    "{} v{} is not the next revision",
                    metadata.id, metadata.version
                )));
            }
        }
        publish_revision_on(
            tx,
            definition,
            current.as_ref(),
            next,
            changelog,
            created_by,
        )
    })
}

fn load_version(conn: &Connection, id: &str, number: i64) -> Result<SopMethodVersion, OsError> {
    if let Some(version) = snapshot_on(conn, id, number)? {
        return Ok(version);
    }
    if let Some(head) = method_on(conn, id)?.filter(|h| h.version == number) {
        return baseline(&head);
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
    write_sop_revision(db, |tx| {
        rollback_method_version_on(tx, method_id, target_version, created_by)
    })
}

pub(crate) fn rollback_method_version_on(
    tx: &Transaction<'_>,
    method_id: &str,
    target_version: i64,
    created_by: &str,
) -> Result<SopMethodVersion, OsError> {
    let current =
        method_on(tx, method_id)?.ok_or_else(|| OsError::NotFound(format!("SOP {method_id}")))?;
    let definition = snapshot_definition(tx, method_id, target_version)?;
    let next = next_version(tx, method_id, Some(&current))?;
    publish_revision_on(
        tx,
        &definition,
        Some(&current),
        next,
        &format!("Rollback to v{target_version}"),
        created_by,
    )
}

pub(crate) fn activate_method_version_on(
    tx: &Transaction<'_>,
    method_id: &str,
    target_version: i64,
    created_by: &str,
) -> Result<(), OsError> {
    let current =
        method_on(tx, method_id)?.ok_or_else(|| OsError::NotFound(format!("SOP {method_id}")))?;
    if target_version == current.version {
        return Ok(());
    }
    if target_version < current.version {
        return Err(OsError::Conflict(format!(
            "SOP {method_id} v{target_version} is older than the active version"
        )));
    }
    let definition = snapshot_definition(tx, method_id, target_version)?;
    validate_publication(&definition)?;
    let next = next_version(tx, method_id, Some(&current))?;
    publish_revision_on(
        tx,
        &definition,
        Some(&current),
        next,
        &format!("Publish v{target_version}"),
        created_by,
    )?;
    Ok(())
}

pub(crate) fn start_canary_version_on(
    tx: &Transaction<'_>,
    method_id: &str,
    target_version: i64,
    created_by: &str,
) -> Result<(), OsError> {
    if created_by.trim().is_empty() {
        return Err(OsError::InvalidArgument(
            "SOP canary requires an author".into(),
        ));
    }
    let current =
        method_on(tx, method_id)?.ok_or_else(|| OsError::NotFound(format!("SOP {method_id}")))?;
    if target_version <= current.version {
        return Err(OsError::Conflict(format!(
            "SOP {method_id} v{target_version} must be newer than active v{}",
            current.version
        )));
    }
    let target = load_version(tx, method_id, target_version)?;
    let definition = snapshot_definition(tx, method_id, target_version)?;
    validate_publication(&definition)?;
    if target.canary_state == "canary" {
        return Ok(());
    }
    let next = next_version(tx, method_id, Some(&current))?;
    let mut canary_def = definition;
    canary_def["version"] = json!(next);
    let canary_snapshot = SopMethodVersion {
        version_id: format!("{method_id}:v{next}"),
        method_id: method_id.into(),
        version_num: next,
        definition_json: canary_def.to_string(),
        changelog: format!("Canary from v{target_version}"),
        canary_state: "canary".into(),
        created_by: created_by.into(),
        created_at: now_ms(),
    };
    insert_snapshot(tx, &canary_snapshot).map_err(OsError::from)?;
    Ok(())
}

fn snapshot_definition(
    conn: &Connection,
    method_id: &str,
    target_version: i64,
) -> Result<Value, OsError> {
    let target = load_version(conn, method_id, target_version)?;
    let definition = parse_stored(&target.definition_json)?;
    if header(&definition)?.id != method_id || definition["version"] != target_version {
        return Err(OsError::Storage(format!(
            "snapshot header mismatch for {method_id} v{target_version}"
        )));
    }
    Ok(definition)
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
    db: &OsDb,
    method_id: &str,
    from: i64,
    to: i64,
) -> Result<Vec<MethodStepDiff>, OsError> {
    let (before, after) = db.with_conn(|conn| {
        let load = |number| parse_stored(&load_version(conn, method_id, number)?.definition_json);
        Ok(load(from).and_then(|before| Ok((before, load(to)?))))
    })??;
    let old_steps = steps(&before)?;
    let new_steps = steps(&after)?;
    let new_ids: HashSet<_> = new_steps.iter().map(|(id, _)| *id).collect();
    let mut common = HashMap::new();
    let mut diff = Vec::new();
    for (index, (id, step)) in old_steps.into_iter().enumerate() {
        if new_ids.contains(id) {
            common.insert(id, (common.len(), index, step));
        } else {
            diff.push(MethodStepDiff {
                step_id: id.into(),
                change: StepChange::Removed,
                before_index: Some(index),
                after_index: None,
                before: Some(step.clone()),
                after: None,
            });
        }
    }
    let mut rank = 0;
    for (index, (id, step)) in new_steps.into_iter().enumerate() {
        let (change, before_index, before) = match common.get(id) {
            Some(&(old_rank, old_index, old_step)) => {
                rank += 1;
                if old_step != step {
                    (
                        StepChange::Modified,
                        Some(old_index),
                        Some(old_step.clone()),
                    )
                } else if old_rank != rank - 1 {
                    (StepChange::Moved, Some(old_index), Some(old_step.clone()))
                } else {
                    continue;
                }
            }
            None => (StepChange::Added, None, None),
        };
        diff.push(MethodStepDiff {
            step_id: id.into(),
            change,
            before_index,
            after_index: Some(index),
            before,
            after: Some(step.clone()),
        });
    }
    Ok(diff)
}
