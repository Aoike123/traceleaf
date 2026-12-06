use std::collections::BTreeMap;

use os_db::{OsDb, RoleProfile, SopMethod};
use os_governance::{
    AttentionItem, GateEvaluator, RoleBindingLevel, RoleBindingRequest, RoleOverride,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    AppState, CommandError, RoleRouteView, list_role_routes_impl, now_ms, read_attention_item,
};

#[derive(Serialize)]
pub struct ProfileBinding {
    #[serde(flatten)]
    profile: RoleProfile,
    responsibility: String,
    sandbox: String,
    primary_pool_id: String,
    fallback_pool_ids: Vec<String>,
}

#[derive(Serialize)]
pub struct ProfileTier {
    id: String,
    display_name: String,
    bindings: Vec<ProfileBinding>,
}

fn profile_binding(
    db: &OsDb,
    profile: RoleProfile,
    routes: &[RoleRouteView],
    studio: Option<&str>,
) -> Result<ProfileBinding, CommandError> {
    let mut matching = routes
        .iter()
        .map(|r| &r.route)
        .filter(|r| r.role_id == profile.role_id && studio.is_none_or(|s| r.studio_id == s));
    // A global profile can use a route only when the studio is unambiguous.
    let route = matching.next().filter(|_| matching.next().is_none());
    let primary_pool_id = match &profile.pool_endpoint_id {
        Some(id) => db
            .pool_endpoint(id)?
            .map(|e| e.pool_id)
            .unwrap_or_else(|| id.clone()),
        None => route.map(|r| r.primary_pool_id.clone()).unwrap_or_default(),
    };
    let fallback_pool_ids = route
        .into_iter()
        .flat_map(|r| &r.fallback_pool_ids)
        .filter(|id| *id != &primary_pool_id)
        .cloned()
        .collect();
    Ok(ProfileBinding {
        responsibility: profile.name.clone(),
        sandbox: "read-only".into(),
        profile,
        primary_pool_id,
        fallback_pool_ids,
    })
}

pub(super) fn profiles(state: &AppState) -> Result<Vec<ProfileTier>, CommandError> {
    let roles: Vec<String> = state.db.with_conn(|conn| {
        Ok(conn
            .prepare("SELECT DISTINCT role_id FROM role_profiles ORDER BY role_id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    })?;
    let routes = list_role_routes_impl(state)?;
    let mut tiers = BTreeMap::new();
    for role in roles {
        for profile in state.db.list_role_profiles(&role)? {
            let id = profile.tier.to_ascii_lowercase();
            tiers
                .entry(id.clone())
                .or_insert_with(|| {
                    let mut display_name = id.clone();
                    if let Some(first) = display_name.get_mut(..1) {
                        first.make_ascii_uppercase();
                    }
                    ProfileTier {
                        id,
                        display_name,
                        bindings: Vec::new(),
                    }
                })
                .bindings
                .push(profile_binding(&state.db, profile, &routes, None)?);
        }
    }
    Ok(tiers.into_values().collect())
}

fn stored_json(raw: &str) -> Result<Value, CommandError> {
    serde_json::from_str(raw).map_err(|e| CommandError::Database(e.to_string()))
}

// Governance accepts overrides as a per-role map or an array. The desktop bridge
// exposes an array with tier_id and pool_id while preserving additional settings.
fn override_list(body: &Value) -> Result<Vec<Value>, CommandError> {
    let mut patches = match &body["role_overrides"] {
        Value::Null => vec![],
        Value::Array(list) => list.clone(),
        Value::Object(map) => map
            .iter()
            .map(|(role, v)| {
                let mut patch = v.clone();
                let object = patch
                    .as_object_mut()
                    .ok_or_else(|| CommandError::Database("invalid role override".into()))?;
                object.insert("role_id".into(), json!(role));
                Ok(patch)
            })
            .collect::<Result<_, CommandError>>()?,
        _ => return Err(CommandError::Database("invalid role_overrides".into())),
    };
    for patch in &mut patches {
        let fields = patch
            .as_object_mut()
            .ok_or_else(|| CommandError::Database("invalid role override".into()))?;
        for (source, wire) in [("tier", "tier_id"), ("pool_endpoint_id", "pool_id")] {
            if let Some(value) = fields.remove(source) {
                fields.entry(wire).or_insert(value);
            }
        }
    }
    Ok(patches)
}

fn method_version(version: i64, mut body: Value, gates: Value) -> Result<Value, CommandError> {
    if !body.is_object() {
        body = json!({"template": body});
    }
    let mut steps = body["steps"].as_array().cloned().unwrap_or_default();
    for step in &mut steps {
        if let Some(name) = step.as_str() {
            *step = json!({ "id": name, "title": name });
        }
        let fields = step
            .as_object_mut()
            .ok_or_else(|| CommandError::Database("invalid SOP step".into()))?;
        if let Some(id) = fields.get("step_id").cloned() {
            fields.entry("id").or_insert(id);
        }
        fields.entry("owner_role").or_insert(json!(""));
        fields.entry("expected_outputs").or_insert(json!([]));
    }
    body["steps"] = json!(steps);
    body["version"] = json!(version);
    body["role_overrides"] = json!(override_list(&body)?);
    let (evaluator, originals) = GateEvaluator::from_value_with_fields(gates)?;
    body["gates"] = Value::Array(
        originals
            .into_iter()
            .zip(evaluator.into_gates())
            .map(|(mut fields, spec)| {
                fields.remove("phase");
                fields.remove("required_packs");
                fields.insert("after_step".into(), json!(spec.phase));
                fields.insert("programmatic_checks".into(), json!(spec.required_packs));
                fields.insert("human_confirm".into(), json!(spec.human_confirm));
                Value::Object(fields)
            })
            .collect(),
    );
    Ok(body)
}

#[derive(Serialize)]
pub struct UnifiedMethod {
    id: String,
    scope: String,
    title: String,
    active_version: i64,
    versions: Vec<Value>,
    canary: Option<CanaryView>,
    pending_change: Option<Value>,
}

#[derive(Serialize)]
struct CanaryView {
    version: i64,
    remaining: u32,
}

pub(super) fn methods(state: &AppState) -> Result<Vec<UnifiedMethod>, CommandError> {
    let pending = super::list_attention_queue_impl(state, None)?;
    state
        .db
        .list_sop_methods(None)?
        .into_iter()
        .map(|head| method_view(state, head, &pending))
        .collect()
}

fn method_view(
    state: &AppState,
    head: SopMethod,
    pending: &[AttentionItem],
) -> Result<UnifiedMethod, CommandError> {
    let mut versions = Vec::new();
    let mut canary = None;
    for snapshot in state.db.list_sop_method_versions(&head.id)? {
        let body = stored_json(&snapshot.definition_json)?;
        let gates = body.get("gates").cloned().unwrap_or_else(|| json!([]));
        versions.push(method_version(snapshot.version_num, body, gates)?);
        if snapshot.canary_state == "canary" && snapshot.version_num > head.version {
            let guard = state.scheduler.canary_outcome(
                &head.id,
                head.version,
                snapshot.version_num,
                os_scheduler::CanaryPolicy::default(),
                &[],
            )?;
            if guard.status == os_scheduler::CanaryStatus::Active {
                let launched: u32 = state.db.with_conn(|conn| Ok(conn.query_row(
                        "SELECT count(*) FROM playbook_trial_runs WHERE method_id=?1 AND version=?2",
                        params![head.id, snapshot.version_num], |row| row.get(0),
                    )?))?;
                canary = Some(CanaryView {
                    version: snapshot.version_num,
                    remaining: guard
                        .policy
                        .min_trial_runs
                        .saturating_sub(launched.max(guard.trial_run_count)),
                });
            }
        }
    }
    if !versions.iter().any(|v| v["version"] == head.version) {
        versions.push(method_version(
            head.version,
            stored_json(&head.method_json)?,
            stored_json(&head.gates_json)?,
        )?);
        versions.sort_by_key(|v| v["version"].as_i64());
    }
    let pending_change = pending
        .iter()
        .map(|i| &i.payload_json)
        .find(|v| {
            v["gate"] == "sop"
                && v["method_id"] == head.id
                && v["version"].is_i64()
                && matches!(v["action"].as_str(), Some("canary" | "rollback"))
        })
        .map(|v| json!({"action": v["action"], "version": v["version"]}));
    Ok(UnifiedMethod {
        id: head.id,
        scope: head.studio_id,
        title: head.title,
        active_version: head.version,
        versions,
        canary,
        pending_change,
    })
}

fn method_by_id(state: &AppState, id: &str) -> Result<UnifiedMethod, CommandError> {
    let head = state
        .db
        .sop_method(id)?
        .ok_or_else(|| CommandError::NotFound(format!("SOP {id}")))?;
    method_view(state, head, &[])
}

#[derive(Deserialize)]
pub struct PlaybookLaunchRequest {
    #[serde(alias = "workspaceId")]
    workspace_id: String,
    #[serde(alias = "worktreeId")]
    worktree_id: String,
    #[serde(alias = "methodId")]
    method_id: String,
    version: i64,
    instruction: String,
    scope: Option<Value>,
}

#[derive(Serialize)]
pub struct PlaybookRun {
    pub(super) id: String,
    pub(super) workspace_id: String,
    pub(super) method_id: String,
    pub(super) version: i64,
    pub(super) step_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) worktree_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) instruction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) scope: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) run_override: Option<Value>,
}

fn read_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<PlaybookRun> {
    let json_field = |column: &str| {
        let index = row.as_ref().column_index(column)?;
        row.get::<_, Option<String>>(index)?
            .map(|raw| {
                serde_json::from_str(&raw).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        index,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })
            })
            .transpose()
    };
    Ok(PlaybookRun {
        id: row.get("id")?,
        workspace_id: row.get("workspace_id")?,
        method_id: row.get("method_id")?,
        version: row.get("version")?,
        step_id: row.get("step_id")?,
        worktree_id: row.get("worktree_id")?,
        instruction: row.get("instruction")?,
        scope: json_field("scope_json")?,
        run_override: json_field("run_override_json")?,
    })
}

#[tauri::command]
pub fn launch_playbook_run(
    state: tauri::State<'_, AppState>,
    request: PlaybookLaunchRequest,
) -> Result<PlaybookRun, CommandError> {
    if request.worktree_id.trim().is_empty() || request.instruction.trim().is_empty() {
        return Err(CommandError::InvalidArgument(
            "launch requires a worktree and instruction".into(),
        ));
    }
    let method = method_by_id(&state, &request.method_id)?;
    let workspace = state
        .db
        .workspace(&request.workspace_id)?
        .ok_or_else(|| CommandError::NotFound(format!("workspace {}", request.workspace_id)))?;
    if method.scope != workspace.studio_id {
        return Err(CommandError::InvalidArgument(
            "method and workspace studios differ".into(),
        ));
    }
    let account = match &request.scope {
        None => None,
        Some(scope) => match (scope["kind"].as_str(), scope["id"].as_str()) {
            (Some("workspace"), Some(id)) if id == workspace.id => None,
            (Some("account"), Some(id)) => {
                os_governance::check_account_budget(&state.db, id)?;
                Some(id)
            }
            _ => {
                return Err(CommandError::InvalidArgument(
                    "invalid playbook scope".into(),
                ));
            }
        },
    };
    let canary = method.canary.filter(|c| c.remaining > 0);
    if request.version != canary.as_ref().map_or(method.active_version, |c| c.version) {
        return Err(CommandError::Conflict(
            "playbook launch version changed".into(),
        ));
    }
    let snapshot = method
        .versions
        .iter()
        .find(|v| v["version"] == request.version)
        .ok_or_else(|| CommandError::NotFound("playbook version".into()))?;
    let step = snapshot["steps"]
        .get(0)
        .and_then(|s| s["id"].as_str())
        .ok_or_else(|| CommandError::InvalidArgument("playbook requires an initial step".into()))?;
    let run = state.db.with_conn(|conn| Ok(conn.query_row(
        "INSERT INTO playbook_runs (id,workspace_id,method_id,version,step_id,worktree_id,instruction,scope_json)
         SELECT ?1,?2,?3,?4,?5,?6,?7,?8
         WHERE EXISTS(SELECT 1 FROM sop_methods WHERE id=?3 AND version=?9)
           AND (?10 IS NULL OR EXISTS(SELECT 1 FROM accounts WHERE account_id=?10 AND circuit_broken=0
                AND spent_today_usd<daily_budget_usd AND spent_month_usd<monthly_budget_usd))
           AND (?4=?9 OR (SELECT count(*) FROM playbook_trial_runs WHERE method_id=?3 AND version=?4) < ?11)
         RETURNING *", params![uuid::Uuid::new_v4().to_string(), workspace.id, method.id, request.version,
             step, request.worktree_id, request.instruction, request.scope.as_ref().map(Value::to_string),
             method.active_version, account, os_scheduler::CanaryPolicy::default().min_trial_runs],
        read_run).optional()?))?;
    run.ok_or_else(|| CommandError::Conflict("playbook or dispatch eligibility changed".into()))
}

#[tauri::command]
pub fn set_run_tier(
    state: tauri::State<'_, AppState>,
    run_id: String,
    role_id: String,
    tier: Option<String>,
) -> Result<PlaybookRun, CommandError> {
    if role_id.trim().is_empty() || tier.as_ref().is_some_and(|t| t.trim().is_empty()) {
        return Err(CommandError::InvalidArgument(
            "set_run_tier requires a role and valid tier".into(),
        ));
    }
    let run_override = if let Some(tier) = tier {
        let profile = state
            .db
            .role_profile_for_tier(&role_id, &tier)?
            .ok_or_else(|| {
                CommandError::InvalidArgument(format!("unknown profile for {role_id} / {tier}"))
            })?;
        Some(json!({"role_id":role_id, "tier_id":profile.tier.to_ascii_lowercase()}).to_string())
    } else {
        None
    };
    let run = state.db.with_conn(|conn| {
        let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        // Calendar runs created before the launch command are pinned in the live workflow.
        tx.execute("INSERT INTO playbook_runs (id,workspace_id,method_id,version,step_id,scope_json)
            SELECT t.id,t.workspace_id,w.method_id,json_extract(w.state_json,'$.version'),w.active_phase,
                   json_object('kind','account','id',s.account_id)
            FROM content_calendar s JOIN threads t ON s.thread_id=t.id JOIN workflows w ON w.workspace_id=t.workspace_id
            WHERE t.id=?1 AND w.method_id=s.method_id AND w.active_phase IS NOT NULL
              AND json_type(w.state_json,'$.version')='integer'
            ORDER BY s.updated_at DESC,s.slot_id LIMIT 1
            ON CONFLICT(id) DO UPDATE SET version=excluded.version, method_id=excluded.method_id,
                step_id=excluded.step_id, scope_json=excluded.scope_json", [&run_id])?;
        let run = tx.query_row("UPDATE playbook_runs SET run_override_json=?2 WHERE id=?1 RETURNING *",
            params![run_id, run_override], read_run).optional()?;
        tx.commit()?;
        Ok(run)
    })?;
    run.ok_or_else(|| CommandError::NotFound(format!("playbook run {run_id}")))
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum RolloutAction {
    Canary,
    Rollback,
}

#[tauri::command]
pub fn request_method_change(
    state: tauri::State<'_, AppState>,
    method_id: String,
    action: RolloutAction,
    version: i64,
) -> Result<AttentionItem, CommandError> {
    let method = method_by_id(&state, &method_id)?;
    if !method.versions.iter().any(|v| v["version"] == version) {
        return Err(CommandError::NotFound(format!(
            "SOP {method_id} v{version}"
        )));
    }
    let valid = match action {
        RolloutAction::Canary => version > method.active_version && method.canary.is_none(),
        RolloutAction::Rollback => {
            version < method.active_version
                || (version == method.active_version && method.canary.is_some())
        }
    };
    if !valid {
        return Err(CommandError::Conflict(
            "requested version is not eligible for this rollout".into(),
        ));
    }
    let from = method.canary.map_or(method.active_version, |c| c.version);
    let diff = os_governance::diff_method_versions(&state.db, &method_id, from, version)?;
    let action_name = match action {
        RolloutAction::Canary => "canary",
        RolloutAction::Rollback => "rollback",
    };
    let summary = format!("{} · {action_name} v{version}", method.title);
    let payload = json!({"gate":"sop", "method_id":method_id, "action":action, "version":version,
        "reason":format!("Request {action_name} from v{from} to v{version}"),
        "diff":diff.iter().map(|d| format!("{:?} {}", d.change, d.step_id)).collect::<Vec<_>>().join("\n")});
    state.db.with_conn(|conn| {
        let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let thread = tx.query_row("SELECT id, workspace_id FROM threads WHERE studio_id=?1
            AND archived=0 ORDER BY updated_at_ms DESC, id LIMIT 1", [&method.scope],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional()?;
        let Some((thread, workspace)) = thread else {
            return Ok(Err(CommandError::NotFound(format!("no open {} thread for approval", method.scope))));
        };
        let item = tx.query_row("INSERT INTO attention_queue
            (id,studio_id,workspace_id,thread_id,kind,priority,summary,payload_json,status,created_at_ms)
            SELECT ?1,?2,?3,?4,'approval',8,?5,?6,'pending',?7
            WHERE EXISTS(SELECT 1 FROM sop_methods WHERE id=?8 AND version=?9)
              AND NOT EXISTS(SELECT 1 FROM attention_queue WHERE status='pending'
                AND json_extract(payload_json,'$.gate')='sop' AND json_extract(payload_json,'$.method_id')=?8)
            RETURNING *", params![uuid::Uuid::new_v4().to_string(), method.scope, workspace, thread,
                summary, payload.to_string(), now_ms(), method_id, method.active_version], read_attention_item).optional()?;
        tx.commit()?;
        Ok(item.ok_or_else(|| CommandError::Conflict("method changed or already has a pending approval".into())))
    })?
}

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

pub(super) fn resolve(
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
    let mut binding = profile_binding(
        db,
        profile,
        &list_role_routes_impl(state)?,
        head.as_ref().map(|h| h.studio_id.as_str()),
    )?;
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
