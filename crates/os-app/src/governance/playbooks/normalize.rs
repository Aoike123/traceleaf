use os_governance::{GateEvaluator, RoleRoute};
use serde_json::{Value, json};

use crate::{dto::ProfileBinding, error::AppError};

pub(in crate::governance) fn profile_binding(
    profile: os_db::RoleProfile,
    route: Option<&RoleRoute>,
    endpoint_pool: Option<String>,
) -> ProfileBinding {
    let primary_pool_id = endpoint_pool
        .or_else(|| profile.pool_endpoint_id.clone())
        .or_else(|| route.map(|r| r.primary_pool_id.clone()))
        .unwrap_or_default();
    let fallback_pool_ids = route
        .into_iter()
        .flat_map(|r| &r.fallback_pool_ids)
        .filter(|id| *id != &primary_pool_id)
        .cloned()
        .collect();
    ProfileBinding {
        responsibility: profile.name.clone(),
        sandbox: "read-only".into(),
        profile,
        primary_pool_id,
        fallback_pool_ids,
    }
}

pub(in crate::governance) fn stored_json(raw: &str) -> Result<Value, AppError> {
    serde_json::from_str(raw).map_err(|e| AppError::Database(e.to_string()))
}

pub(in crate::governance) fn override_list(body: &Value) -> Result<Vec<Value>, AppError> {
    let mut patches = match &body["role_overrides"] {
        Value::Null => vec![],
        Value::Array(list) => list.clone(),
        Value::Object(map) => map
            .iter()
            .map(|(role, v)| {
                let mut patch = v.clone();
                let object = patch
                    .as_object_mut()
                    .ok_or_else(|| AppError::Database("invalid role override".into()))?;
                object.insert("role_id".into(), json!(role));
                Ok(patch)
            })
            .collect::<Result<_, AppError>>()?,
        _ => return Err(AppError::Database("invalid role_overrides".into())),
    };
    for patch in &mut patches {
        let fields = patch
            .as_object_mut()
            .ok_or_else(|| AppError::Database("invalid role override".into()))?;
        for (source, wire) in [("tier", "tier_id"), ("pool_endpoint_id", "pool_id")] {
            if let Some(value) = fields.remove(source) {
                fields.entry(wire).or_insert(value);
            }
        }
    }
    Ok(patches)
}

pub(super) fn method_version(
    version: i64,
    mut body: Value,
    gates: Value,
) -> Result<Value, AppError> {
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
            .ok_or_else(|| AppError::Database("invalid SOP step".into()))?;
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

pub(super) fn snapshot_version(version: i64, raw: &str) -> Result<Value, AppError> {
    let body = stored_json(raw)?;
    let gates = body.get("gates").cloned().unwrap_or_else(|| json!([]));
    method_version(version, body, gates)
}
