use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use os_core::{
    path_guard::{assert_within_root, open_workspace_file},
    time::now_ms,
};
use os_db::rusqlite::OptionalExtension;
use os_scheduler::UtcDateTime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    catalog::row_to_global_asset,
    dir_pin::{AssetDirectory, asset_io},
};
use crate::{
    MeridianApp,
    dto::{ApplyAssetResult, GlobalAssetCategory, GlobalAssetRecord},
    error::AppError,
};

fn sanitize_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else if ch.is_whitespace() {
                '-'
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == '_' || c == '-');
    if trimmed.is_empty() {
        "asset".to_owned()
    } else {
        trimmed.chars().take(64).collect()
    }
}

// Catalog titles have no length limit. Voice titles are measured in UTF-16 and composition names in bytes.
fn document_title(title: &str, limit: usize, char_len: fn(char) -> usize) -> &str {
    let mut length = 0;
    for (index, ch) in title.char_indices() {
        length += char_len(ch);
        if length > limit || ch == '\0' {
            return &title[..index];
        }
    }
    title
}

fn default_asset_document(asset: &GlobalAssetRecord, digest: &str) -> Value {
    let now = now_ms();
    match asset.category {
        GlobalAssetCategory::Voice => json!({
            "version": 1,
            "title": document_title(&asset.title, 200, char::len_utf16),
            "voice": null,
            "sentences": [{"id": "s1", "text": "默认旁白句子", "state": "empty"}],
            "updatedAt": UtcDateTime::from_epoch_ms(now).to_string(),
        }),
        GlobalAssetCategory::Template => json!({
            "version": 1,
            "id": format!("comp_{}", &digest[..32]),
            "name": document_title(&asset.title, 400, char::len_utf8),
            "width": 1920,
            "height": 1080,
            "fps": 30,
            "duration": 15,
            "sources": {},
            "tracks": [],
            "layers": [],
        }),
        GlobalAssetCategory::Media => json!({
            "assetId": asset.id,
            "category": asset.category.as_str(),
            "pack": asset.pack,
            "title": asset.title,
            "summary": asset.summary,
            "tags": asset.tags,
            "durationSec": asset.duration_sec,
            "metadata": asset.metadata_json,
            "appliedAtMs": now,
        }),
    }
}

impl MeridianApp {
    pub async fn apply_asset_to_project(
        &self,
        asset_id: &str,
        workspace_id: &str,
    ) -> Result<ApplyAssetResult, AppError> {
        let aid = asset_id.trim().to_owned();
        let wid = workspace_id.trim().to_owned();
        if aid.is_empty() || wid.is_empty() {
            return Err(AppError::InvalidArgument(
                "asset_id 与 workspace_id 均不能为空".into(),
            ));
        }

        let (asset, workspace) = self
            .db
            .run(move |conn| {
                let asset = conn
                    .query_row(
                        "SELECT * FROM global_assets WHERE id = ?1 AND trashed = 0",
                        [&aid],
                        row_to_global_asset,
                    )
                    .optional()?;
                let workspace = conn
                    .query_row(
                        "SELECT root_path, studio_id FROM workspaces WHERE id = ?1",
                        [&wid],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                    )
                    .optional()?;
                Ok((asset, workspace))
            })
            .await?;

        let asset = asset.ok_or_else(|| AppError::NotFound(format!("asset `{asset_id}`")))?;
        let (root, studio_id) =
            workspace.ok_or_else(|| AppError::NotFound(format!("workspace `{workspace_id}`")))?;
        let plugin = self
            .studios
            .get(&studio_id)
            .ok_or_else(|| AppError::NotFound(format!("unknown studio `{studio_id}`")))?;

        let subdir = match asset.category {
            GlobalAssetCategory::Template => "templates",
            GlobalAssetCategory::Voice => "voice",
            GlobalAssetCategory::Media => "media",
        };
        let ext = match asset.category {
            GlobalAssetCategory::Template => "composition.json",
            GlobalAssetCategory::Voice => "voice.json",
            GlobalAssetCategory::Media => asset
                .source_rel_path
                .as_deref()
                .and_then(|p| p.rsplit(['/', '\\']).next())
                .and_then(|name| Path::new(name).extension()?.to_str())
                .filter(|ext| {
                    !ext.is_empty()
                        && !ext.ends_with(' ')
                        && !ext.chars().any(|ch| {
                            ch.is_control() || matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|')
                        })
                })
                .unwrap_or("asset.json"),
        };
        let digest = hex::encode(Sha256::digest(asset.id.as_bytes()));
        let rel = format!(
            "assets/{subdir}/{}_{}.{ext}",
            sanitize_filename(&asset.title),
            &digest[..32]
        );

        let ws_root = PathBuf::from(&root);
        let data_dir = self.data_dir.clone();
        let rel_clone = rel.clone();
        tokio::task::spawn_blocking(move || -> Result<(), AppError> {
            assert_within_root(&ws_root, &rel_clone).map_err(asset_io)?;
            let source = asset
                .source_rel_path
                .as_deref()
                .filter(|path| !path.trim().is_empty())
                .map(|path| {
                    open_workspace_file(&data_dir.join("assets"), path).map(|file| (path, file))
                })
                .transpose()?;
            let dir = AssetDirectory::open(&ws_root, "assets", subdir)?;
            let validate = |document: &Value| {
                plugin
                    .validate_asset(asset.category.as_str(), document)
                    .map_err(|err| AppError::InvalidArgument(err.to_string()))
            };
            let bytes = if let Some((path, mut source)) = source {
                if !Path::new(path)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                {
                    return dir.publish(&ws_root, &rel_clone, |file| {
                        io::copy(&mut source, file).map(|_| ()).map_err(asset_io)
                    });
                }
                let mut bytes = Vec::new();
                source.read_to_end(&mut bytes).map_err(asset_io)?;
                let document = serde_json::from_slice(&bytes)
                    .map_err(|err| AppError::InvalidArgument(format!("无效的资产 JSON: {err}")))?;
                validate(&document)?;
                bytes
            } else {
                let document = default_asset_document(&asset, &digest);
                validate(&document)?;
                serde_json::to_vec_pretty(&document)
                    .map_err(|err| AppError::Runtime(err.to_string()))?
            };
            dir.publish(&ws_root, &rel_clone, |file| {
                file.write_all(&bytes).map_err(asset_io)
            })
        })
        .await
        .map_err(|e| AppError::Runtime(format!("apply_asset_to_project failed: {e}")))??;

        Ok(ApplyAssetResult {
            asset_id: asset_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            target_rel_path: rel,
        })
    }
}
