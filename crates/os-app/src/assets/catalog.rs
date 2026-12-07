use os_core::time::now_ms;
use os_db::rusqlite::{OptionalExtension, params, types::Type};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    MeridianApp,
    dto::{
        GlobalAssetCategory, GlobalAssetRecord, ListGlobalAssetsQuery, UpsertGlobalAssetRequest,
    },
    error::AppError,
};

fn parse_json_col<T: DeserializeOwned>(
    row: &os_db::rusqlite::Row<'_>,
    column: &str,
) -> Result<T, os_db::rusqlite::Error> {
    let raw: String = row.get(column)?;
    serde_json::from_str(&raw).map_err(|err| {
        let idx = row.as_ref().column_index(column).unwrap_or(0);
        os_db::rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, Box::new(err))
    })
}

pub(super) fn row_to_global_asset(
    row: &os_db::rusqlite::Row<'_>,
) -> Result<GlobalAssetRecord, os_db::rusqlite::Error> {
    let cat_raw: String = row.get("category")?;
    let category = GlobalAssetCategory::from_str_checked(&cat_raw).ok_or_else(|| {
        os_db::rusqlite::Error::FromSqlConversionFailure(
            0,
            Type::Text,
            format!("invalid global_assets.category: {cat_raw}").into(),
        )
    })?;
    let tags: Vec<String> = parse_json_col(row, "tags_json")?;
    let metadata_json: Value = parse_json_col(row, "metadata_json")?;
    Ok(GlobalAssetRecord {
        id: row.get("id")?,
        category,
        pack: row.get("pack")?,
        title: row.get("title")?,
        summary: row.get("summary")?,
        source_rel_path: row.get("source_rel_path")?,
        preview_url: row.get("preview_url")?,
        tags,
        duration_sec: row.get("duration_sec")?,
        metadata_json,
        trashed: row.get::<_, i64>("trashed")? != 0,
        created_at_ms: row.get("created_at_ms")?,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

impl MeridianApp {
    pub async fn list_global_assets(
        &self,
        query: Option<ListGlobalAssetsQuery>,
    ) -> Result<Vec<GlobalAssetRecord>, AppError> {
        let q = query.unwrap_or_default();
        let include_trashed = q.include_trashed.unwrap_or(false);
        let category_filter = q.category.map(|c| c.as_str().to_owned());
        let search_filter = q
            .search
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());

        let rows = self
            .db
            .run(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT * FROM global_assets
                     WHERE ?1 OR trashed = 0
                     ORDER BY updated_at_ms DESC, id ASC",
                )?;
                let items = stmt
                    .query_map([include_trashed], row_to_global_asset)?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(items)
            })
            .await?;

        Ok(rows
            .into_iter()
            .filter(|item| {
                if let Some(ref cat) = category_filter
                    && item.category.as_str() != cat
                {
                    return false;
                }
                if let Some(ref needle) = search_filter {
                    let hay = format!(
                        "{} {} {} {}",
                        item.title.to_lowercase(),
                        item.summary.to_lowercase(),
                        item.pack.to_lowercase(),
                        item.tags.join(" ").to_lowercase()
                    );
                    if !hay.contains(needle) {
                        return false;
                    }
                }
                true
            })
            .collect())
    }

    pub async fn upsert_global_asset(
        &self,
        request: UpsertGlobalAssetRequest,
    ) -> Result<GlobalAssetRecord, AppError> {
        let title = request.title.trim().to_owned();
        if title.is_empty() {
            return Err(AppError::InvalidArgument("资产名称不能为空".into()));
        }
        let pack = request.pack.trim().to_owned();
        if pack.is_empty() {
            return Err(AppError::InvalidArgument("资产归属模块不能为空".into()));
        }
        let id = request
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("asset_{}", Uuid::new_v4().simple()));
        let tags_json = serde_json::to_string(&request.tags)
            .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        let metadata_json = request.metadata_json.unwrap_or_else(|| json!({}));
        let meta_str = serde_json::to_string(&metadata_json)
            .map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        let now = now_ms();
        let cat_str = request.category.as_str().to_owned();

        let saved = self
            .db
            .write_async(move |tx| {
                tx.execute(
                    "INSERT INTO global_assets (
                        id, category, pack, title, summary, source_rel_path, preview_url,
                        tags_json, duration_sec, metadata_json, trashed, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, ?11)
                     ON CONFLICT(id) DO UPDATE SET
                        category = excluded.category,
                        pack = excluded.pack,
                        title = excluded.title,
                        summary = excluded.summary,
                        source_rel_path = excluded.source_rel_path,
                        preview_url = excluded.preview_url,
                        tags_json = excluded.tags_json,
                        duration_sec = excluded.duration_sec,
                        metadata_json = excluded.metadata_json,
                        updated_at_ms = excluded.updated_at_ms",
                    params![
                        id,
                        cat_str,
                        pack,
                        title,
                        request.summary.trim(),
                        request.source_rel_path,
                        request.preview_url,
                        tags_json,
                        request.duration_sec,
                        meta_str,
                        now,
                    ],
                )?;
                tx.query_row(
                    "SELECT * FROM global_assets WHERE id = ?1",
                    [&id],
                    row_to_global_asset,
                )
                .map_err(os_db::DbError::from)
            })
            .await?;
        Ok(saved)
    }

    pub async fn trash_global_asset(
        &self,
        asset_id: &str,
        permanent: Option<bool>,
    ) -> Result<(), AppError> {
        let id = asset_id.trim().to_owned();
        if id.is_empty() {
            return Err(AppError::InvalidArgument("asset_id 不能为空".into()));
        }
        let hard = permanent.unwrap_or(false);
        let now = now_ms();
        let affected = self
            .db
            .write_async(move |tx| {
                let count = if hard {
                    tx.execute("DELETE FROM global_assets WHERE id = ?1", [&id])?
                } else {
                    tx.execute(
                        "UPDATE global_assets SET trashed = 1, updated_at_ms = ?2 WHERE id = ?1",
                        params![id, now],
                    )?
                };
                Ok(count)
            })
            .await?;
        if affected == 0 {
            return Err(AppError::NotFound(format!("asset `{asset_id}`")));
        }
        Ok(())
    }

    pub async fn restore_global_asset(
        &self,
        asset_id: &str,
    ) -> Result<GlobalAssetRecord, AppError> {
        let id = asset_id.trim().to_owned();
        if id.is_empty() {
            return Err(AppError::InvalidArgument("asset_id 不能为空".into()));
        }
        let now = now_ms();
        let restored = self
            .db
            .write_async(move |tx| {
                tx.query_row(
                    "UPDATE global_assets SET trashed = 0, updated_at_ms = ?2 WHERE id = ?1 RETURNING *",
                    params![id, now],
                    row_to_global_asset,
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?;
        restored.ok_or_else(|| AppError::NotFound(format!("asset `{asset_id}`")))
    }
}
