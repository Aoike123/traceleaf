//! Role/studio routing and fallback chains backed by `role_routes`.
//!
//! A pool-only route uses `{ "pool_id": "..." }` in `primary_track_json`.
//! Full execution tracks share that field. The fallback chain stores an
//! ordered JSON array of pool ids.

use std::collections::HashSet;

use os_core::OsError;
use os_db::OsDb;
use serde_json::Value;

use crate::RoleRoute;

const UPSERT_ROUTE_SQL: &str = r#"
INSERT INTO role_routes
    (role_id, studio_id, primary_track_json, fallback_chain_json, updated_at_ms)
VALUES
    (?1, ?2, COALESCE(?4, json_object('pool_id', ?3)), ?5, ?6)
ON CONFLICT(role_id, studio_id) DO UPDATE SET
    primary_track_json = CASE
        WHEN ?4 IS NOT NULL OR NOT json_valid(role_routes.primary_track_json)
        THEN excluded.primary_track_json
        WHEN COALESCE(
            json_extract(role_routes.primary_track_json, '$.pool_id'),
            json_extract(role_routes.primary_track_json, '$.primary_pool_id'),
            json_extract(role_routes.primary_track_json, '$.track_id'),
            json_extract(role_routes.primary_track_json, '$.pool_chain[0]')
        ) = ?3
        THEN role_routes.primary_track_json
        ELSE excluded.primary_track_json
    END,
    fallback_chain_json = excluded.fallback_chain_json,
    updated_at_ms = excluded.updated_at_ms
"#;

#[derive(Clone, Debug)]
pub struct SqliteRoleRouteTable {
    db: OsDb,
}

impl SqliteRoleRouteTable {
    /// Creates a route table backed by `db`.
    #[must_use]
    pub fn new(db: OsDb) -> Self {
        Self { db }
    }

    /// Alias for [`Self::new`].
    #[must_use]
    pub fn open(db: OsDb) -> Self {
        Self::new(db)
    }

    /// Returns a reference to the underlying database handle.
    #[must_use]
    pub fn db(&self) -> &OsDb {
        &self.db
    }

    /// Inserts or updates a route without overwriting an existing full track when the primary pool is unchanged.
    ///
    /// # Errors
    /// Returns [`OsError::InvalidArgument`] if identifiers or fallbacks are invalid, or [`OsError::Storage`] on DB failure.
    pub fn upsert(&self, route: &RoleRoute) -> Result<(), OsError> {
        self.upsert_with_track(route, None)
    }

    /// An explicit track replaces the stored JSON. A pool-only edit retains
    /// the current track when the primary pool stays the same.
    ///
    /// # Errors
    /// Returns [`OsError::InvalidArgument`] if `route` or `primary_track_json` is invalid,
    /// or [`OsError::Storage`] on database failure.
    pub fn upsert_with_track(
        &self,
        route: &RoleRoute,
        primary_track_json: Option<&Value>,
    ) -> Result<(), OsError> {
        validate_route(route)?;
        if let Some(track) = primary_track_json {
            validate_primary_track_json(track)?;
        }
        let fallback_chain_json = serde_json::to_string(&route.fallback_pool_ids)
            .map_err(|error| OsError::InvalidArgument(format!("ROLE_ROUTE_FALLBACK: {error}")))?;
        let updated_at_ms = crate::util::now_ms();

        self.db
            .with_conn(|conn| {
                conn.execute(
                    UPSERT_ROUTE_SQL,
                    (
                        route.role_id.as_str(),
                        route.studio_id.as_str(),
                        route.primary_pool_id.as_str(),
                        primary_track_json.map(Value::to_string),
                        fallback_chain_json.as_str(),
                        updated_at_ms,
                    ),
                )?;
                Ok(())
            })
            .map_err(OsError::from)?;

        Ok(())
    }

    /// Alias for [`Self::upsert`].
    ///
    /// # Errors
    /// Propagates errors from [`Self::upsert`].
    pub fn set(&self, route: &RoleRoute) -> Result<(), OsError> {
        self.upsert(route)
    }

    /// Alias for [`Self::upsert`].
    ///
    /// # Errors
    /// Propagates errors from [`Self::upsert`].
    pub fn save(&self, route: &RoleRoute) -> Result<(), OsError> {
        self.upsert(route)
    }

    /// Loads a route for `(role_id, studio_id)` if present.
    ///
    /// # Errors
    /// Returns [`OsError::InvalidArgument`] if either key is blank, or [`OsError::Storage`] on DB/decode failure.
    pub fn get(&self, role_id: &str, studio_id: &str) -> Result<Option<RoleRoute>, OsError> {
        if role_id.trim().is_empty() || studio_id.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "role_id and studio_id must not be empty".to_string(),
            ));
        }
        self.db
            .with_conn(|conn| {
                Self::get_from_conn(conn, role_id, studio_id)
                    .map_err(|e| os_db::DbError::InvalidData(e.to_string()))
            })
            .map_err(OsError::from)
    }

    /// Loads a route for `(role_id, studio_id)` using an existing SQLite connection/transaction.
    pub fn get_from_conn(
        conn: &os_db::rusqlite::Connection,
        role_id: &str,
        studio_id: &str,
    ) -> Result<Option<RoleRoute>, OsError> {
        if role_id.trim().is_empty() || studio_id.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "role_id and studio_id must not be empty".to_string(),
            ));
        }

        let mut statement = conn
            .prepare(
                "SELECT primary_track_json, fallback_chain_json \
                 FROM role_routes WHERE role_id = ?1 AND studio_id = ?2",
            )
            .map_err(os_db::DbError::from)?;
        let mut rows = statement
            .query((role_id, studio_id))
            .map_err(os_db::DbError::from)?;
        let stored = if let Some(row) = rows.next().map_err(os_db::DbError::from)? {
            Some((
                row.get::<_, String>(0).map_err(os_db::DbError::from)?,
                row.get::<_, String>(1).map_err(os_db::DbError::from)?,
            ))
        } else {
            None
        };

        stored
            .map(|(primary, fallback)| {
                decode_role_route(
                    role_id.to_string(),
                    studio_id.to_string(),
                    &primary,
                    &fallback,
                )
            })
            .transpose()
    }

    /// Alias for [`Self::get`].
    ///
    /// # Errors
    /// Propagates errors from [`Self::get`].
    pub fn load(&self, role_id: &str, studio_id: &str) -> Result<Option<RoleRoute>, OsError> {
        self.get(role_id, studio_id)
    }

    /// Alias for [`Self::list_for_studio`].
    ///
    /// # Errors
    /// Propagates errors from [`Self::list_for_studio`].
    pub fn routes_for_studio(&self, studio_id: &str) -> Result<Vec<RoleRoute>, OsError> {
        self.list_for_studio(studio_id)
    }

    /// Lists all routes configured for `studio_id`, ordered by `role_id ASC`.
    ///
    /// # Errors
    /// Returns [`OsError::InvalidArgument`] if `studio_id` is blank, or [`OsError::Storage`] on DB/decode failure.
    pub fn list_for_studio(&self, studio_id: &str) -> Result<Vec<RoleRoute>, OsError> {
        if studio_id.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "studio_id must not be empty".to_string(),
            ));
        }

        let stored = self
            .db
            .with_conn(|conn| {
                let mut statement = conn.prepare(
                    "SELECT role_id, primary_track_json, fallback_chain_json \
                     FROM role_routes WHERE studio_id = ?1 ORDER BY role_id ASC",
                )?;
                let mut rows = statement.query((studio_id,))?;
                let mut routes = Vec::new();
                while let Some(row) = rows.next()? {
                    routes.push((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ));
                }
                Ok(routes)
            })
            .map_err(OsError::from)?;

        stored
            .into_iter()
            .map(|(role_id, primary, fallback)| {
                decode_role_route(role_id, studio_id.to_string(), &primary, &fallback)
            })
            .collect()
    }

    /// Lists all routes across all studios, ordered by `studio_id ASC, role_id ASC`.
    ///
    /// # Errors
    /// Returns [`OsError::Storage`] on DB or JSON decode failure.
    pub fn list_all(&self) -> Result<Vec<RoleRoute>, OsError> {
        let stored = self
            .db
            .with_conn(|conn| {
                let mut statement = conn.prepare(
                    "SELECT role_id, studio_id, primary_track_json, fallback_chain_json \
                     FROM role_routes ORDER BY studio_id ASC, role_id ASC",
                )?;
                let mut rows = statement.query(())?;
                let mut routes = Vec::new();
                while let Some(row) = rows.next()? {
                    routes.push((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ));
                }
                Ok(routes)
            })
            .map_err(OsError::from)?;

        stored
            .into_iter()
            .map(|(role_id, studio_id, primary, fallback)| {
                decode_role_route(role_id, studio_id, &primary, &fallback)
            })
            .collect()
    }

    /// Deletes the route for `(role_id, studio_id)`, returning whether a row was removed.
    ///
    /// # Errors
    /// Returns [`OsError::Storage`] on database failure.
    pub fn delete(&self, role_id: &str, studio_id: &str) -> Result<bool, OsError> {
        let changed = self
            .db
            .with_conn(|conn| {
                let changed = conn.execute(
                    "DELETE FROM role_routes WHERE role_id = ?1 AND studio_id = ?2",
                    (role_id, studio_id),
                )?;
                Ok(changed)
            })
            .map_err(OsError::from)?;
        Ok(changed > 0)
    }

    /// Alias for [`Self::delete`].
    ///
    /// # Errors
    /// Propagates errors from [`Self::delete`].
    pub fn remove(&self, role_id: &str, studio_id: &str) -> Result<bool, OsError> {
        self.delete(role_id, studio_id)
    }
}

fn decode_role_route(
    role_id: String,
    studio_id: String,
    primary_raw: &str,
    fallback_raw: &str,
) -> Result<RoleRoute, OsError> {
    Ok(RoleRoute {
        role_id,
        studio_id,
        primary_pool_id: parse_primary_track(primary_raw)?,
        fallback_pool_ids: parse_fallback_chain(fallback_raw)?,
    })
}

fn validate_primary_track_json(track: &Value) -> Result<(), OsError> {
    let valid = match track.get("track").and_then(Value::as_str) {
        Some("adaptive") => track
            .get("pool_chain")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                !arr.is_empty()
                    && arr
                        .iter()
                        .all(|item| item.as_str().is_some_and(|id| !id.trim().is_empty()))
            }),
        _ => track
            .get("pool_id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.trim().is_empty()),
    };
    if !valid {
        return Err(OsError::InvalidArgument(
            "primary track must contain a non-empty pool_id or adaptive pool_chain".into(),
        ));
    }
    Ok(())
}

fn validate_route(route: &RoleRoute) -> Result<(), OsError> {
    if route.role_id.trim().is_empty()
        || route.studio_id.trim().is_empty()
        || route.primary_pool_id.trim().is_empty()
    {
        return Err(OsError::InvalidArgument(
            "role_id, studio_id and primary_pool_id must not be empty".to_string(),
        ));
    }

    let mut fallback_ids = HashSet::new();
    for fallback in &route.fallback_pool_ids {
        if fallback.trim().is_empty() {
            return Err(OsError::InvalidArgument(
                "fallback_pool_ids must not contain empty ids".to_string(),
            ));
        }
        if !fallback_ids.insert(fallback.as_str()) {
            return Err(OsError::InvalidArgument(format!(
                "fallback_pool_ids contains duplicate id `{fallback}`"
            )));
        }
    }
    Ok(())
}

fn parse_primary_track(raw: &str) -> Result<String, OsError> {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        // Tolerate a legacy plain-text track id.
        return Ok(raw.to_string());
    };

    match value {
        Value::String(pool_id) => Ok(pool_id),
        Value::Null => Ok(String::new()),
        Value::Object(map) => ["pool_id", "primary_pool_id", "track_id"]
            .into_iter()
            .find_map(|key| {
                map.get(key)
                    .and_then(Value::as_str)
                    .filter(|id| !id.trim().is_empty())
            })
            .or_else(|| {
                map.get("pool_chain")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_str)
                    .filter(|id| !id.trim().is_empty())
            })
            .map(str::to_string)
            .ok_or_else(|| {
                OsError::Storage(format!(
                    "ROLE_ROUTE_PRIMARY_CORRUPT: `{raw}` has no pool id"
                ))
            }),
        _ => Err(OsError::Storage(format!(
            "ROLE_ROUTE_PRIMARY_CORRUPT: `{raw}` is not a pool id"
        ))),
    }
}

fn parse_fallback_chain(raw: &str) -> Result<Vec<String>, OsError> {
    let value: Value = serde_json::from_str(raw).map_err(|error| {
        OsError::Storage(format!("ROLE_ROUTE_FALLBACK_CORRUPT: `{raw}`: {error}"))
    })?;

    match value {
        Value::Null => Ok(Vec::new()),
        Value::String(pool_id) => Ok(vec![pool_id]),
        Value::Array(items) => {
            let mut pool_ids = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(pool_id) => pool_ids.push(pool_id),
                    Value::Object(map) => {
                        let pool_id = map
                            .get("pool_id")
                            .or_else(|| map.get("id"))
                            .or_else(|| map.get("pool"))
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                OsError::Storage(format!(
                                    "ROLE_ROUTE_FALLBACK_CORRUPT: `{raw}` contains an object without a pool id"
                                ))
                            })?;
                        pool_ids.push(pool_id.to_string());
                    }
                    other => {
                        return Err(OsError::Storage(format!(
                            "ROLE_ROUTE_FALLBACK_CORRUPT: `{raw}` contains {other}"
                        )));
                    }
                }
            }
            Ok(pool_ids)
        }
        other => Err(OsError::Storage(format!(
            "ROLE_ROUTE_FALLBACK_CORRUPT: `{raw}` is {other}, expected an array"
        ))),
    }
}
