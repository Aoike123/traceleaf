//! SOP distillation: stream redaction, structured line-level diff preview, and
//! a two-phase prepare/commit flow backed by `sop_methods`.
//!
//! Nothing reaches SQLite before `prepare` has run `RedactionDfa` over the
//! template body and every string value in the method/gates JSON. The returned
//! `SopCommitPreview` is the reviewable diff; `commit` persists only the
//! sanitized draft.

use os_core::{OsError, RedactionDfa, mask_secret};
use os_db::OsDb;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::util::now_ms;

const UPSERT_SOP_SQL: &str = r#"
INSERT INTO sop_methods
    (id, studio_id, title, version, method_json, gates_json, updated_at_ms)
VALUES
    (?1, ?2, ?3, ?4, ?5, ?6, ?7)
ON CONFLICT(id) DO UPDATE SET
    studio_id = excluded.studio_id,
    title = excluded.title,
    version = excluded.version,
    method_json = excluded.method_json,
    gates_json = excluded.gates_json,
    updated_at_ms = excluded.updated_at_ms
"#;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedText {
    pub text: String,
    pub redactions: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SopDraft {
    pub id: String,
    pub studio_id: String,
    pub title: String,
    pub version: i64,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub method_json: Value,
    #[serde(default)]
    pub gates_json: Value,
    /// Optional review baseline. When omitted, `prepare` loads the previously
    /// committed method body from `sop_methods`.
    #[serde(default)]
    pub base_content: Option<String>,
}

impl Default for SopDraft {
    fn default() -> Self {
        Self {
            id: String::new(),
            studio_id: String::new(),
            title: String::new(),
            version: 1,
            content: String::new(),
            method_json: json!({}),
            gates_json: json!([]),
            base_content: None,
        }
    }
}

impl SopDraft {
    pub fn new(
        id: impl Into<String>,
        studio_id: impl Into<String>,
        title: impl Into<String>,
        version: i64,
        content: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            studio_id: studio_id.into(),
            title: title.into(),
            version,
            content: content.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SopMethodRecord {
    pub id: String,
    pub studio_id: String,
    pub title: String,
    pub version: i64,
    pub method_json: Value,
    pub gates_json: Value,
    pub updated_at_ms: i64,
}

/// UI/contract-facing name for a distilled SOP method.
pub type SopMethod = SopMethodRecord;

impl SopMethodRecord {
    pub fn content(&self) -> &str {
        self.method_json
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    pub fn content_opt(&self) -> Option<&str> {
        self.method_json.get("content").and_then(Value::as_str)
    }

    pub fn redactions_count(&self) -> usize {
        self.method_json
            .get("redactions_count")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SopLineChange {
    Added,
    Removed,
    Modified,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SopLineDiff {
    /// Primary line number: the new-file line for Added/Modified, the
    /// old-file line for Removed.
    pub line_no: usize,
    pub old_line_no: Option<usize>,
    pub new_line_no: Option<usize>,
    pub change: SopLineChange,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SopDiffSummary {
    pub changes: Vec<SopLineDiff>,
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
    pub unchanged: usize,
    pub redactions_count: usize,
}

impl SopDiffSummary {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    pub fn total_changes(&self) -> usize {
        self.added + self.removed + self.modified
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SopCommitPreview {
    pub sanitized: SopDraft,
    pub diff: SopDiffSummary,
    pub redactions_count: usize,
}

impl SopCommitPreview {
    pub fn redacted_content(&self) -> &str {
        &self.sanitized.content
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SopCommitResult {
    pub method: SopMethodRecord,
    pub diff: SopDiffSummary,
}

#[derive(Clone)]
pub struct SopDistiller {
    db: OsDb,
}

fn credential_field(key: &str) -> bool {
    let name = key.to_ascii_lowercase().replace(['-', '_'], "");
    matches!(
        name.as_str(),
        "accesstoken"
            | "refreshtoken"
            | "idtoken"
            | "sessiontoken"
            | "authtoken"
            | "apitoken"
            | "bearertoken"
            | "oauthtoken"
            | "xauthtoken"
            | "awssessiontoken"
            | "token"
            | "apikey"
            | "xapikey"
            | "secret"
            | "secretkey"
            | "clientsecret"
            | "secretaccesskey"
            | "awssecretaccesskey"
            | "password"
            | "passwd"
            | "passphrase"
            | "authorization"
            | "proxyauthorization"
            | "cookie"
            | "sessioncookie"
            | "setcookie"
            | "privatekey"
    )
}

// A credential can also be quoted in the review text or repeated in another
// JSON field. Include its literal in the same redactor used on the diff.
fn collect_credential_literals(value: &Value, secrets: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if credential_field(key)
                    && let Some(secret) = value.as_str()
                {
                    if !secret.is_empty() && !secrets.iter().any(|s| s == secret) {
                        secrets.push(secret.to_owned());
                    }
                } else {
                    collect_credential_literals(value, secrets);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_credential_literals(item, secrets);
            }
        }
        _ => {}
    }
}

impl SopDistiller {
    pub fn new(db: OsDb) -> Self {
        Self { db }
    }

    pub fn open(db: OsDb) -> Self {
        Self::new(db)
    }

    pub fn db(&self) -> &OsDb {
        &self.db
    }

    /// Redact known secrets using the same streaming DFA as the runtime
    /// redactor. Secrets shorter than six bytes are filtered by
    /// `RedactionDfa::new`, so they receive a direct `mask_secret` fallback.
    pub fn redact_text(text: &str, secrets: &[String]) -> RedactedText {
        let mut redactions = 0usize;
        for secret in secrets {
            if !secret.is_empty() {
                redactions += text.matches(secret.as_str()).count();
            }
        }

        let mut normalized: Vec<String> = secrets
            .iter()
            .filter(|secret| !secret.is_empty())
            .cloned()
            .collect();
        normalized.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        normalized.dedup();

        let mut dfa = RedactionDfa::new(normalized.into_iter().map(Into::into).collect());
        let mut redacted = dfa.push_chunk(text);
        redacted.push_str(&dfa.flush());

        for secret in secrets
            .iter()
            .filter(|secret| !secret.is_empty() && secret.len() < 6)
        {
            if redacted.contains(secret.as_str()) {
                redacted = redacted.replace(secret.as_str(), &mask_secret(secret));
            }
        }

        RedactedText {
            text: redacted,
            redactions,
        }
    }

    pub fn redact_json(value: &Value, secrets: &[String]) -> (Value, usize) {
        match value {
            Value::String(text) => {
                let redacted = Self::redact_text(text, secrets);
                (Value::String(redacted.text), redacted.redactions)
            }
            Value::Array(items) => {
                let mut redacted_items = Vec::with_capacity(items.len());
                let mut redactions = 0usize;
                for item in items {
                    let (redacted, count) = Self::redact_json(item, secrets);
                    redacted_items.push(redacted);
                    redactions += count;
                }
                (Value::Array(redacted_items), redactions)
            }
            Value::Object(map) => {
                let mut redacted_map = serde_json::Map::new();
                let mut redactions = 0usize;
                for (key, item) in map {
                    let redacted_key = Self::redact_text(key, secrets);
                    let key_redactions = redacted_key.redactions;
                    let (redacted, count) = if credential_field(key) {
                        (Value::String("****".into()), 1)
                    } else {
                        Self::redact_json(item, secrets)
                    };
                    redacted_map.insert(redacted_key.text, redacted);
                    redactions += key_redactions + count;
                }
                (Value::Object(redacted_map), redactions)
            }
            other => (other.clone(), 0),
        }
    }

    pub fn diff_lines(before: &str, after: &str) -> Vec<SopLineDiff> {
        diff_line_changes(before, after).0
    }

    pub fn diff_summary(before: &str, after: &str, redactions_count: usize) -> SopDiffSummary {
        let (changes, unchanged) = diff_line_changes(before, after);
        SopDiffSummary::from_changes(changes, unchanged, redactions_count)
    }

    /// Build the reviewable redacted preview. This is intentionally separate
    /// from `commit` so callers can show the structured line diff before the
    /// method is written.
    pub fn prepare(
        &self,
        draft: SopDraft,
        known_secrets: &[String],
    ) -> Result<SopCommitPreview, OsError> {
        validate_sop_draft(&draft)?;

        let base_raw = match draft.base_content.as_ref() {
            Some(base) => base.to_string(),
            None => self
                .load_method(&draft.id)?
                .map(|method| method.content().to_string())
                .unwrap_or_default(),
        };

        let SopDraft {
            id,
            studio_id,
            title,
            version,
            content,
            method_json,
            gates_json,
            ..
        } = draft;

        let mut secrets = known_secrets.to_vec();
        collect_credential_literals(&method_json, &mut secrets);
        collect_credential_literals(&gates_json, &mut secrets);
        let title = Self::redact_text(&title, &secrets);
        let content = Self::redact_text(&content, &secrets);
        let base = Self::redact_text(&base_raw, &secrets).text;

        let method_input = if method_json.is_null() {
            json!({})
        } else {
            method_json
        };
        let (mut method_json, method_redactions) = Self::redact_json(&method_input, &secrets);

        let gates_input = if gates_json.is_null() {
            json!([])
        } else {
            gates_json
        };
        let (gates_json, gates_redactions) = Self::redact_json(&gates_input, &secrets);

        let redactions_count =
            title.redactions + content.redactions + method_redactions + gates_redactions;

        if !method_json.is_object() {
            method_json = json!({ "template": method_json });
        }
        if let Value::Object(map) = &mut method_json {
            map.insert("content".to_string(), Value::String(content.text.clone()));
            map.insert("redactions_count".to_string(), json!(redactions_count));
        }

        let diff = Self::diff_summary(&base, &content.text, redactions_count);
        let sanitized = SopDraft {
            id,
            studio_id,
            title: title.text,
            version,
            content: content.text,
            method_json,
            gates_json,
            base_content: Some(base),
        };

        Ok(SopCommitPreview {
            sanitized,
            diff,
            redactions_count,
        })
    }

    pub fn preview(
        &self,
        draft: SopDraft,
        known_secrets: &[String],
    ) -> Result<SopCommitPreview, OsError> {
        self.prepare(draft, known_secrets)
    }

    pub fn distill(
        &self,
        draft: SopDraft,
        known_secrets: &[String],
    ) -> Result<SopCommitPreview, OsError> {
        self.prepare(draft, known_secrets)
    }

    pub fn commit(&self, preview: &SopCommitPreview) -> Result<SopMethodRecord, OsError> {
        validate_sop_draft(&preview.sanitized)?;

        // Previews are public and serializable. An older preview may still
        // contain a credential field that was never masked for review.
        for value in [
            &preview.sanitized.method_json,
            &preview.sanitized.gates_json,
        ] {
            if Self::redact_json(value, &[]).0 != *value {
                return Err(OsError::InvalidArgument(
                    "prepare a new SOP preview to redact its credentials".into(),
                ));
            }
        }
        let method_json = serde_json::to_string(&preview.sanitized.method_json)
            .map_err(|error| OsError::InvalidArgument(format!("SOP_METHOD_JSON: {error}")))?;
        let gates_json = serde_json::to_string(&preview.sanitized.gates_json)
            .map_err(|error| OsError::InvalidArgument(format!("SOP_GATES_JSON: {error}")))?;
        let version = preview.sanitized.version.max(1);
        let updated_at_ms = now_ms();

        self.db
            .with_conn(|conn| {
                conn.execute(
                    UPSERT_SOP_SQL,
                    (
                        preview.sanitized.id.as_str(),
                        preview.sanitized.studio_id.as_str(),
                        preview.sanitized.title.as_str(),
                        version,
                        method_json.as_str(),
                        gates_json.as_str(),
                        updated_at_ms,
                    ),
                )?;
                Ok(())
            })
            .map_err(OsError::from)?;

        Ok(SopMethodRecord {
            id: preview.sanitized.id.clone(),
            studio_id: preview.sanitized.studio_id.clone(),
            title: preview.sanitized.title.clone(),
            version,
            method_json: preview.sanitized.method_json.clone(),
            gates_json: preview.sanitized.gates_json.clone(),
            updated_at_ms,
        })
    }

    pub fn distill_and_commit(
        &self,
        draft: SopDraft,
        known_secrets: &[String],
    ) -> Result<SopCommitResult, OsError> {
        let preview = self.prepare(draft, known_secrets)?;
        let method = self.commit(&preview)?;
        Ok(SopCommitResult {
            method,
            diff: preview.diff,
        })
    }

    pub fn distill_and_save(
        &self,
        draft: SopDraft,
        known_secrets: &[String],
    ) -> Result<SopCommitResult, OsError> {
        self.distill_and_commit(draft, known_secrets)
    }

    pub fn load_method(&self, id: &str) -> Result<Option<SopMethodRecord>, OsError> {
        if id.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "SOP method id must not be empty".to_string(),
            ));
        }

        let stored = self
            .db
            .with_conn(|conn| {
                let mut statement = conn.prepare(
                    "SELECT studio_id, title, version, method_json, gates_json, updated_at_ms \
                     FROM sop_methods WHERE id = ?1",
                )?;
                let mut rows = statement.query((id,))?;
                if let Some(row) = rows.next()? {
                    Ok(Some((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)?,
                    )))
                } else {
                    Ok(None)
                }
            })
            .map_err(OsError::from)?;

        let Some((studio_id, title, version, method_json, gates_json, updated_at_ms)) = stored
        else {
            return Ok(None);
        };

        let method_json = serde_json::from_str::<Value>(&method_json).map_err(|error| {
            OsError::Storage(format!("SOP_METHOD_JSON_CORRUPT: `{id}`: {error}"))
        })?;
        let gates_json = serde_json::from_str::<Value>(&gates_json).map_err(|error| {
            OsError::Storage(format!("SOP_GATES_JSON_CORRUPT: `{id}`: {error}"))
        })?;

        Ok(Some(SopMethodRecord {
            id: id.to_string(),
            studio_id,
            title,
            version,
            method_json,
            gates_json,
            updated_at_ms,
        }))
    }
}

impl SopDiffSummary {
    fn from_changes(changes: Vec<SopLineDiff>, unchanged: usize, redactions_count: usize) -> Self {
        let mut added = 0usize;
        let mut removed = 0usize;
        let mut modified = 0usize;
        for change in &changes {
            match change.change {
                SopLineChange::Added => added += 1,
                SopLineChange::Removed => removed += 1,
                SopLineChange::Modified => modified += 1,
            }
        }
        Self {
            changes,
            added,
            removed,
            modified,
            unchanged,
            redactions_count,
        }
    }
}

fn validate_sop_draft(draft: &SopDraft) -> Result<(), OsError> {
    if draft.id.trim().is_empty() {
        return Err(OsError::InvalidArgument(
            "SOP_DRAFT_ID: id must not be empty".to_string(),
        ));
    }
    if draft.studio_id.trim().is_empty() {
        return Err(OsError::InvalidArgument(
            "SOP_DRAFT_STUDIO_ID: studio_id must not be empty".to_string(),
        ));
    }
    if draft.title.trim().is_empty() {
        return Err(OsError::InvalidArgument(
            "SOP_DRAFT_TITLE: title must not be empty".to_string(),
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum DiffOp {
    Equal,
    Delete(usize),
    Insert(usize),
}

fn diff_line_changes(before: &str, after: &str) -> (Vec<SopLineDiff>, usize) {
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();

    let mut lcs = vec![vec![0usize; new_lines.len() + 1]; old_lines.len() + 1];
    for old_index in (0..old_lines.len()).rev() {
        for new_index in (0..new_lines.len()).rev() {
            lcs[old_index][new_index] = if old_lines[old_index] == new_lines[new_index] {
                lcs[old_index + 1][new_index + 1] + 1
            } else {
                lcs[old_index + 1][new_index].max(lcs[old_index][new_index + 1])
            };
        }
    }

    let mut operations = Vec::new();
    let (mut old_index, mut new_index) = (0usize, 0usize);
    while old_index < old_lines.len() && new_index < new_lines.len() {
        if old_lines[old_index] == new_lines[new_index] {
            operations.push(DiffOp::Equal);
            old_index += 1;
            new_index += 1;
        } else if lcs[old_index + 1][new_index] >= lcs[old_index][new_index + 1] {
            operations.push(DiffOp::Delete(old_index));
            old_index += 1;
        } else {
            operations.push(DiffOp::Insert(new_index));
            new_index += 1;
        }
    }
    while old_index < old_lines.len() {
        operations.push(DiffOp::Delete(old_index));
        old_index += 1;
    }
    while new_index < new_lines.len() {
        operations.push(DiffOp::Insert(new_index));
        new_index += 1;
    }

    let mut changes = Vec::new();
    let mut unchanged = 0usize;
    let mut operation_index = 0usize;
    while operation_index < operations.len() {
        if matches!(operations[operation_index], DiffOp::Equal) {
            unchanged += 1;
            operation_index += 1;
            continue;
        }

        let mut deleted = Vec::new();
        let mut inserted = Vec::new();
        while operation_index < operations.len() {
            match operations[operation_index] {
                DiffOp::Equal => break,
                DiffOp::Delete(index) => {
                    deleted.push(index);
                    operation_index += 1;
                }
                DiffOp::Insert(index) => {
                    inserted.push(index);
                    operation_index += 1;
                }
            }
        }

        let paired = deleted.len().min(inserted.len());
        for pair_index in 0..paired {
            let old_line = deleted[pair_index];
            let new_line = inserted[pair_index];
            changes.push(SopLineDiff {
                line_no: new_line + 1,
                old_line_no: Some(old_line + 1),
                new_line_no: Some(new_line + 1),
                change: SopLineChange::Modified,
                before: Some(old_lines[old_line].to_string()),
                after: Some(new_lines[new_line].to_string()),
            });
        }
        for old_line in deleted.iter().skip(paired) {
            changes.push(SopLineDiff {
                line_no: *old_line + 1,
                old_line_no: Some(*old_line + 1),
                new_line_no: None,
                change: SopLineChange::Removed,
                before: Some(old_lines[*old_line].to_string()),
                after: None,
            });
        }
        for new_line in inserted.iter().skip(paired) {
            changes.push(SopLineDiff {
                line_no: *new_line + 1,
                old_line_no: None,
                new_line_no: Some(*new_line + 1),
                change: SopLineChange::Added,
                before: None,
                after: Some(new_lines[*new_line].to_string()),
            });
        }
    }

    (changes, unchanged)
}
