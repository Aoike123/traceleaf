//! Role bindings and versioned SOP catalog reads share one database snapshot per request.

use crate::{
    Account, DbError, OsDb, PlaybookRun, RoleProfile, ScopeRoleBinding, SopMethod,
    SopMethodVersion, select_rows,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::io::{Error, ErrorKind};

/// Inputs for one role, all read from the same SQLite snapshot.
pub struct RoleBindingRows {
    pub profiles: Vec<RoleProfile>,
    pub bindings: Vec<ScopeRoleBinding>,
    pub account: Option<Account>,
    pub method: Option<SopMethod>,
}

fn next_version(conn: &Connection, id: &str) -> Result<i64, DbError> {
    // A head saved through save_sop_method may still need its first snapshot.
    let latest: i64 = conn.query_row(
        "SELECT max(coalesce((SELECT max(version_num) FROM sop_method_versions WHERE method_id=?1),0),
                    coalesce((SELECT version FROM sop_methods WHERE id=?1),0))",
        [id], |r| r.get(0),
    )?;
    latest
        .checked_add(1)
        .ok_or_else(|| DbError::Conflict(format!("SOP {id} version exhausted")))
}

impl OsDb {
    insert!(insert_playbook_run, PlaybookRun);
    lookup!(playbook_run, PlaybookRun, id: &str);

    pub fn update_playbook_run_override(
        &self,
        id: &str,
        run_override_json: Option<&str>,
    ) -> Result<Option<PlaybookRun>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "UPDATE playbook_runs SET run_override_json=?2 WHERE id=?1 RETURNING *",
                    params![id, run_override_json],
                    PlaybookRun::read,
                )
                .optional()?)
        })
    }

    pub fn count_playbook_trial_runs(&self, method_id: &str, version: i64) -> Result<i64, DbError> {
        self.with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT count(*) FROM playbook_trial_runs WHERE method_id=?1 AND version=?2",
                params![method_id, version],
                |row| row.get(0),
            )?)
        })
    }

    lookup!(role_profile, RoleProfile, profile_id: &str);

    pub fn role_profile_for_tier(
        &self,
        role_id: &str,
        tier: &str,
    ) -> Result<Option<RoleProfile>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT * FROM role_profiles WHERE role_id=?1 AND tier=?2",
                    [role_id, tier],
                    RoleProfile::read,
                )
                .optional()?)
        })
    }

    pub fn list_role_profiles(&self, role_id: &str) -> Result<Vec<RoleProfile>, DbError> {
        self.select(
            "SELECT * FROM role_profiles WHERE role_id=?1 ORDER BY tier",
            [role_id],
            RoleProfile::read,
        )
    }

    /// List all role tiers in display order with their resolved endpoint pool, in one read.
    pub fn role_profiles_with_pools(&self) -> Result<Vec<(RoleProfile, Option<String>)>, DbError> {
        self.select(
            "SELECT p.*, e.pool_id FROM role_profiles p LEFT JOIN pool_endpoints e
            ON e.id=p.pool_endpoint_id ORDER BY p.role_id, p.tier",
            [],
            |row| Ok((RoleProfile::read(row)?, row.get("pool_id")?)),
        )
    }

    pub fn save_role_profile(&self, profile: &RoleProfile) -> Result<(), DbError> {
        self.with_conn(|conn| {
            profile.write(conn, "ON CONFLICT(profile_id) DO UPDATE SET
                role_id=excluded.role_id, tier=excluded.tier, name=excluded.name, pool_endpoint_id=excluded.pool_endpoint_id,
                model=excluded.model, reasoning_effort=excluded.reasoning_effort,
                daily_token_cap=excluded.daily_token_cap, updated_at=excluded.updated_at")?;
            Ok(())
        })
    }

    lookup!(scope_role_binding, ScopeRoleBinding, binding_id: &str);

    pub fn list_scope_role_bindings(
        &self,
        scope_type: &str,
        scope_id: &str,
    ) -> Result<Vec<ScopeRoleBinding>, DbError> {
        self.select(
            "SELECT * FROM scope_role_bindings WHERE scope_type=?1 AND scope_id=?2 ORDER BY role_id",
            [scope_type, scope_id],
            ScopeRoleBinding::read,
        )
    }

    pub fn save_scope_role_binding(&self, binding: &ScopeRoleBinding) -> Result<(), DbError> {
        self.with_conn(|conn| {
            binding.write(
                conn,
                "ON CONFLICT(scope_type,scope_id,role_id) DO UPDATE SET
                profile_id=excluded.profile_id, override_json=excluded.override_json,
                priority=excluded.priority, updated_at=excluded.updated_at",
            )?;
            Ok(())
        })
    }

    pub fn delete_scope_role_binding(&self, binding_id: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            Ok(conn.execute(
                "DELETE FROM scope_role_bindings WHERE binding_id=?1",
                [binding_id],
            )? == 1)
        })
    }

    pub fn role_binding_rows(
        &self,
        role_id: &str,
        workspace_id: Option<&str>,
        account_id: Option<&str>,
        method_id: Option<&str>,
    ) -> Result<RoleBindingRows, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let account = tx
                .query_row(
                    "SELECT * FROM accounts WHERE account_id=?1",
                    [account_id],
                    Account::read,
                )
                .optional()?;
            let workspace = workspace_id.or_else(|| account.as_ref()?.workspace_id.as_deref());
            let profiles = select_rows(
                &tx,
                "SELECT * FROM role_profiles WHERE role_id=?1",
                [role_id],
                RoleProfile::read,
            )?;
            let bindings = select_rows(
                &tx,
                "SELECT * FROM scope_role_bindings WHERE role_id=?1 AND
                 (scope_type='global' OR (scope_type='workspace' AND scope_id=?2)
                  OR (scope_type='account' AND scope_id=?3)) ORDER BY priority DESC, binding_id",
                params![role_id, workspace, account_id],
                ScopeRoleBinding::read,
            )?;
            let method = tx
                .query_row(
                    "SELECT * FROM sop_methods WHERE id=?1",
                    [method_id],
                    SopMethod::read,
                )
                .optional()?;
            tx.commit()?;
            Ok(RoleBindingRows {
                profiles,
                bindings,
                account,
                method,
            })
        })
    }

    pub fn list_sop_methods(&self, studio_id: Option<&str>) -> Result<Vec<SopMethod>, DbError> {
        self.select(
            "SELECT * FROM sop_methods WHERE ?1 IS NULL OR studio_id=?1 ORDER BY studio_id, title, id",
            [studio_id],
            SopMethod::read,
        )
    }

    lookup!(sop_version_by_id, SopMethodVersion, version_id: &str);
    insert!(insert_sop_method_version, SopMethodVersion);

    pub fn sop_method_version(
        &self,
        method_id: &str,
        version: i64,
    ) -> Result<Option<SopMethodVersion>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT * FROM sop_method_versions WHERE method_id=?1 AND version_num=?2",
                    params![method_id, version],
                    SopMethodVersion::read,
                )
                .optional()?)
        })
    }

    pub fn list_sop_method_versions(
        &self,
        method_id: &str,
    ) -> Result<Vec<SopMethodVersion>, DbError> {
        self.select(
            "SELECT * FROM sop_method_versions WHERE method_id=?1 ORDER BY version_num",
            [method_id],
            SopMethodVersion::read,
        )
    }

    /// Load heads and their ordered revisions in the same SQLite read snapshot.
    pub fn sop_catalog(
        &self,
        method_id: Option<&str>,
    ) -> Result<Vec<(SopMethod, Vec<SopMethodVersion>)>, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let (heads, versions) = if let Some(id) = method_id {
                (
                    select_rows(
                        &tx,
                        "SELECT * FROM sop_methods WHERE id=?1",
                        [id],
                        SopMethod::read,
                    )?,
                    select_rows(
                        &tx,
                        "SELECT * FROM sop_method_versions WHERE method_id=?1 ORDER BY version_num",
                        [id],
                        SopMethodVersion::read,
                    )?,
                )
            } else {
                (
                    select_rows(
                        &tx,
                        "SELECT * FROM sop_methods ORDER BY studio_id, title, id",
                        [],
                        SopMethod::read,
                    )?,
                    select_rows(
                        &tx,
                        "SELECT * FROM sop_method_versions ORDER BY method_id, version_num",
                        [],
                        SopMethodVersion::read,
                    )?,
                )
            };
            tx.commit()?;
            let mut grouped = std::collections::HashMap::<_, Vec<_>>::new();
            for version in versions {
                grouped
                    .entry(version.method_id.clone())
                    .or_default()
                    .push(version);
            }
            Ok(heads
                .into_iter()
                .map(|head| {
                    let versions = grouped.remove(&head.id).unwrap_or_default();
                    (head, versions)
                })
                .collect())
        })
    }

    pub fn next_sop_method_version(&self, id: &str) -> Result<i64, DbError> {
        self.with_conn(|conn| next_version(conn, id))
    }

    /// Compare the complete previous head, archive it if it has no snapshot,
    /// then commit the new snapshot and active row together. False indicates a stale head.
    pub fn commit_sop_method_version(
        &self,
        head: &SopMethod,
        snapshot: &SopMethodVersion,
        previous: Option<(&SopMethod, &SopMethodVersion)>,
    ) -> Result<bool, DbError> {
        let valid_pair = |method: &SopMethod, version: &SopMethodVersion| {
            method.id == version.method_id && method.version == version.version_num
        };
        let valid_sequence = match previous {
            None => head.version == 1,
            Some((old, baseline)) => {
                old.id == head.id && valid_pair(old, baseline) && old.version < head.version
            }
        };
        if !valid_sequence
            || !valid_pair(head, snapshot)
            || head.method_json != snapshot.definition_json
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "inconsistent SOP version or snapshot",
            )
            .into());
        }
        self.write_transaction(|tx| {
            let current = tx.query_row(
                "SELECT * FROM sop_methods WHERE id=?1", [&head.id], SopMethod::read,
            ).optional()?;
            if current.as_ref() != previous.map(|(old, _)| old)
                || next_version(tx, &head.id)? != head.version {
                return Ok(false);
            }
            if let Some((old, baseline)) = previous {
                let archived: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sop_method_versions WHERE method_id=?1 AND version_num=?2)",
                    params![old.id, old.version],
                    |row| row.get(0),
                )?;
                if !archived {
                    baseline.write(tx, "")?;
                }
                snapshot.write(tx, "")?;
                tx.execute(
                    "UPDATE sop_methods SET studio_id=?2, title=?3, version=?4,
                     method_json=?5, gates_json=?6, updated_at_ms=?7 WHERE id=?1",
                    params![
                        head.id, head.studio_id, head.title, head.version, head.method_json,
                        head.gates_json, head.updated_at_ms,
                    ],
                )?;
            } else {
                head.write(tx, "")?;
                snapshot.write(tx, "")?;
            }
            Ok(true)
        })
    }
}
