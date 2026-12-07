use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

#[cfg(unix)]
use os_core::path_guard::create_workspace_file;
use os_core::{
    path_guard::{
        assert_within_root, is_reparse_or_symlink, open_workspace_file, resolve_real_root,
    },
    time::now_ms,
};
use os_db::rusqlite::{OptionalExtension, params};
use os_scheduler::UtcDateTime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    MeridianApp,
    dto::{
        ApplyAssetResult, GlobalAssetCategory, GlobalAssetRecord, ListGlobalAssetsQuery,
        UpsertGlobalAssetRequest,
    },
    error::AppError,
};

fn row_to_global_asset(
    row: &os_db::rusqlite::Row<'_>,
) -> Result<GlobalAssetRecord, os_db::rusqlite::Error> {
    let cat_raw: String = row.get("category")?;
    let category = GlobalAssetCategory::from_str_checked(&cat_raw).ok_or_else(|| {
        os_db::rusqlite::Error::FromSqlConversionFailure(
            0,
            os_db::rusqlite::types::Type::Text,
            format!("invalid global_assets.category: {cat_raw}").into(),
        )
    })?;
    let tags_raw: String = row.get("tags_json")?;
    let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
    let meta_raw: String = row.get("metadata_json")?;
    let metadata_json: Value = serde_json::from_str(&meta_raw).unwrap_or_else(|_| json!({}));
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

fn asset_io(err: impl std::fmt::Display) -> AppError {
    AppError::Runtime(format!("项目资产文件操作失败: {err}"))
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

// Anchor directory creation and publication to the checked parent. On Windows the
// open directory handles deny rename and reparse writes throughout the operation.
pub(super) struct AssetDirectory {
    pub(super) path: PathBuf,
    #[cfg(unix)]
    dir: File,
    #[cfg(windows)]
    _pins: Vec<File>,
}

#[cfg(windows)]
pub(super) fn pin_asset_directory(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_TRAVERSE: u32 = 0x20;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_SHARE_READ: u32 = 1;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let pin = File::options()
        // Attribute-only handles do not participate in Windows share-access checks.
        .access_mode(FILE_TRAVERSE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)?;
    let meta = pin.metadata()?;
    if !meta.is_dir() || is_reparse_or_symlink(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "资产目录不是普通目录",
        ));
    }
    Ok(pin)
}

#[cfg(windows)]
fn publish_in_same_directory(file: &File, filename: &str) -> io::Result<()> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};

    #[repr(C)]
    struct RenameInformation {
        replace_if_exists: u32,
        root_directory: *mut c_void,
        name_bytes: u32,
        name: [u16; 256],
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSetInformationFile(
            file: *mut c_void,
            io_status: *mut [usize; 2],
            info: *const RenameInformation,
            size: u32,
            class: i32,
        ) -> i32;
        fn RtlNtStatusToDosError(status: i32) -> u32;
    }

    // FileRenameInformation with a basename and NULL root renames this open file in
    // its own directory. It doesn't reopen the destination directory by absolute path.
    let mut info = RenameInformation {
        replace_if_exists: 1,
        root_directory: std::ptr::null_mut(),
        name_bytes: 0,
        name: [0; 256],
    };
    for (index, unit) in filename.encode_utf16().enumerate() {
        let slot = info
            .name
            .get_mut(index)
            .ok_or_else(|| io::Error::other("资产文件名过长"))?;
        *slot = unit;
        info.name_bytes += 2;
    }
    const FILE_RENAME_INFORMATION: i32 = 10;
    let mut io_status = [0usize; 2];
    // The handle is synchronous and opened with DELETE; the aligned buffers live through the call.
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut io_status,
            &info,
            std::mem::size_of_val(&info) as u32,
            FILE_RENAME_INFORMATION,
        )
    };
    if status < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ));
    }
    Ok(())
}

#[cfg(unix)]
mod relative_dir {
    use std::{
        ffi::{CStr, CString, c_char, c_int},
        fs::File,
        io,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::MetadataExt,
        },
    };

    unsafe extern "C" {
        fn mkdirat(fd: c_int, path: *const c_char, mode: std::ffi::c_uint) -> c_int;
        fn openat(fd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
        fn renameat(fd: c_int, old: *const c_char, new_fd: c_int, new: *const c_char) -> c_int;
        fn unlinkat(fd: c_int, path: *const c_char, flags: c_int) -> c_int;
    }

    fn name(s: &str) -> io::Result<CString> {
        CString::new(s).map_err(io::Error::other)
    }

    fn open_dir_at(parent: &File, path: &CStr) -> io::Result<File> {
        // The trailing /. (or ..) requires a directory even if the entry is replaced.
        let fd = unsafe {
            openat(parent.as_raw_fd(), path.as_ptr(), 0 /* O_RDONLY */)
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        file.try_clone() // owned close-on-exec descriptor
    }

    pub(super) fn child(parent: &File, component: &str, create: bool) -> io::Result<File> {
        let entry = name(component)?;
        if create && unsafe { mkdirat(parent.as_raw_fd(), entry.as_ptr(), 0o777) } < 0 {
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::AlreadyExists {
                return Err(err);
            }
        }
        let dir = open_dir_at(parent, &name(&format!("{component}/."))?)?;
        let actual_parent = open_dir_at(&dir, c"..")?.metadata()?;
        let expected = parent.metadata()?;
        if (actual_parent.dev(), actual_parent.ino()) != (expected.dev(), expected.ino()) {
            return Err(io::Error::other("asset directory changed parent"));
        }
        Ok(dir)
    }

    pub(super) fn rename(dir: &File, from: &str, to: &str) -> io::Result<()> {
        let (from, to) = (name(from)?, name(to)?);
        let fd = dir.as_raw_fd();
        if unsafe { renameat(fd, from.as_ptr(), fd, to.as_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn verify_staged_file(file: &File, path: &std::path::Path) -> io::Result<()> {
        let named = std::fs::symlink_metadata(path)?;
        let opened = file.metadata()?;
        if !named.is_file() || (named.dev(), named.ino()) != (opened.dev(), opened.ino()) {
            return Err(io::Error::other("staged asset file changed"));
        }
        Ok(())
    }

    pub(super) fn remove(dir: &File, entry: &str) -> io::Result<()> {
        let entry = name(entry)?;
        if unsafe { unlinkat(dir.as_raw_fd(), entry.as_ptr(), 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl AssetDirectory {
    pub(super) fn open(root: &Path, collection: &str, subdir: &str) -> Result<Self, AppError> {
        let root = resolve_real_root(root)?;
        let path = root.join(collection).join(subdir);
        #[cfg(windows)]
        {
            let mut pins = Vec::new();
            for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
                if dir.starts_with(&root) && dir != root {
                    match fs::create_dir(dir) {
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                        result => result.map_err(|err| {
                            asset_io(format!("创建目录 {}: {err}", dir.display()))
                        })?,
                    }
                }
                pins.push(
                    pin_asset_directory(dir)
                        .map_err(|err| asset_io(format!("{}: {err}", dir.display())))?,
                );
            }
            Ok(Self { path, _pins: pins })
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mut dir = File::open("/").map_err(asset_io)?;
            for entry in path
                .ancestors()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .skip(1)
            {
                let component = entry
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| asset_io("无效的目录名"))?;
                dir =
                    relative_dir::child(&dir, component, entry.starts_with(&root) && entry != root)
                        .map_err(asset_io)?;
                let named = fs::symlink_metadata(entry).map_err(asset_io)?;
                let opened = dir.metadata().map_err(asset_io)?;
                if !named.is_dir()
                    || is_reparse_or_symlink(&named)
                    || (named.dev(), named.ino()) != (opened.dev(), opened.ino())
                {
                    return Err(AppError::InvalidArgument("资产目录已变化".into()));
                }
            }
            Ok(Self { path, dir })
        }
    }

    fn verify(&self, root: &Path, rel: &str) -> Result<(), AppError> {
        let filename = Path::new(rel)
            .file_name()
            .ok_or_else(|| asset_io("无效的目标文件名"))?;
        let expected = self.path.join(filename);
        let target = assert_within_root(root, rel).map_err(asset_io)?;
        if target != expected || resolve_real_root(&self.path)? != self.path {
            return Err(AppError::Conflict("资产目录已变化".into()));
        }
        match fs::symlink_metadata(&expected) {
            Ok(meta) if is_reparse_or_symlink(&meta) || !meta.is_file() => {
                return Err(AppError::InvalidArgument("资产目标不是普通文件".into()));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(asset_io(err)),
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let named = fs::symlink_metadata(&self.path).map_err(asset_io)?;
            let pinned = self.dir.metadata().map_err(asset_io)?;
            if (named.dev(), named.ino()) != (pinned.dev(), pinned.ino()) {
                return Err(AppError::Conflict("资产目录已替换".into()));
            }
        }
        Ok(())
    }

    fn publish(
        &self,
        root: &Path,
        rel: &str,
        content: impl FnOnce(&mut File) -> Result<(), AppError>,
    ) -> Result<(), AppError> {
        self.verify(root, rel)?;
        let (parent, filename) = rel
            .rsplit_once('/')
            .ok_or_else(|| asset_io("无效的目标文件名"))?;
        let temp = format!(".apply-{}.tmp", Uuid::new_v4().simple());
        let temp_rel = format!("{parent}/{temp}");
        #[cfg(windows)]
        let mut file = {
            use std::os::windows::fs::OpenOptionsExt;
            const GENERIC_WRITE: u32 = 0x4000_0000;
            const DELETE: u32 = 0x0001_0000;
            File::options()
                .create_new(true)
                .access_mode(GENERIC_WRITE | DELETE)
                .share_mode(1)
                .custom_flags(0x0020_0000 /* FILE_FLAG_OPEN_REPARSE_POINT */)
                .open(self.path.join(&temp))
                .map_err(asset_io)?
        };
        #[cfg(unix)]
        let mut file = create_workspace_file(root, &temp_rel).map_err(asset_io)?;
        let result = (|| {
            self.verify(root, &temp_rel)?;
            #[cfg(unix)]
            relative_dir::verify_staged_file(&file, &self.path.join(&temp)).map_err(asset_io)?;
            content(&mut file)?;
            file.sync_all().map_err(asset_io)?;
            self.verify(root, &temp_rel)?;
            self.verify(root, rel)?;
            #[cfg(windows)]
            publish_in_same_directory(&file, filename)
                .map_err(|err| asset_io(format!("发布文件 {filename}: {err}")))?;
            #[cfg(unix)]
            {
                relative_dir::verify_staged_file(&file, &self.path.join(&temp))
                    .map_err(asset_io)?;
                relative_dir::rename(&self.dir, &temp, filename).map_err(asset_io)?;
            }
            self.verify(root, rel)
        })();
        if result.is_err() {
            self.discard_file(file, &temp);
        }
        result
    }

    pub(super) fn discard_file(&self, file: File, name: &str) {
        #[cfg(windows)]
        {
            drop(file);
            let _ = fs::remove_file(self.path.join(name));
        }
        #[cfg(unix)]
        if relative_dir::verify_staged_file(&file, &self.path.join(name)).is_ok() {
            let _ = relative_dir::remove(&self.dir, name);
        }
    }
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
