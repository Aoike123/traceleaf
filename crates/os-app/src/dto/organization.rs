use super::*;

fn default_avatar_kind() -> String {
    "orb".to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EmployeeViewKind(pub String);

impl EmployeeViewKind {
    pub fn new(raw: impl Into<String>) -> Result<Self, String> {
        let trimmed = raw.into();
        let trimmed = trimmed.trim();
        if trimmed.is_empty() {
            return Err("view_kind must not be empty".into());
        }
        Ok(Self(trimmed.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for EmployeeViewKind {
    fn from(value: &str) -> Self {
        Self(value.trim().to_owned())
    }
}

impl From<String> for EmployeeViewKind {
    fn from(value: String) -> Self {
        Self(value.trim().to_owned())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamPriority {
    Panel,
    #[default]
    Role,
    Call,
}

impl ParamPriority {
    pub(crate) fn from_str_checked(raw: &str) -> Result<Self, String> {
        match raw {
            "panel" => Ok(Self::Panel),
            "role" => Ok(Self::Role),
            "call" => Ok(Self::Call),
            other => Err(format!("unknown param_priority `{other}`")),
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::Role => "role",
            Self::Call => "call",
        }
    }
}

pub use os_core::UsagePriority;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RoleCombinationSlot {
    pub role_id: String,
    pub label: String,
    pub primary_pool_id: String,
    pub fallback_pool_ids: Vec<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub tier: Option<String>,
    pub exclusive_group: Option<String>,
    pub priority: i32,
    pub auto_substitute: bool,
    pub preferred_patterns: Vec<String>,
    pub lock_model: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelCombinationHub {
    pub primary_track: Option<ExecutionTrack>,
    pub step_assignments: Vec<RoleCombinationSlot>,
    pub param_priority: ParamPriority,
    pub usage_priority: UsagePriority,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComboHubRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub primary_track: Option<ExecutionTrack>,
    pub step_assignments: Vec<RoleCombinationSlot>,
    #[serde(default)]
    pub param_priority: ParamPriority,
    pub is_builtin: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertComboHubRequest {
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub primary_track: Option<ExecutionTrack>,
    #[serde(default)]
    pub step_assignments: Vec<RoleCombinationSlot>,
    #[serde(default)]
    pub param_priority: ParamPriority,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MethodComboBinding {
    pub method_id: String,
    pub combo_hub_id: String,
    pub is_recommended: bool,
    pub sort_order: i32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ResolvedConfigContext {
    pub combo_hub_id: Option<String>,
    pub combo_hub_source: String,
    pub usage_priority_source: String,
    pub pinned_account_source: String,
    pub missing_combo_hub: Option<String>,
    pub overrides_applied: Vec<String>,
    pub substituted_from: Option<String>,
    pub clamped_effort: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DepartmentRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub sort_order: i32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertDepartmentRequest {
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub sort_order: Option<i32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmployeeRecord {
    pub id: String,
    pub department_id: String,
    pub name: String,
    pub persona_prompt: String,
    pub avatar_kind: String,
    pub role_id: String,
    pub method_id: Option<String>,
    pub combo_hub_id: Option<String>,
    pub model_hub: ModelCombinationHub,
    pub workspace_id: Option<String>,
    pub view_kind: EmployeeViewKind,
    pub status: String,
    pub sort_order: i32,
    #[serde(default)]
    pub missing_combo_hub: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertEmployeeRequest {
    pub id: Option<String>,
    pub department_id: String,
    pub name: String,
    #[serde(default)]
    pub persona_prompt: String,
    #[serde(default = "default_avatar_kind")]
    pub avatar_kind: String,
    pub role_id: String,
    pub method_id: Option<String>,
    pub combo_hub_id: Option<String>,
    pub model_hub: Option<ModelCombinationHub>,
    pub workspace_id: Option<String>,
    pub view_kind: EmployeeViewKind,
    pub sort_order: Option<i32>,
}
