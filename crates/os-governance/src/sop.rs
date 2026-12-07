//! SOP distillation: stream redaction, structured line-level diff preview, and
//! a two-phase prepare/commit flow backed by `sop_methods`.
//!
//! Nothing reaches SQLite before `prepare` has run `RedactionDfa` over the
//! template body and every string value in the method/gates JSON. The returned
//! `SopCommitPreview` is the reviewable diff; `commit` persists only the
//! sanitized draft.

mod diff;
use diff::diff_line_changes;

use os_core::{OsError, RedactionDfa, mask_secret};
use os_db::OsDb;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

use crate::util::now_ms;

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

impl TryFrom<&os_db::SopMethod> for SopMethodRecord {
    type Error = OsError;

    fn try_from(row: &os_db::SopMethod) -> Result<Self, Self::Error> {
        Ok(Self {
            id: row.id.clone(),
            studio_id: row.studio_id.clone(),
            title: row.title.clone(),
            version: row.version,
            method_json: serde_json::from_str(&row.method_json).map_err(|e| {
                OsError::Storage(format!("SOP_METHOD_JSON_CORRUPT: {}: {e}", row.id))
            })?,
            gates_json: serde_json::from_str(&row.gates_json).map_err(|e| {
                OsError::Storage(format!("SOP_GATES_JSON_CORRUPT: {}: {e}", row.id))
            })?,
            updated_at_ms: row.updated_at_ms,
        })
    }
}

impl SopMethodRecord {
    pub(crate) fn unified_definition(&self) -> Value {
        let mut body = if self.method_json.is_object() {
            self.method_json.clone()
        } else {
            json!({ "template": self.method_json })
        };
        body["id"] = json!(self.id);
        body["scope"] = json!(self.studio_id);
        body["title"] = json!(self.title);
        body["version"] = json!(self.version);
        body["gates"] = self.gates_json.clone();
        body
    }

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
            .and_then(|count| usize::try_from(count).ok())
            .unwrap_or(0)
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
fn collect_credential_literals<'a>(
    value: &'a Value,
    seen: &mut HashSet<&'a str>,
    secrets: &mut Vec<String>,
) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                if credential_field(key)
                    && let Some(secret) = value.as_str()
                {
                    if !secret.is_empty() && seen.insert(secret) {
                        secrets.push(secret.to_owned());
                    }
                } else {
                    collect_credential_literals(value, seen, secrets);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_credential_literals(item, seen, secrets);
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
        let mut seen: HashSet<_> = known_secrets.iter().map(String::as_str).collect();
        collect_credential_literals(&method_json, &mut seen, &mut secrets);
        collect_credential_literals(&gates_json, &mut seen, &mut secrets);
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
        let draft = &preview.sanitized;
        let mut method = SopMethodRecord {
            id: draft.id.clone(),
            studio_id: draft.studio_id.clone(),
            title: draft.title.clone(),
            version: draft.version.max(1),
            method_json: draft.method_json.clone(),
            gates_json: draft.gates_json.clone(),
            updated_at_ms: now_ms(),
        };
        let structured_steps = method.method_json["steps"]
            .as_array()
            .is_some_and(|steps| steps.iter().any(|step| step.get("owner_role").is_some()));
        if structured_steps || method.method_json.get("role_overrides").is_some() {
            method.method_json = method.unified_definition();
            let version = crate::publish_method_version(
                &self.db,
                &method.method_json,
                "Committed reviewed SOP",
                "sop_distiller",
            )?;
            method.updated_at_ms = version.created_at;
            method.version = version.version_num;
            method.method_json["version"] = json!(version.version_num);
        } else {
            self.db.save_sop_method(&os_db::SopMethod {
                id: method.id.clone(),
                studio_id: method.studio_id.clone(),
                title: method.title.clone(),
                version: method.version,
                method_json: method.method_json.to_string(),
                gates_json: method.gates_json.to_string(),
                updated_at_ms: method.updated_at_ms,
            })?;
        }
        Ok(method)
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

        self.db
            .sop_method(id)?
            .as_ref()
            .map(SopMethodRecord::try_from)
            .transpose()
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
