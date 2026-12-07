use os_core::OsError;
use os_db::{OsDb, ScopeRoleBinding};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Selecting a tier or profile takes all its defaults. A field-only override
/// inherits the remaining settings from the preceding level.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoleOverride {
    /// When present, a run override applies only to this step owner.
    pub role_id: Option<String>,
    pub profile_id: Option<String>,
    #[serde(alias = "tier_id")]
    pub tier: Option<String>,
    #[serde(alias = "pool_id")]
    pub pool_endpoint_id: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub daily_token_cap: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleBindingLevel {
    Global,
    Workspace,
    Account,
    Method,
    Run,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRoleBinding {
    pub role_id: String,
    pub source_level: RoleBindingLevel,
    pub profile_id: String,
    pub tier: String,
    pub pool_endpoint_id: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub daily_token_cap: Option<i64>,
}

#[derive(Debug, Default)]
pub struct RoleBindingRequest<'a> {
    pub role_id: &'a str,
    pub workspace_id: Option<&'a str>,
    pub account_id: Option<&'a str>,
    pub method_id: Option<&'a str>,
    pub run_override: Option<&'a RoleOverride>,
}

impl RoleOverride {
    /// Validate override fields so blank identifiers and negative token caps are rejected.
    ///
    /// # Errors
    /// Returns [`OsError::InvalidArgument`] on empty/whitespace string fields or negative `daily_token_cap`.
    pub fn validate(&self) -> Result<(), OsError> {
        let names = [
            &self.role_id,
            &self.profile_id,
            &self.tier,
            &self.pool_endpoint_id,
            &self.model,
            &self.reasoning_effort,
        ];
        if names
            .into_iter()
            .flatten()
            .any(|name| name.trim().is_empty())
        {
            return Err(OsError::InvalidArgument(
                "empty role override setting".into(),
            ));
        }
        if self.daily_token_cap.is_some_and(|cap| cap < 0) {
            return Err(OsError::InvalidArgument(
                "daily_token_cap must be nonnegative".into(),
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn overlay(&mut self, patch: Self) {
        if patch.profile_id.is_some() || patch.tier.is_some() {
            *self = patch;
            return;
        }
        if patch.pool_endpoint_id.is_some() {
            self.pool_endpoint_id = patch.pool_endpoint_id;
        }
        if patch.model.is_some() {
            self.model = patch.model;
        }
        if patch.reasoning_effort.is_some() {
            self.reasoning_effort = patch.reasoning_effort;
        }
        if patch.daily_token_cap.is_some() {
            self.daily_token_cap = patch.daily_token_cap;
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MethodOverrides {
    List(Vec<RoleOverride>),
    ByRole(BTreeMap<String, RoleOverride>),
}

pub(crate) fn method_overrides(
    definition: &Value,
) -> Result<BTreeMap<String, RoleOverride>, OsError> {
    let Some(value) = definition.get("role_overrides").filter(|v| !v.is_null()) else {
        return Ok(BTreeMap::new());
    };
    let parsed = MethodOverrides::deserialize(value)
        .map_err(|e| OsError::InvalidArgument(format!("invalid method role_overrides: {e}")))?;
    let overrides = match parsed {
        MethodOverrides::ByRole(map) => map,
        MethodOverrides::List(entries) => {
            let mut map = BTreeMap::new();
            for mut settings in entries {
                let role = settings.role_id.take().ok_or_else(|| {
                    OsError::InvalidArgument("method role override requires role_id".into())
                })?;
                if map.contains_key(&role) {
                    return Err(OsError::InvalidArgument(format!(
                        "duplicate role override: {role}"
                    )));
                }
                map.insert(role, settings);
            }
            map
        }
    };
    for (role, settings) in &overrides {
        if role.trim().is_empty() {
            return Err(OsError::InvalidArgument("empty override role_id".into()));
        }
        if settings.role_id.as_ref().is_some_and(|id| id != role) {
            return Err(OsError::InvalidArgument(format!(
                "override role_id differs from {role}"
            )));
        }
        settings.validate()?;
    }
    Ok(overrides)
}

fn scope_override(binding: &ScopeRoleBinding) -> Result<RoleOverride, OsError> {
    let mut patch: RoleOverride = serde_json::from_str(&binding.override_json).map_err(|e| {
        OsError::Storage(format!(
            "invalid override_json for {}: {e}",
            binding.binding_id
        ))
    })?;
    if patch.profile_id.is_none() && patch.tier.is_none() {
        patch.profile_id.clone_from(&binding.profile_id);
    }
    Ok(patch)
}

/// Balanced is the company default. At level two, higher priority wins and
/// the account wins ties. An account also supplies its workspace and optional
/// default tier. The returned source identifies the highest effective override.
///
/// # Errors
/// Returns [`OsError::InvalidArgument`] for blank identifiers or invalid overrides,
/// [`OsError::NotFound`] when the account, SOP method, or matching role profile is missing,
/// or [`OsError::Storage`] when stored JSON is malformed or SQLite fails.
pub fn resolve_role_binding(
    db: &OsDb,
    request: &RoleBindingRequest<'_>,
) -> Result<ResolvedRoleBinding, OsError> {
    let role = request.role_id;
    if role.trim().is_empty() {
        return Err(OsError::InvalidArgument("role_id must not be empty".into()));
    }
    let rows = db.role_binding_rows(
        role,
        request.workspace_id,
        request.account_id,
        request.method_id,
    )?;
    if let Some(id) = request.account_id {
        let account = rows
            .account
            .as_ref()
            .ok_or_else(|| OsError::NotFound(format!("account {id}")))?;
        if let (Some(expected), Some(actual)) =
            (request.workspace_id, account.workspace_id.as_deref())
            && expected != actual
        {
            return Err(OsError::InvalidArgument(format!(
                "account {id} belongs to workspace {actual}"
            )));
        }
    }
    let mut settings = RoleOverride {
        tier: Some("balanced".into()),
        ..Default::default()
    };
    let mut source_level = RoleBindingLevel::Global;
    let mut apply = |mut patch: RoleOverride, level| -> Result<(), OsError> {
        if patch.role_id.take().is_some_and(|id| id != role) {
            return Ok(());
        }
        if patch != RoleOverride::default() {
            patch.validate()?;
            settings.overlay(patch);
            source_level = level;
        }
        Ok(())
    };
    let binding = |scope: &str| rows.bindings.iter().find(|b| b.scope_type == scope);
    if let Some(global) = binding("global") {
        apply(scope_override(global)?, RoleBindingLevel::Global)?;
    }
    let tier = rows
        .account
        .as_ref()
        .and_then(|a| a.profile_tier.as_deref());
    let mut scopes = [
        (binding("workspace"), None, RoleBindingLevel::Workspace),
        (binding("account"), tier, RoleBindingLevel::Account),
    ];
    scopes.sort_by_key(|(binding, _, _)| binding.map_or(0, |b| b.priority));
    for (binding, tier, level) in scopes {
        if let Some(tier) = tier {
            apply(
                RoleOverride {
                    tier: Some(tier.into()),
                    ..Default::default()
                },
                level,
            )?;
        }
        if let Some(binding) = binding {
            apply(scope_override(binding)?, level)?;
        }
    }
    if let Some(id) = request.method_id {
        let method = rows
            .method
            .ok_or_else(|| OsError::NotFound(format!("SOP {id}")))?;
        let definition = serde_json::from_str(&method.method_json)
            .map_err(|e| OsError::Storage(format!("invalid method_json for {id}: {e}")))?;
        if let Some(patch) = method_overrides(&definition)?.remove(role) {
            apply(patch, RoleBindingLevel::Method)?;
        }
    }
    if let Some(patch) = request.run_override {
        apply(patch.clone(), RoleBindingLevel::Run)?;
    }
    let profile = if rows.profiles.is_empty() {
        resolve_dynamic_employee_fallback_profile(db, role, &settings)?
    } else {
        rows.profiles
            .into_iter()
            .find(|p| {
                settings
                    .profile_id
                    .as_ref()
                    .is_none_or(|id| id == &p.profile_id)
                    && settings
                        .tier
                        .as_ref()
                        .is_none_or(|tier| tier.eq_ignore_ascii_case(&p.tier))
            })
            .ok_or_else(|| {
                OsError::NotFound(format!(
                    "no profile for role {role}, profile_id {:?}, tier {:?}",
                    settings.profile_id, settings.tier
                ))
            })?
    };
    Ok(ResolvedRoleBinding {
        role_id: profile.role_id,
        source_level,
        profile_id: profile.profile_id,
        tier: profile.tier,
        pool_endpoint_id: settings.pool_endpoint_id.or(profile.pool_endpoint_id),
        model: settings.model.or(profile.model),
        reasoning_effort: settings.reasoning_effort.or(profile.reasoning_effort),
        daily_token_cap: settings.daily_token_cap.or(profile.daily_token_cap),
    })
}

fn missing_profile_error(role: &str, settings: &RoleOverride) -> OsError {
    OsError::NotFound(format!(
        "no profile for role {role}, profile_id {:?}, tier {:?}",
        settings.profile_id, settings.tier
    ))
}

fn resolve_dynamic_employee_fallback_profile(
    db: &OsDb,
    role: &str,
    settings: &RoleOverride,
) -> Result<os_db::RoleProfile, OsError> {
    let is_employee_role = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM employees WHERE role_id = ?1)",
                [role],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .map_err(OsError::from)?;
    if !is_employee_role {
        return Err(missing_profile_error(role, settings));
    }

    let tier = match (&settings.tier, &settings.profile_id) {
        (Some(tier), _) => tier.to_ascii_lowercase(),
        (None, Some(profile_id)) => {
            let Some(suffix) = profile_id
                .strip_prefix(role)
                .and_then(|rest| rest.strip_prefix(':'))
            else {
                return Err(missing_profile_error(role, settings));
            };
            suffix.to_ascii_lowercase()
        }
        (None, None) => "balanced".to_owned(),
    };

    let (model, reasoning_effort, daily_token_cap) = match tier.as_str() {
        "flagship" => ("gpt-5.4", "high", 1_000_000),
        "balanced" => ("gpt-5.4-mini", "medium", 250_000),
        "budget" => ("gpt-5.4-mini", "low", 50_000),
        _ => return Err(missing_profile_error(role, settings)),
    };

    let expected_profile_id = format!("{role}:{tier}");
    if settings
        .profile_id
        .as_ref()
        .is_some_and(|id| id != &expected_profile_id)
    {
        return Err(missing_profile_error(role, settings));
    }

    Ok(os_db::RoleProfile {
        profile_id: expected_profile_id,
        role_id: role.to_owned(),
        tier,
        name: format!("{role} / fallback"),
        pool_endpoint_id: None,
        model: Some(model.to_owned()),
        reasoning_effort: Some(reasoning_effort.to_owned()),
        daily_token_cap: Some(daily_token_cap),
        created_at: 0,
        updated_at: 0,
    })
}
