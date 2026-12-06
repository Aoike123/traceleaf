//! Resolve role overrides against the requested method revision and studio.

use super::{
    AppState, CommandError, ProfileBinding, list_role_routes_impl, override_list, profile_binding,
    stored_json,
};
use os_db::{OsDb, SopMethod};
use os_governance::{RoleBindingLevel, RoleBindingRequest, RoleOverride};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ScopeKind {
    Workspace,
    Account,
}

#[derive(Deserialize)]
struct ScopeRef {
    kind: ScopeKind,
    id: String,
}

#[derive(Deserialize)]
struct MethodRef {
    id: String,
    version: i64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Override {
    #[serde(alias = "roleId")]
    role_id: Option<String>,
    #[serde(alias = "profileId")]
    profile_id: Option<String>,
    #[serde(alias = "tier_id", alias = "tierId")]
    tier: Option<String>,
    #[serde(alias = "pool_id", alias = "poolId", alias = "poolEndpointId")]
    pool_endpoint_id: Option<String>,
    model: Option<String>,
    #[serde(alias = "reasoningEffort")]
    reasoning_effort: Option<String>,
    #[serde(alias = "dailyTokenCap")]
    daily_token_cap: Option<i64>,
    sandbox: Option<String>,
    #[serde(alias = "requireHumanConfirm")]
    require_human_confirm: Option<bool>,
}

impl Override {
    fn policy(&self) -> RoleOverride {
        RoleOverride {
            // The caller already selected the override for this step owner.
            role_id: None,
            profile_id: self.profile_id.clone(),
            tier: self.tier.clone(),
            pool_endpoint_id: self.pool_endpoint_id.clone(),
            model: self.model.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            daily_token_cap: self.daily_token_cap,
        }
    }
}

#[derive(Deserialize)]
pub struct ResolveRoleRequest {
    #[serde(alias = "roleId")]
    role_id: String,
    #[serde(alias = "workspaceId")]
    workspace_id: Option<String>,
    #[serde(alias = "accountId")]
    account_id: Option<String>,
    #[serde(alias = "methodId")]
    method_id: Option<String>,
    method: Option<MethodRef>,
    #[serde(default)]
    scopes: Vec<ScopeRef>,
    #[serde(alias = "runOverride")]
    run_override: Option<Override>,
}

#[derive(Serialize)]
pub struct ResolvedBinding {
    #[serde(flatten)]
    binding: ProfileBinding,
    tier_id: String,
    source: RoleBindingLevel,
    require_human_confirm: bool,
}

fn method_patch(
    db: &OsDb,
    head: &SopMethod,
    version: Option<i64>,
    role: &str,
) -> Result<Option<Override>, CommandError> {
    let raw = match version {
        Some(v) if v != head.version => {
            db.sop_method_version(&head.id, v)?
                .ok_or_else(|| CommandError::NotFound(format!("SOP {} v{v}", head.id)))?
                .definition_json
        }
        _ => head.method_json.clone(),
    };
    override_list(&stored_json(&raw)?)?
        .into_iter()
        .find(|p| p["role_id"] == role)
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| CommandError::Database(e.to_string()))
}

pub(in crate::commands) fn resolve(
    state: &AppState,
    request: ResolveRoleRequest,
) -> Result<ResolvedBinding, CommandError> {
    let db = &state.db;
    let mut workspace = request.workspace_id.as_deref();
    let mut account = request.account_id.as_deref();
    for scope in &request.scopes {
        let dest = match scope.kind {
            ScopeKind::Workspace => &mut workspace,
            ScopeKind::Account => &mut account,
        };
        if dest.replace(&scope.id).is_some_and(|id| id != scope.id) {
            return Err(CommandError::InvalidArgument(
                "conflicting role binding scopes".into(),
            ));
        }
    }
    let method = request.method.as_ref();
    let method_id = method
        .map(|m| m.id.as_str())
        .or(request.method_id.as_deref());
    let head = method_id
        .map(|id| {
            db.sop_method(id)?
                .ok_or_else(|| CommandError::NotFound(format!("SOP {id}")))
        })
        .transpose()?;
    let patch = head
        .as_ref()
        .map(|h| method_patch(db, h, method.map(|m| m.version), &request.role_id))
        .transpose()?
        .flatten();
    let run = request
        .run_override
        .as_ref()
        .filter(|p| p.role_id.as_ref().is_none_or(|r| r == &request.role_id));
    let pinned = method.is_some();
    let mut settings = run.map(Override::policy).unwrap_or_default();
    let has_run_policy = settings != RoleOverride::default();
    // Governance reads an unpinned method from the active head. For a versioned
    // run, supply the immutable snapshot's settings beneath its per-run fields.
    let selects_profile = settings.profile_id.is_some() || settings.tier.is_some();
    if pinned
        && !selects_profile
        && let Some(method) = &patch
    {
        settings.profile_id.clone_from(&method.profile_id);
        settings.tier.clone_from(&method.tier);
        settings.pool_endpoint_id = settings
            .pool_endpoint_id
            .or_else(|| method.pool_endpoint_id.clone());
        settings.model = settings.model.or_else(|| method.model.clone());
        settings.reasoning_effort = settings
            .reasoning_effort
            .or_else(|| method.reasoning_effort.clone());
        settings.daily_token_cap = settings.daily_token_cap.or(method.daily_token_cap);
    }
    let resolved = os_governance::resolve_role_binding(
        db,
        &RoleBindingRequest {
            role_id: &request.role_id,
            workspace_id: workspace,
            account_id: account,
            method_id: if pinned { None } else { method_id },
            run_override: Some(&settings),
        },
    )?;
    let mut source = if pinned && !has_run_policy && resolved.source_level == RoleBindingLevel::Run
    {
        RoleBindingLevel::Method
    } else {
        resolved.source_level
    };
    let mut profile = db
        .role_profile(&resolved.profile_id)?
        .ok_or_else(|| CommandError::NotFound(resolved.profile_id.clone()))?;
    profile.model = resolved.model;
    profile.pool_endpoint_id = resolved.pool_endpoint_id;
    profile.reasoning_effort = resolved.reasoning_effort;
    profile.daily_token_cap = resolved.daily_token_cap;
    let routes = list_role_routes_impl(state)?;
    let mut matching = routes.iter().map(|r| &r.route).filter(|r| {
        r.role_id == profile.role_id && head.as_ref().is_none_or(|h| h.studio_id == r.studio_id)
    });
    let route = matching.next().filter(|_| matching.next().is_none());
    let pool = profile
        .pool_endpoint_id
        .as_deref()
        .map(|id| db.pool_endpoint(id))
        .transpose()?
        .flatten();
    let mut binding = profile_binding(profile, route, pool.map(|e| e.pool_id));
    let mut require_human_confirm = false;
    for (p, level) in [
        (
            patch.as_ref().filter(|_| !selects_profile),
            RoleBindingLevel::Method,
        ),
        (run, RoleBindingLevel::Run),
    ] {
        if let Some(p) = p {
            if let Some(sandbox) = &p.sandbox {
                binding.sandbox.clone_from(sandbox);
            }
            if let Some(confirm) = p.require_human_confirm {
                require_human_confirm = confirm;
            }
            if (p.sandbox.is_some() || p.require_human_confirm.is_some())
                && source != RoleBindingLevel::Run
            {
                source = level;
            }
        }
    }
    Ok(ResolvedBinding {
        binding,
        source,
        tier_id: resolved.tier.to_ascii_lowercase(),
        require_human_confirm,
    })
}
