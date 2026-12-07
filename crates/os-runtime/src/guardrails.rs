use os_db::{OsDb, rusqlite};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentPolicy {
    Auto,
    Always,
    Off,
}

impl SubagentPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Off => "off",
        }
    }

    pub fn from_str_checked(raw: &str) -> Option<Self> {
        match raw {
            "auto" => Some(Self::Auto),
            "always" => Some(Self::Always),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// A snapshot of the execution settings for one running turn and its endpoint attempts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnGuardrails {
    pub timeout_seconds: u32,
    pub codex_network_access: bool,
    pub subagent_policy: SubagentPolicy,
    pub auto_substitute: bool,
}

impl TurnGuardrails {
    pub fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let column = row.as_ref().column_index("subagent_policy")?;
        let raw: String = row.get(column)?;
        let subagent_policy = SubagentPolicy::from_str_checked(&raw).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                column,
                rusqlite::types::Type::Text,
                format!("invalid subagent_policy: {raw}").into(),
            )
        })?;
        Ok(Self {
            timeout_seconds: row.get("timeout_seconds")?,
            codex_network_access: row.get("codex_network_access")?,
            subagent_policy,
            auto_substitute: row.get("auto_substitute")?,
        })
    }

    pub(crate) async fn load(db: &OsDb) -> Result<Self, os_db::DbError> {
        db.run(|conn| {
            Ok(conn.query_row(
                "SELECT * FROM execution_guardrails WHERE id = 1",
                [],
                Self::from_row,
            )?)
        })
        .await
    }
}

pub(crate) async fn load_execution_baseline(db: &OsDb) -> Result<String, os_db::DbError> {
    db.run(|conn| {
        Ok(conn.query_row(
            "SELECT execution_baseline FROM execution_guardrails WHERE id = 1",
            [],
            |row| row.get(0),
        )?)
    })
    .await
}
