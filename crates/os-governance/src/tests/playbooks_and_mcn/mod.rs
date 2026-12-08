use super::*;

use os_db::{Account, DbConfig, ScopeRoleBinding};

use std::sync::Barrier;

const VIDEO: &str = "mcn-short-video-v1";

const CODE: &str = "code-crud-feature-v1";

fn account(id: &str, daily: f64, monthly: f64) -> Account {
    Account {
        account_id: id.into(),
        name: id.into(),
        platform: "video".into(),
        workspace_id: None,
        profile_tier: None,
        daily_budget_usd: daily,
        monthly_budget_usd: monthly,
        spent_today_usd: 0.0,
        spent_month_usd: 0.0,
        circuit_broken: false,
        circuit_reason: None,
        status: "active".into(),
        created_at: 1,
        updated_at: now_ms(),
    }
}

fn bind(db: &OsDb, scope: &str, id: &str, profile: Option<&str>, patch: Value, priority: i64) {
    db.save_scope_role_binding(&ScopeRoleBinding {
        binding_id: format!("{scope}:{id}:writer"),
        scope_type: scope.into(),
        scope_id: id.into(),
        role_id: "writer".into(),
        profile_id: profile.map(str::to_owned),
        override_json: patch.to_string(),
        priority,
        created_at: 1,
        updated_at: 1,
    })
    .unwrap();
}

fn step(id: &str, owner: &str) -> Value {
    json!({"id": id, "title": id, "owner_role": owner, "expected_outputs": [id]})
}

fn definition(id: &str, version: i64, steps: Vec<Value>) -> Value {
    json!({"id":id, "version":version, "scope":"video", "title":"Episode",
        "steps":steps, "role_overrides":[], "gates":[], "pitfall_notes":["check audio"]})
}

fn read_definition(db: &OsDb, method: &str, version: i64) -> Value {
    let row = db.sop_method_version(method, version).unwrap().unwrap();
    serde_json::from_str(&row.definition_json).unwrap()
}

fn file_db(name: &str) -> (DbConfig, OsDb, OsDb) {
    let path = std::env::temp_dir().join(format!(
        "meridian-{name}-{}-{}.db",
        std::process::id(),
        now_ms()
    ));
    let config = DbConfig::file(path);
    let first = OsDb::open(&config).unwrap();
    let second = OsDb::open(&config).unwrap();
    (config, first, second)
}

mod playbooks;

mod mcn;
