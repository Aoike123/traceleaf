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
            pub(crate) const TABLE: &'static str = stringify!($table);
            pub(crate) fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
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
    thread_id: String,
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
