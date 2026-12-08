use os_db::{OsDb, SopMethod};
use os_governance::{RoleBindingLevel, RoleBindingRequest, RoleOverride};

use super::playbooks::{override_list, profile_binding, stored_json};
use crate::{
    MeridianApp,
    catalog::list_role_routes_sync,
    dto::{Override, ResolveRoleRequest, ResolvedBinding, ScopeKind},
    error::AppError,
};

impl Override {
    fn policy(&self) -> RoleOverride {
        RoleOverride {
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

fn method_patch(
    db: &OsDb,
    head: &SopMethod,
    version: Option<i64>,
    role: &str,
) -> Result<Option<Override>, AppError> {
    let raw = match version {
        Some(v) if v != head.version => {
            db.sop_method_version(&head.id, v)?
                .ok_or_else(|| AppError::NotFound(format!("SOP {} v{v}", head.id)))?
                .definition_json
        }
        _ => head.method_json.clone(),
    };
    override_list(&stored_json(&raw)?)?
        .into_iter()
        .find(|p| {
            p.get("role_id")
                .or_else(|| p.get("roleId"))
                .and_then(serde_json::Value::as_str)
                == Some(role)
        })
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| AppError::Database(e.to_string()))
}

fn resolve_sync(db: &OsDb, request: ResolveRoleRequest) -> Result<ResolvedBinding, AppError> {
    let mut workspace = request.workspace_id.as_deref();
    let mut account = request.account_id.as_deref();
    for scope in &request.scopes {
        let dest = match scope.kind {
            ScopeKind::Workspace => &mut workspace,
            ScopeKind::Account => &mut account,
        };
        if dest.replace(&scope.id).is_some_and(|id| id != scope.id) {
            return Err(AppError::InvalidArgument(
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
                .ok_or_else(|| AppError::NotFound(format!("SOP {id}")))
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
    let mut profile = match db.role_profile(&resolved.profile_id)? {
        Some(p) => p,
        None => {
            let has_emp = db
                .list_employees(None)?
                .into_iter()
                .any(|e| e.role_id == request.role_id);
            if has_emp {
                os_db::RoleProfile {
                    profile_id: resolved.profile_id.clone(),
                    role_id: request.role_id.clone(),
                    tier: resolved.tier.clone(),
                    name: request.role_id.clone(),
                    pool_endpoint_id: resolved.pool_endpoint_id.clone(),
                    model: resolved.model.clone(),
                    reasoning_effort: resolved.reasoning_effort.clone(),
                    daily_token_cap: resolved.daily_token_cap,
                    created_at: 0,
                    updated_at: 0,
                }
            } else {
                return Err(AppError::NotFound(resolved.profile_id.clone()));
            }
        }
    };
    profile.model = resolved.model;
    profile.pool_endpoint_id = resolved.pool_endpoint_id;
    profile.reasoning_effort = resolved.reasoning_effort;
    profile.daily_token_cap = resolved.daily_token_cap;
    let routes = list_role_routes_sync(db)?;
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

impl MeridianApp {
    pub async fn resolve_role_binding(
        &self,
        request: ResolveRoleRequest,
    ) -> Result<ResolvedBinding, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || resolve_sync(&db, request))
            .await
            .map_err(|e| AppError::Runtime(format!("resolve role binding failed: {e}")))?
    }
}
