use std::{fs, io::Write, path::Path};

use base64::{Engine, engine::general_purpose::STANDARD};
use os_core::{path_guard::create_workspace_file, time::now_ms};
use os_db::rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    MeridianApp,
    assets_service::AssetDirectory,
    dto::{
        BrowserCaptureResult, BrowserCursorState, BrowserMode, BrowserPendingApproval,
        BrowserSessionSnapshot,
    },
    error::AppError,
};

fn row_to_browser_session(
    row: &os_db::rusqlite::Row<'_>,
) -> Result<BrowserSessionSnapshot, os_db::rusqlite::Error> {
    let mode_raw: String = row.get("mode")?;
    let mode = BrowserMode::from_str_checked(&mode_raw).unwrap_or(BrowserMode::Agent);
    let cursor_raw: Option<String> = row.get("cursor_json")?;
    let cursor: Option<BrowserCursorState> = cursor_raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    let pending_raw: Option<String> = row.get("pending_approval_json")?;
    let mut pending_approval: Option<BrowserPendingApproval> = pending_raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    if let Some(ref mut pending) = pending_approval {
        pending.waited_ms = (now_ms() - pending.created_at_ms).max(0);
    }

    Ok(BrowserSessionSnapshot {
        session_id: row.get("session_id")?,
        thread_id: row.get("thread_id")?,
        mode,
        url: row.get("url")?,
        title: row.get("title")?,
        loading: row.get::<_, i64>("loading")? != 0,
        visible: row.get::<_, i64>("visible")? != 0,
        interactive: row.get::<_, i64>("interactive")? != 0,
        handoff_reason: row.get("handoff_reason")?,
        frame_data_url: row.get("frame_data_url")?,
        frame_width: u32::try_from(row.get::<_, i64>("frame_width")?.max(1)).unwrap_or(1280),
        frame_height: u32::try_from(row.get::<_, i64>("frame_height")?.max(1)).unwrap_or(800),
        cursor,
        pending_approval,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

fn ensure_browser_allowed(
    tx: &os_db::rusqlite::Transaction<'_>,
    thread_id: &str,
) -> Result<(), AppError> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM threads WHERE id = ?1 AND archived = 0)",
        [thread_id],
        |r| r.get(0),
    )?;
    if !exists {
        return Err(AppError::NotFound(format!("thread `{thread_id}`")));
    }
    let enabled: bool = tx.query_row(
        "SELECT browser_policy != 'off' FROM execution_guardrails WHERE id = 1",
        [],
        |r| r.get(0),
    )?;
    if !enabled {
        return Err(AppError::Unauthorized("执行护栏已关闭浏览器".into()));
    }
    Ok(())
}

fn capture_thread_directory(id: &str) -> String {
    // Keep portable IDs readable and avoid collisions with case folding and Windows device names.
    let device = matches!(id, "con" | "prn" | "aux" | "nul")
        || id
            .strip_prefix("com")
            .or_else(|| id.strip_prefix("lpt"))
            .is_some_and(|suffix| matches!(suffix.as_bytes(), [b'1'..=b'9']));
    if !id.is_empty()
        && id.len() <= 128
        && !device
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        id.to_owned()
    } else {
        format!("~{}", hex::encode(Sha256::digest(id.as_bytes())))
    }
}

fn persist_browser_capture(
    data_dir: &Path,
    session: BrowserSessionSnapshot,
) -> Result<BrowserCaptureResult, AppError> {
    let frame = session
        .frame_data_url
        .as_deref()
        .map(str::trim)
        .filter(|frame| !frame.is_empty())
        .ok_or_else(|| AppError::NotFound("浏览器尚无可截取的画面".into()))?;
    let (header, data) = frame
        .split_once(',')
        .ok_or_else(|| AppError::InvalidArgument("浏览器画面缺少 data URL".into()))?;
    let extension = match header {
        "data:image/png;base64" => "png",
        "data:image/jpeg;base64" => "jpg",
        "data:image/webp;base64" => "webp",
        _ => {
            return Err(AppError::InvalidArgument(
                "浏览器画面必须为 base64 编码的 PNG、JPEG 或 WebP".into(),
            ));
        }
    };
    let bytes = STANDARD
        .decode(data)
        .map_err(|err| AppError::InvalidArgument(format!("浏览器画面 base64 无效: {err}")))?;
    if bytes.is_empty() {
        return Err(AppError::InvalidArgument("浏览器画面内容为空".into()));
    }

    let io_error = |err| AppError::Runtime(format!("保存浏览器画面失败: {err}"));
    fs::create_dir_all(data_dir).map_err(io_error)?;
    let dir = AssetDirectory::open(
        data_dir,
        "browser_captures",
        &capture_thread_directory(&session.thread_id),
    )?;
    let filename = format!("{}.{extension}", Uuid::new_v4().simple());
    let path = dir.path.join(&filename);
    let mut file = create_workspace_file(&dir.path, &filename)?;
    if let Err(err) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        dir.discard_file(file, &filename);
        return Err(io_error(err));
    }
    Ok(BrowserCaptureResult {
        summary: format!(
            "网页画面（{}，{}×{}）",
            session.url, session.frame_width, session.frame_height
        ),
        image_path: path.to_string_lossy().into_owned(),
        url: session.url,
        width: session.frame_width,
        height: session.frame_height,
    })
}

impl MeridianApp {
    pub async fn get_browser_session(
        &self,
        thread_id: &str,
    ) -> Result<Option<BrowserSessionSnapshot>, AppError> {
        let tid = thread_id.trim().to_owned();
        if tid.is_empty() {
            return Err(AppError::InvalidArgument("thread_id 不能为空".into()));
        }
        let session = self
            .db
            .run(move |conn| {
                conn.query_row(
                    "SELECT b.* FROM browser_sessions b JOIN threads t ON t.id = b.thread_id
                     WHERE b.thread_id = ?1 AND t.archived = 0",
                    [&tid],
                    row_to_browser_session,
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?;
        Ok(session)
    }

    pub async fn browser_navigate(
        &self,
        thread_id: &str,
        url: &str,
    ) -> Result<BrowserSessionSnapshot, AppError> {
        let tid = thread_id.trim().to_owned();
        let target_url = url.trim().to_owned();
        if tid.is_empty() || target_url.is_empty() {
            return Err(AppError::InvalidArgument(
                "thread_id 与目标网址不能为空".into(),
            ));
        }
        let now = now_ms();
        let session = self
            .db
            .write_async(move |tx| -> Result<Result<BrowserSessionSnapshot, AppError>, os_db::DbError> {
                if let Err(err) = ensure_browser_allowed(tx, &tid) {
                    return Ok(Err(err));
                }
                let sid = format!("bs_{}", Uuid::new_v4().simple());
                tx.execute(
                    "INSERT INTO browser_sessions (
                        session_id, thread_id, mode, url, title, loading, visible, interactive,
                        handoff_reason, frame_width, frame_height, updated_at_ms
                     ) VALUES (?1, ?2, 'agent', ?3, ?3, 0, 1, 1, NULL, 1280, 800, ?4)
                     ON CONFLICT(thread_id) DO UPDATE SET
                        pending_approval_json = CASE WHEN url = excluded.url THEN pending_approval_json END,
                        frame_data_url = CASE WHEN url = excluded.url THEN frame_data_url END,
                        cursor_json = CASE WHEN url = excluded.url THEN cursor_json END,
                        url = excluded.url,
                        title = excluded.title,
                        visible = 1,
                        loading = 0,
                        updated_at_ms = excluded.updated_at_ms",
                    params![sid, tid, target_url, now],
                )?;
                let snap = tx.query_row(
                    "SELECT * FROM browser_sessions WHERE thread_id = ?1",
                    [&tid],
                    row_to_browser_session,
                )?;
                Ok(Ok(snap))
            })
            .await??;
        Ok(session)
    }

    pub async fn browser_takeover(
        &self,
        thread_id: &str,
        reason: Option<String>,
    ) -> Result<BrowserSessionSnapshot, AppError> {
        let tid = thread_id.trim().to_owned();
        if tid.is_empty() {
            return Err(AppError::InvalidArgument("thread_id 不能为空".into()));
        }
        let now = now_ms();
        let session = self
            .db
            .write_async(move |tx| -> Result<Result<BrowserSessionSnapshot, AppError>, os_db::DbError> {
                if let Err(err) = ensure_browser_allowed(tx, &tid) {
                    return Ok(Err(err));
                }
                let sid = format!("bs_{}", Uuid::new_v4().simple());
                tx.execute(
                    "INSERT INTO browser_sessions (
                        session_id, thread_id, mode, url, title, loading, visible, interactive,
                        handoff_reason, frame_width, frame_height, updated_at_ms
                     ) VALUES (?1, ?2, 'human_takeover', 'about:blank', '人工接管', 0, 1, 1, ?3, 1280, 800, ?4)
                     ON CONFLICT(thread_id) DO UPDATE SET
                        mode = 'human_takeover',
                        visible = 1,
                        interactive = 1,
                        handoff_reason = COALESCE(?3, browser_sessions.handoff_reason),
                        updated_at_ms = ?4",
                    params![sid, tid, reason, now],
                )?;
                let snap = tx.query_row(
                    "SELECT * FROM browser_sessions WHERE thread_id = ?1",
                    [&tid],
                    row_to_browser_session,
                )?;
                Ok(Ok(snap))
            })
            .await??;
        Ok(session)
    }

    pub async fn browser_resume(
        &self,
        thread_id: &str,
    ) -> Result<BrowserSessionSnapshot, AppError> {
        let tid = thread_id.trim().to_owned();
        if tid.is_empty() {
            return Err(AppError::InvalidArgument("thread_id 不能为空".into()));
        }
        let now = now_ms();
        let snap = self
            .db
            .write_async(move |tx| {
                tx.query_row(
                    "UPDATE browser_sessions
                     SET mode = 'agent', interactive = 0, handoff_reason = NULL, updated_at_ms = ?2
                     WHERE thread_id = ?1 AND EXISTS (SELECT 1 FROM threads WHERE id = ?1 AND archived = 0)
                     RETURNING *",
                    params![tid, now],
                    row_to_browser_session,
                )
                .optional()
                .map_err(os_db::DbError::from)
            })
            .await?;
        snap.ok_or_else(|| AppError::NotFound(format!("browser session for `{thread_id}`")))
    }

    pub async fn browser_capture_to_thread(
        &self,
        thread_id: &str,
    ) -> Result<BrowserCaptureResult, AppError> {
        let session = self
            .get_browser_session(thread_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("browser session for `{thread_id}`")))?;
        let data_dir = self.data_dir.clone();
        tokio::task::spawn_blocking(move || persist_browser_capture(&data_dir, session))
            .await
            .map_err(|err| AppError::Runtime(format!("browser capture failed: {err}")))?
    }

    pub async fn resolve_browser_approval(
        &self,
        thread_id: &str,
        approval_id: &str,
        allow: bool,
    ) -> Result<BrowserSessionSnapshot, AppError> {
        let tid = thread_id.trim().to_owned();
        let aid = approval_id.trim().to_owned();
        if tid.is_empty() || aid.is_empty() {
            return Err(AppError::InvalidArgument(
                "thread_id 与 approval_id 不能为空".into(),
            ));
        }
        let now = now_ms();
        let next_mode = if allow {
            BrowserMode::Agent.as_str()
        } else {
            BrowserMode::PausedHandoff.as_str()
        };
        let reason = if allow {
            None
        } else {
            Some("已拒绝本次网页访问，等待下一步指示".to_owned())
        };
        let updated = self
            .db
            .write_async(move |tx| {
                let current = tx
                    .query_row(
                        "SELECT b.* FROM browser_sessions b JOIN threads t ON t.id = b.thread_id
                         WHERE b.thread_id = ?1 AND t.archived = 0",
                        [&tid],
                        row_to_browser_session,
                    )
                    .optional()?;
                let Some(sess) = current else {
                    return Ok(None);
                };
                if sess.pending_approval.as_ref().is_none_or(|pending| pending.approval_id != aid) {
                    return Ok(Some(Err(AppError::Conflict(
                        "审批标识与当前挂起请求不匹配".into(),
                    ))));
                }
                let snap = tx.query_row(
                    "UPDATE browser_sessions
                     SET mode = ?2, pending_approval_json = NULL, handoff_reason = ?3, updated_at_ms = ?4
                     WHERE thread_id = ?1
                     RETURNING *",
                    params![tid, next_mode, reason, now],
                    row_to_browser_session,
                )?;
                Ok(Some(Ok(snap)))
            })
            .await?;

        match updated {
            Some(Ok(snap)) => Ok(snap),
            Some(Err(err)) => Err(err),
            None => Err(AppError::NotFound(format!(
                "browser session for `{thread_id}`"
            ))),
        }
    }
}
