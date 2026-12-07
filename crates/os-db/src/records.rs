use rusqlite::{Connection, Row};
use serde::{Deserialize, Serialize};

// Keep column names, bind parameters and row decoding together for each table.
// The suffix is always a static DAO-owned conflict clause.
macro_rules! record {
    ($name:ident, $table:ident, $key:ident: $key_ty:ty, $($field:ident: $ty:ty),+ $(,)?) => {
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        pub struct $name {
            pub $key: $key_ty,
            $(pub $field: $ty),+
        }
        impl $name {
            pub const TABLE: &'static str = stringify!($table);
            pub fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
                Ok(Self {
                    $key: row.get(stringify!($key))?,
                    $($field: row.get(stringify!($field))?),+
                })
            }
            pub(crate) fn write(&self, conn: &Connection, suffix: &'static str) -> rusqlite::Result<usize> {
                const INSERT: &str = concat!(
                    "INSERT INTO ", stringify!($table), " (", stringify!($key)
                    $(, ",", stringify!($field))+, ") VALUES (:", stringify!($key)
                    $(, ",:", stringify!($field))+, ") "
                );
                conn.execute(&[INSERT, suffix].concat(), rusqlite::params![self.$key, $(self.$field),+])
            }
        }
    };
}

macro_rules! lookup {
    ($method:ident, $record:ident, $key:ident: $ty:ty) => {
        pub fn $method(&self, $key: $ty) -> Result<Option<$record>, DbError> {
            use rusqlite::OptionalExtension;
            self.with_conn(|conn| {
                let sql = format!(
                    "SELECT * FROM {} WHERE {} = ?1",
                    $record::TABLE,
                    stringify!($key)
                );
                Ok(conn.query_row(&sql, [$key], $record::read).optional()?)
            })
        }
    };
}

macro_rules! insert {
    ($method:ident, $record:ident) => {
        pub fn $method(&self, value: &$record) -> Result<(), DbError> {
            self.with_conn(|conn| {
                value.write(conn, "")?;
                Ok(())
            })
        }
    };
}

record! {
    Workspace, workspaces,
    id: String,
    studio_id: String,
    root_path: String,
    display_name: String,
    fingerprint: Option<String>,
    created_at_ms: i64,
    last_opened_ms: i64,
}

record! {
    Thread, threads,
    id: String,
    workspace_id: String,
    studio_id: String,
    parent_thread_id: Option<String>,
    role_id: String,
    title: String,
    active_leaf_id: Option<String>,
    track_json: String,
    ext_session_id: Option<String>,
    isolation_ref: Option<String>,
    status: String,
    archived: bool,
    created_at_ms: i64,
    updated_at_ms: i64,
    combo_hub_id: Option<String>,
    usage_priority_json: String,
    pinned_pool_id: Option<String>,
    employee_id: Option<String>,
    usage_priority_explicit: bool,
}

record! {
    ThreadNode, thread_nodes,
    id: String,
    thread_id: String,
    parent_node_id: Option<String>,
    turn_seq: i64,
    kind: String,
    payload_json: String,
    created_at_ms: i64,
}

record! {
    PoolEndpoint, pool_endpoints,
    id: String,
    pool_id: String,
    kind: String,
    protocol: String,
    base_url: Option<String>,
    credential_ref: String,
    config_json: String,
    weight: i64,
    max_concurrency: i64,
    enabled: bool,
    cooldown_until_ms: Option<i64>,
    cooldown_reason: Option<String>,
    auth_invalid_at_ms: Option<i64>,
    created_at_ms: i64,
    updated_at_ms: i64,
}

record! {
    RoleRoute, role_routes,
    role_id: String,
    studio_id: String,
    primary_track_json: String,
    fallback_chain_json: String,
    updated_at_ms: i64,
}

record! {
    LlmCall, telemetry_llm_calls,
    id: String,
    dedupe_key: String,
    workspace_id: String,
    studio_id: String,
    thread_id: String,
    parent_thread_id: Option<String>,
    deliverable_id: Option<String>,
    workflow_phase: Option<String>,
    purpose: String,
    track_kind: String,
    pool_id: String,
    endpoint_id: String,
    model: String,
    input_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    output_tokens: i64,
    reasoning_tokens: i64,
    ttft_ms: Option<i64>,
    stream_duration_ms: Option<i64>,
    stream_tok_per_sec: Option<f64>,
    context_json: Option<String>,
    cost_usd: Option<f64>,
    cost_source: String,
    created_at_ms: i64,
}

record! {
    MediaJob, telemetry_media_jobs,
    job_id: String,
    workspace_id: String,
    studio_id: String,
    thread_id: Option<String>,
    deliverable_id: Option<String>,
    node_id: Option<String>,
    pack: String,
    operation: String,
    pool_id: String,
    endpoint_id: String,
    driver_id: String,
    model: Option<String>,
    status: String,
    duration_ms: Option<i64>,
    cost_usd: Option<f64>,
    output_rel_path: Option<String>,
    created_at_ms: i64,
    finished_at_ms: Option<i64>,
}

record! {
    QuotaCycle, quota_cycles,
    id: String,
    pool_id: String,
    endpoint_id: String,
    window_kind: String,
    cycle_start_ms: Option<i64>,
    resets_at_ms: i64,
    ended_at_ms: Option<i64>,
    peak_used_fraction: f64,
    external_used_fraction: f64,
    implied_value_usd: Option<f64>,
    calibration_json: Option<String>,
    frozen: bool,
}

record! {
    QuotaObservation, quota_observations,
    id: i64,
    cycle_id: String,
    observed_at_ms: i64,
    used_fraction: f64,
    is_saturated: bool,
}

record! {
    ResourceLease, resource_leases,
    lease_key: String,
    holder_thread: String,
    studio_id: String,
    acquired_at_ms: i64,
    heartbeat_at_ms: i64,
    expires_at_ms: i64,
}

record! {
    AttentionItem, attention_queue,
    id: String,
    studio_id: String,
    workspace_id: String,
    thread_id: Option<String>,
    kind: String,
    priority: i64,
    summary: String,
    payload_json: String,
    status: String,
    created_at_ms: i64,
    resolved_at_ms: Option<i64>,
}

record! {
    Workflow, workflows,
    workspace_id: String,
    studio_id: String,
    method_id: Option<String>,
    method_version: Option<i64>,
    active_phase: Option<String>,
    high_water_phase: Option<String>,
    state_json: String,
    updated_at_ms: i64,
}

record! {
    SopMethod, sop_methods,
    id: String,
    studio_id: String,
    title: String,
    version: i64,
    method_json: String,
    gates_json: String,
    updated_at_ms: i64,
}

record! {
    RoleProfile, role_profiles,
    profile_id: String,
    role_id: String,
    tier: String,
    name: String,
    pool_endpoint_id: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    daily_token_cap: Option<i64>,
    created_at: i64,
    updated_at: i64,
}

record! {
    ScopeRoleBinding, scope_role_bindings,
    binding_id: String,
    scope_type: String,
    scope_id: String,
    role_id: String,
    profile_id: Option<String>,
    override_json: String,
    priority: i64,
    created_at: i64,
    updated_at: i64,
}

record! {
    SopMethodVersion, sop_method_versions,
    version_id: String,
    method_id: String,
    version_num: i64,
    definition_json: String,
    changelog: String,
    canary_state: String,
    created_by: String,
    created_at: i64,
}

record! {
    Account, accounts,
    account_id: String,
    name: String,
    platform: String,
    workspace_id: Option<String>,
    profile_tier: Option<String>,
    daily_budget_usd: f64,
    monthly_budget_usd: f64,
    spent_today_usd: f64,
    spent_month_usd: f64,
    circuit_broken: bool,
    circuit_reason: Option<String>,
    status: String,
    created_at: i64,
    updated_at: i64,
}

record! {
    ContentCalendarSlot, content_calendar,
    slot_id: String,
    account_id: String,
    method_id: Option<String>,
    title: String,
    scheduled_for: i64,
    status: String,
    thread_id: Option<String>,
    created_at: i64,
    updated_at: i64,
}

record! {
    DeptTicket, dept_tickets,
    ticket_id: String,
    source_dept: String,
    target_dept: String,
    account_id: Option<String>,
    title: String,
    payload_json: String,
    priority: i64,
    status: String,
    assigned_thread_id: Option<String>,
    created_at: i64,
    updated_at: i64,
}

record! {
    ScheduledJob, scheduled_jobs,
    job_id: String,
    name: String,
    dept: String,
    cron_expr: String,
    method_id: Option<String>,
    account_id: Option<String>,
    enabled: bool,
    last_run_at: Option<i64>,
    next_run_at: Option<i64>,
    created_at: i64,
}

record! {
    QaReport, qa_reports,
    report_id: String,
    run_id: String,
    account_id: Option<String>,
    method_id: Option<String>,
    score: f64,
    verdict: String,
    rubric_json: String,
    created_at: i64,
}

record! {
    PublishMetric, publish_metrics,
    metric_id: String,
    account_id: String,
    content_id: String,
    views: i64,
    completion_rate: Option<f64>,
    ctr: Option<f64>,
    engagement_rate: Option<f64>,
    recorded_at: i64,
}

record! {
    PlaybookRun, playbook_runs,
    id: String,
    workspace_id: String,
    method_id: String,
    version: i64,
    step_id: String,
    worktree_id: Option<String>,
    instruction: Option<String>,
    scope_json: Option<String>,
    run_override_json: Option<String>,
}

record! {
    Department, departments,
    id: String,
    name: String,
    description: String,
    sort_order: i64,
    created_at_ms: i64,
    updated_at_ms: i64,
}

record! {
    ComboHub, combo_hubs,
    id: String,
    name: String,
    description: String,
    primary_track_json: String,
    step_assignments_json: String,
    param_priority: String,
    is_builtin: bool,
    created_at_ms: i64,
    updated_at_ms: i64,
}

record! {
    Employee, employees,
    id: String,
    department_id: String,
    name: String,
    persona_prompt: String,
    avatar_kind: String,
    role_id: String,
    method_id: Option<String>,
    combo_hub_id: Option<String>,
    model_hub_json: String,
    workspace_id: Option<String>,
    view_kind: String,
    status: String,
    sort_order: i64,
    created_at_ms: i64,
    updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MethodComboBindingRow {
    pub method_id: String,
    pub combo_hub_id: String,
    pub is_recommended: bool,
    pub sort_order: i64,
}

impl MethodComboBindingRow {
    pub fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            method_id: row.get("method_id")?,
            combo_hub_id: row.get("combo_hub_id")?,
            is_recommended: row.get("is_recommended")?,
            sort_order: row.get("sort_order")?,
        })
    }
}
