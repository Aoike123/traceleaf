use std::collections::{BTreeMap, HashMap};

use os_core::time::now_ms;
use os_db::{
    SopMethod,
    rusqlite::{OptionalExtension, params},
};
use os_governance::AttentionItem;
use serde_json::{Value, json};

use super::normalize::{method_version, profile_binding, snapshot_version, stored_json};
use crate::{
    MeridianApp,
    catalog::list_role_routes_sync,
    dto::{CanaryView, ProfileTier, UnifiedMethod},
    error::AppError,
    governance::attention::list_attention_queue_sync,
};

fn catalog_views(
    app: &MeridianApp,
    id: Option<&str>,
    pending: Vec<AttentionItem>,
) -> Result<Vec<UnifiedMethod>, AppError> {
    let archived: std::collections::HashSet<String> = app.db.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT method_id FROM archived_sop_methods")?;
        let ids = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids.into_iter().collect())
    })?;
    let catalog = app.db.sop_catalog(id)?;
    let catalog: Vec<_> = catalog
        .into_iter()
        .filter(|(head, _)| !archived.contains(&head.id))
        .collect();
    let candidates: Vec<_> = catalog
        .iter()
        .flat_map(|(head, versions)| {
            versions
                .iter()
                .filter(|v| v.canary_state == "canary" && v.version_num > head.version)
                .map(|v| (head.id.clone(), head.version, v.version_num))
        })
        .collect();
    let mut remaining = app.scheduler.active_canary_trials(&candidates)?;
    let mut changes = HashMap::new();
    for item in pending {
        let v = item.payload_json;
        if v["gate"] == "sop"
            && v["version"].is_i64()
            && matches!(v["action"].as_str(), Some("canary" | "rollback"))
            && let Some(id) = v["method_id"].as_str()
        {
            changes
                .entry(id.to_owned())
                .or_insert_with(|| json!({"action": v["action"], "version": v["version"]}));
        }
    }
    catalog
        .into_iter()
        .map(|(head, snapshots)| {
            let pending = changes.remove(&head.id);
            method_view(head, snapshots, &mut remaining, pending)
        })
        .collect()
}

fn method_view(
    head: SopMethod,
    snapshots: Vec<os_db::SopMethodVersion>,
    remaining: &mut HashMap<(String, i64), u32>,
    pending_change: Option<Value>,
) -> Result<UnifiedMethod, AppError> {
    let mut versions = Vec::with_capacity(snapshots.len());
    let mut canary = None;
    for snapshot in snapshots {
        versions.push(snapshot_version(
            snapshot.version_num,
            &snapshot.definition_json,
        )?);
        if let Some(remaining) = remaining.remove(&(snapshot.method_id, snapshot.version_num)) {
            canary = Some(CanaryView {
                version: snapshot.version_num,
                remaining,
            });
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

pub(super) fn method_by_id(app: &MeridianApp, id: &str) -> Result<UnifiedMethod, AppError> {
    catalog_views(app, Some(id), Vec::new())?
        .pop()
        .ok_or_else(|| AppError::NotFound(format!("SOP {id}")))
}

impl MeridianApp {
    pub(crate) async fn publish_workshop_revision(
        &self,
        id: String,
        scope: String,
        title: String,
        mut body: Value,
    ) -> Result<UnifiedMethod, AppError> {
        let saved = self.db.write_async(move |tx| {
            let latest: Option<i64> = tx.query_row(
                "SELECT MAX(v) FROM (SELECT version AS v FROM sop_methods WHERE id = ?1
                     UNION ALL SELECT version_num FROM sop_method_versions WHERE method_id = ?1)",
                [&id], |r| r.get(0),
            )?;
            let next = latest.unwrap_or(0).checked_add(1)
                .ok_or_else(|| os_db::DbError::Conflict(format!("SOP {id} version exhausted")))?;
            body["version"] = json!(next);
            let definition = body.to_string();
            let now = now_ms();
            let head = params![id, scope, title, next, definition, body["gates"].to_string(), now];
            if latest.is_none() {
                tx.execute(
                    "INSERT INTO sop_methods (id, studio_id, title, version, method_json, gates_json, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", head,
                )?;
            } else {
                // A legacy head can predate the immutable version history.
                tx.execute(
                    "INSERT INTO sop_method_versions (version_id, method_id, version_num, definition_json,
                          changelog, canary_state, created_by, created_at)
                     SELECT id || ':v' || version, id, version,
                          json_set(CASE WHEN json_type(method_json) = 'object' THEN method_json
                                        ELSE json_object('template', json(method_json)) END,
                                   '$.id', id, '$.scope', studio_id, '$.title', title,
                                   '$.version', version, '$.gates', json(gates_json)),
                          'Imported existing SOP', 'active', 'migration', updated_at_ms
                     FROM sop_methods s WHERE id = ?1 AND NOT EXISTS (
                         SELECT 1 FROM sop_method_versions WHERE method_id = s.id AND version_num = s.version)",
                    [&id],
                )?;
            }
            tx.execute(
                "INSERT INTO sop_method_versions (version_id, method_id, version_num, definition_json,
                      changelog, canary_state, created_by, created_at)
                 VALUES (?1 || ':v' || ?2, ?1, ?2, ?3, 'Saved via Workshop', 'active', 'creator', ?4)",
                params![id, next, definition, now],
            )?;
            if latest.is_some() {
                tx.execute(
                    "UPDATE sop_methods SET studio_id=?2, title=?3, version=?4, method_json=?5,
                         gates_json=?6, updated_at_ms=?7 WHERE id=?1", head,
                )?;
            }
            tx.execute("DELETE FROM archived_sop_methods WHERE method_id = ?1", [&id])?;

            let mut history = tx.prepare(
                "SELECT version_num, definition_json FROM sop_method_versions WHERE method_id=?1 ORDER BY version_num",
            )?;
            let versions = history.query_map([&id], |r| {
                snapshot_version(r.get(0)?, &r.get::<_, String>(1)?).map_err(|e| {
                    os_db::rusqlite::Error::FromSqlConversionFailure(1, os_db::rusqlite::types::Type::Text, Box::new(e))
                })
            })?
                .collect::<Result<Vec<_>, _>>()?;
            let pending: Option<(String, i64)> = tx.query_row(
                "SELECT payload_json ->> 'action', payload_json ->> 'version' FROM attention_queue
                 WHERE status='pending' AND payload_json ->> 'gate'='sop' AND payload_json ->> 'method_id'=?1
                   AND payload_json ->> 'action' IN ('canary','rollback') AND json_type(payload_json,'$.version')='integer'
                 ORDER BY priority DESC, created_at_ms LIMIT 1", [&id], |r| Ok((r.get(0)?, r.get(1)?)),
            ).optional()?;
            Ok(UnifiedMethod {
                id, scope, title, active_version: next, versions, canary: None,
                pending_change: pending.map(|(action, version)| json!({ "action": action, "version": version })),
            })
        }).await?;
        Ok(saved)
    }

    pub async fn list_role_profiles(&self) -> Result<Vec<ProfileTier>, AppError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<ProfileTier>, AppError> {
            let routes = list_role_routes_sync(&db)?;
            let mut by_role = HashMap::new();
            for view in &routes {
                by_role
                    .entry(view.route.role_id.as_str())
                    .and_modify(|r| *r = None)
                    .or_insert(Some(&view.route));
            }
            let mut tiers = BTreeMap::new();
            for (profile, endpoint_pool) in db.role_profiles_with_pools()? {
                let route = by_role.get(profile.role_id.as_str()).copied().flatten();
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
                    .push(profile_binding(profile, route, endpoint_pool));
            }
            Ok(tiers.into_values().collect())
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list role profiles failed: {e}")))?
    }

    pub async fn list_unified_methods(&self) -> Result<Vec<UnifiedMethod>, AppError> {
        let app = self.clone();
        tokio::task::spawn_blocking(move || {
            let pending = list_attention_queue_sync(&app.db, None)?;
            catalog_views(&app, None, pending)
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list unified methods failed: {e}")))?
    }
}
