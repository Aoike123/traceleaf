use std::path::{Path, PathBuf};

use os_core::{
    path_guard::{
        has_tilde_prefix, paths_overlap, resolve_canonical_or_ancestor, resolve_real_root,
    },
    time::now_ms,
};
use os_db::{Workspace, rusqlite::OptionalExtension};
use os_pool::{EndpointKind, PoolEndpoint};

use super::endpoints::load_pool_endpoints;
use crate::{
    MeridianApp,
    dto::{BootstrapState, WorkspaceSummary},
    error::AppError,
    turn_service::thread_summary_from_db,
};

fn check_non_overlapping(label: &str, a: &Path, b_label: &str, b: &Path) -> Result<(), AppError> {
    let resolved_a = resolve_canonical_or_ancestor(a)?;
    let resolved_b = resolve_canonical_or_ancestor(b)?;
    if paths_overlap(&resolved_a, &resolved_b)? {
        return Err(AppError::InvalidArgument(format!(
            "{label} `{}` cannot overlap {b_label} `{}`",
            a.display(),
            b.display()
        )));
    }
    Ok(())
}

pub(crate) fn ensure_workspace_non_overlapping(
    workspace_root: &Path,
    data_dir: &Path,
    worktree_root: &Path,
    endpoints: &[PoolEndpoint],
) -> Result<(), AppError> {
    check_non_overlapping("workspace root", workspace_root, "data_dir", data_dir)?;
    check_non_overlapping(
        "workspace root",
        workspace_root,
        "worktree_root",
        worktree_root,
    )?;
    for ep in endpoints {
        let home = match &ep.endpoint_kind {
            EndpointKind::CliOAuth { isolated_home, .. } => Some(isolated_home.as_path()),
            EndpointKind::CliDriver {
                isolated_home: Some(isolated_home),
                ..
            } => Some(isolated_home.as_path()),
            _ => None,
        };
        if let Some(home) = home {
            if has_tilde_prefix(home) {
                return Err(AppError::InvalidArgument(format!(
                    "cli isolated_home for endpoint `{}` cannot use unexpanded `~`: {}",
                    ep.id,
                    home.display()
                )));
            }
            check_non_overlapping(
                "workspace root",
                workspace_root,
                &format!("cli isolated_home `{}`", ep.id),
                home,
            )?;
        }
    }
    Ok(())
}

impl WorkspaceSummary {
    /// Revalidate a stored registration before granting filesystem access to it.
    pub fn canonical_root(&self) -> Result<PathBuf, AppError> {
        let stored = Path::new(&self.root_path);
        let root = resolve_real_root(stored)?;
        if root != stored {
            return Err(AppError::InvalidArgument(
                "workspace root is no longer canonical".into(),
            ));
        }
        Ok(root)
    }
}

impl MeridianApp {
    pub async fn get_bootstrap_state(&self) -> Result<BootstrapState, AppError> {
        let db = self.db.clone();
        let (workspaces, threads) = tokio::task::spawn_blocking(move || {
            let workspaces = db.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, studio_id, root_path, display_name, fingerprint, created_at_ms, last_opened_ms
                     FROM workspaces ORDER BY last_opened_ms DESC",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok(WorkspaceSummary {
                        id: row.get(0)?,
                        studio_id: row.get(1)?,
                        root_path: row.get(2)?,
                        display_name: row.get(3)?,
                        fingerprint: row.get(4)?,
                        created_at_ms: row.get(5)?,
                        last_opened_ms: row.get(6)?,
                    })
                })?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })?;
            let notices = db.list_config_notices()?;
            let threads = db.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, workspace_id, studio_id, parent_thread_id, role_id, title, active_leaf_id,
                            track_json, ext_session_id, isolation_ref, status, archived, created_at_ms, updated_at_ms,
                            combo_hub_id, employee_id, usage_priority_json, usage_priority_explicit, pinned_pool_id
                     FROM threads WHERE archived = 0 ORDER BY updated_at_ms DESC",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok(os_db::Thread {
                        id: row.get(0)?,
                        workspace_id: row.get(1)?,
                        studio_id: row.get(2)?,
                        parent_thread_id: row.get(3)?,
                        role_id: row.get(4)?,
                        title: row.get(5)?,
                        active_leaf_id: row.get(6)?,
                        track_json: row.get(7)?,
                        ext_session_id: row.get(8)?,
                        isolation_ref: row.get(9)?,
                        status: row.get(10)?,
                        archived: row.get(11)?,
                        created_at_ms: row.get(12)?,
                        updated_at_ms: row.get(13)?,
                        combo_hub_id: row.get(14)?,
                        employee_id: row.get(15)?,
                        usage_priority_json: row.get(16)?,
                        usage_priority_explicit: row.get(17)?,
                        pinned_pool_id: row.get(18)?,
                    })
                })?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })?;
            let threads = threads
                .into_iter()
                .map(|row| {
                    let missing = notices.get(&("thread".to_string(), row.id.clone())).cloned();
                    thread_summary_from_db(row, missing)
                })
                .collect::<Result<_, _>>()?;
            Ok::<_, AppError>((workspaces, threads))
        })
        .await
        .map_err(|e| AppError::Runtime(format!("bootstrap query failed: {e}")))??;

        let attention_pending = self.list_attention_queue(Some(false)).await?;
        let pool_endpoints = self.list_pool_endpoints().await?;
        let role_routes = self.list_role_routes().await?;
        let telemetry = self.get_telemetry_overview(None).await?;
        let departments = self.list_departments().await?;
        let employees = self.list_employees(None).await?;
        let combo_hubs = self.list_combo_hubs().await?;
        let recent_media_jobs = self.list_recent_media_jobs(None, Some(50)).await?;
        let db = self.db.clone();
        let method_combo_bindings = tokio::task::spawn_blocking(move || {
            Ok::<_, AppError>(
                db.list_method_combo_bindings()?
                    .into_iter()
                    .map(crate::org_service::binding_to_dto)
                    .collect(),
            )
        })
        .await
        .map_err(|e| AppError::Runtime(format!("list method combo bindings failed: {e}")))??;

        Ok(BootstrapState {
            app_version: self.app_version.clone(),
            db_path: self.db_path.clone(),
            studios: self.studios.manifests(),
            workspaces,
            threads,
            attention_pending_count: attention_pending.len(),
            pool_endpoints,
            role_routes,
            telemetry,
            departments,
            employees,
            combo_hubs,
            method_combo_bindings,
            recent_media_jobs,
            studio_descriptors: self.studios.descriptors(),
            media_driver_descriptors: self.media_drivers.descriptors(),
            cli_presets: self.list_cli_driver_presets(),
            llm_protocol_descriptors: self.llm_protocol_registry.descriptors().to_vec(),
            cli_protocol_descriptors: self.cli_protocol_registry.descriptors().to_vec(),
        })
    }

    pub async fn register_workspace(
        &self,
        studio_id: &str,
        root_path: &str,
        display_name: Option<String>,
    ) -> Result<WorkspaceSummary, AppError> {
        let studio_id = studio_id.trim().to_owned();
        if studio_id.is_empty() || root_path.trim().is_empty() {
            return Err(AppError::InvalidArgument(
                "studio_id and root_path must not be empty".into(),
            ));
        }
        if self.studios.get(&studio_id).is_none() {
            return Err(AppError::NotFound(format!("unknown studio `{studio_id}`")));
        }

        let raw_root = PathBuf::from(root_path);
        let db = self.db.clone();
        let data_dir = self.data_dir.clone();
        let worktree_root = self.code_studio.supervisor().config().root.clone();
        tokio::task::spawn_blocking(move || {
            let canonical = resolve_real_root(&raw_root)?;
            let endpoints = load_pool_endpoints(&db, &data_dir)?;
            ensure_workspace_non_overlapping(&canonical, &data_dir, &worktree_root, &endpoints)?;
            let canonical_root = canonical.to_string_lossy().into_owned();
            let now = now_ms();

            let existing = db.with_conn(|conn| {
                conn.query_row(
                    "SELECT id, studio_id, root_path, display_name, fingerprint, created_at_ms, last_opened_ms
                     FROM workspaces WHERE root_path = ?1",
                    [&canonical_root],
                    |row| {
                        Ok(Workspace {
                            id: row.get(0)?,
                            studio_id: row.get(1)?,
                            root_path: row.get(2)?,
                            display_name: row.get(3)?,
                            fingerprint: row.get(4)?,
                            created_at_ms: row.get(5)?,
                            last_opened_ms: row.get(6)?,
                        })
                    },
                )
                .optional()
                .map_err(os_db::DbError::from)
            })?;

            if let Some(existing) = existing {
                if existing.studio_id != studio_id {
                    return Err(AppError::Conflict(format!(
                        "workspace root `{canonical_root}` is already registered to studio `{}`",
                        existing.studio_id
                    )));
                }
                db.relink_workspace(&existing.id, &canonical_root, now)?;
                return Ok(WorkspaceSummary {
                    id: existing.id,
                    studio_id: existing.studio_id,
                    root_path: canonical_root,
                    display_name: existing.display_name,
                    fingerprint: existing.fingerprint,
                    created_at_ms: existing.created_at_ms,
                    last_opened_ms: now,
                });
            }

            let resolved_name = display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    canonical
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| canonical_root.clone());

            let ws = Workspace {
                id: os_core::id::next_id("ws"),
                studio_id,
                root_path: canonical_root,
                display_name: resolved_name,
                fingerprint: None,
                created_at_ms: now,
                last_opened_ms: now,
            };
            db.insert_workspace(&ws)?;
            Ok(WorkspaceSummary {
                id: ws.id,
                studio_id: ws.studio_id,
                root_path: ws.root_path,
                display_name: ws.display_name,
                fingerprint: ws.fingerprint,
                created_at_ms: ws.created_at_ms,
                last_opened_ms: ws.last_opened_ms,
            })
        })
        .await
        .map_err(|e| AppError::Runtime(format!("register workspace failed: {e}")))?
    }
}
