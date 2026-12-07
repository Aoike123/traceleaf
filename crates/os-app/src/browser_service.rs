use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use os_core::{path_guard::create_workspace_file, process::AsyncProcessTree, time::now_ms};
use os_db::rusqlite::{OptionalExtension, params, types::Type};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    MeridianApp,
    assets::AssetDirectory,
    dto::{
        BrowserCaptureResult, BrowserCursorState, BrowserMode, BrowserPendingApproval,
        BrowserSessionSnapshot,
    },
    error::AppError,
};

const BROWSER_NAV_TIMEOUT: Duration = Duration::from_secs(15);

/// Result of navigating a real or test-injected browser engine to an HTTP(S) URL.
#[derive(Clone, Debug)]
pub struct BrowserNavigationOutput {
    pub final_url: String,
    pub title: String,
    pub frame_data_url: Option<String>,
    pub frame_width: u32,
    pub frame_height: u32,
}

/// Pluggable local headless browser or WebView adapter for in-thread browser collaboration.
#[async_trait]
pub trait BrowserDriver: Send + Sync {
    async fn navigate(
        &self,
        thread_id: &str,
        url: &str,
    ) -> Result<BrowserNavigationOutput, AppError>;
}

/// Host Chromium / Microsoft Edge headless browser driver.
#[derive(Clone, Debug, Default)]
pub struct HostChromiumBrowserDriver {
    explicit_bin: Option<PathBuf>,
}

impl HostChromiumBrowserDriver {
    pub fn with_binary(path: impl Into<PathBuf>) -> Self {
        Self {
            explicit_bin: Some(path.into()),
        }
    }

    fn resolve_binary(&self) -> Option<PathBuf> {
        if let Some(bin) = &self.explicit_bin {
            return bin.is_file().then(|| bin.clone());
        }
        if let Some(env_bin) = std::env::var_os("MERIDIAN_BROWSER_BIN") {
            let trimmed = env_bin.to_string_lossy().trim().to_owned();
            if trimmed.is_empty() {
                return None;
            }
            let p = PathBuf::from(trimmed);
            return p.is_file().then_some(p);
        }

        #[cfg(windows)]
        let candidates: &[&str] = &[
            "msedge.exe",
            "chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ];
        #[cfg(target_os = "macos")]
        let candidates: &[&str] = &[
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "google-chrome",
            "chromium",
            "msedge",
        ];
        #[cfg(not(any(windows, target_os = "macos")))]
        let candidates: &[&str] = &[
            "google-chrome",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
        ];

        for candidate in candidates {
            let direct = Path::new(candidate);
            if direct.is_absolute() && direct.is_file() {
                return Some(direct.to_path_buf());
            }
            if let Some(path_var) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&path_var) {
                    let full = dir.join(candidate);
                    if full.is_file() {
                        return Some(full);
                    }
                }
            }
        }
        None
    }
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let after_open = lower[start..].find('>')? + start + 1;
    let end = lower[after_open..].find("</title>")? + after_open;
    let raw = html[after_open..end].trim();
    (!raw.is_empty()).then(|| raw.chars().take(256).collect())
}

#[async_trait]
impl BrowserDriver for HostChromiumBrowserDriver {
    async fn navigate(
        &self,
        _thread_id: &str,
        url: &str,
    ) -> Result<BrowserNavigationOutput, AppError> {
        let bin = self.resolve_binary().ok_or_else(|| {
            AppError::Runtime(
                "未检测到可用的本地浏览器引擎（Edge/Chrome/Chromium），无法执行网页浏览".into(),
            )
        })?;
        let scratch =
            std::env::temp_dir().join(format!("meridian-browser-{}", Uuid::new_v4().simple()));
        let profile = scratch.join("profile");
        let screenshot = scratch.join("frame.png");
        fs::create_dir_all(&profile)
            .map_err(|e| AppError::Runtime(format!("创建浏览器临时目录失败: {e}")))?;

        let screenshot_arg = format!("--screenshot={}", screenshot.display());
        let profile_arg = format!("--user-data-dir={}", profile.display());

        let mut shot_cmd = tokio::process::Command::new(&bin);
        shot_cmd
            .args([
                "--headless=new",
                "--disable-gpu",
                "--no-first-run",
                "--no-default-browser-check",
                "--hide-scrollbars",
                "--window-size=1280,800",
                &profile_arg,
                &screenshot_arg,
                url,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut shot_tree = AsyncProcessTree::spawn(&mut shot_cmd)
            .await
            .map_err(|e| AppError::Runtime(format!("启动本地浏览器失败: {e}")))?;
        let shot_status =
            match tokio::time::timeout(BROWSER_NAV_TIMEOUT, shot_tree.child_mut().wait()).await {
                Ok(res) => res.map_err(|e| AppError::Runtime(format!("浏览器等待失败: {e}")))?,
                Err(_) => {
                    let _ = shot_tree.kill_and_wait().await;
                    let _ = fs::remove_dir_all(&scratch);
                    return Err(AppError::Runtime("本地浏览器页面加载超时".into()));
                }
            };
        if !shot_status.success() || !screenshot.is_file() {
            let _ = fs::remove_dir_all(&scratch);
            return Err(AppError::Runtime("本地浏览器未能生成页面截图".into()));
        }

        let png_bytes = fs::read(&screenshot)
            .map_err(|e| AppError::Runtime(format!("读取浏览器截图失败: {e}")))?;
        let (frame_width, frame_height) = png_dimensions(&png_bytes).unwrap_or((1280, 800));
        let frame_data_url = Some(format!(
            "data:image/png;base64,{}",
            STANDARD.encode(&png_bytes)
        ));

        let mut dom_cmd = tokio::process::Command::new(&bin);
        dom_cmd
            .args([
                "--headless=new",
                "--disable-gpu",
                "--no-first-run",
                "--no-default-browser-check",
                "--dump-dom",
                &profile_arg,
                url,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let title = if let Ok(mut dom_tree) = AsyncProcessTree::spawn(&mut dom_cmd).await {
            let out = tokio::time::timeout(Duration::from_secs(5), async {
                let mut buf = Vec::new();
                if let Some(stdout) = dom_tree.child_mut().stdout.take() {
                    use tokio::io::AsyncReadExt;
                    let mut limited = stdout.take(128 * 1024);
                    let _ = limited.read_to_end(&mut buf).await;
                }
                let _ = dom_tree.child_mut().wait().await;
                buf
            })
            .await;
            match out {
                Ok(buf) => extract_html_title(&String::from_utf8_lossy(&buf))
                    .unwrap_or_else(|| url.to_owned()),
                Err(_) => {
                    let _ = dom_tree.kill_and_wait().await;
                    url.to_owned()
                }
            }
        } else {
            url.to_owned()
        };

        let _ = fs::remove_dir_all(&scratch);
        Ok(BrowserNavigationOutput {
            final_url: url.to_owned(),
            title,
            frame_data_url,
            frame_width,
            frame_height,
        })
    }
}

pub(crate) fn validate_http_url(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(AppError::InvalidArgument(
            "目标网址不能为空或包含控制字符".into(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or_else(|| {
            AppError::InvalidArgument("浏览器仅支持 http:// 或 https:// 协议网址".into())
        })?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err(AppError::InvalidArgument("目标网址缺少有效主机名".into()));
    }
    Ok(trimmed.to_owned())
}

fn sql_conversion_err(
    row: &os_db::rusqlite::Row<'_>,
    column: &str,
    err: Box<dyn std::error::Error + Send + Sync>,
) -> os_db::rusqlite::Error {
    let idx = row.as_ref().column_index(column).unwrap_or(0);
    os_db::rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, err)
}

fn row_to_browser_session(
    row: &os_db::rusqlite::Row<'_>,
) -> Result<BrowserSessionSnapshot, os_db::rusqlite::Error> {
    let mode_raw: String = row.get("mode")?;
    let mode = BrowserMode::from_str_checked(&mode_raw).ok_or_else(|| {
        sql_conversion_err(
            row,
            "mode",
            format!("invalid browser_sessions.mode: {mode_raw}").into(),
        )
    })?;
    let cursor_raw: Option<String> = row.get("cursor_json")?;
    let cursor: Option<BrowserCursorState> = cursor_raw
        .as_deref()
        .map(|s| {
            serde_json::from_str(s)
                .map_err(|err| sql_conversion_err(row, "cursor_json", Box::new(err)))
        })
        .transpose()?;
    let pending_raw: Option<String> = row.get("pending_approval_json")?;
    let mut pending_approval: Option<BrowserPendingApproval> = pending_raw
        .as_deref()
        .map(|s| {
            serde_json::from_str(s)
                .map_err(|err| sql_conversion_err(row, "pending_approval_json", Box::new(err)))
        })
        .transpose()?;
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
        frame_width: u32::try_from(
            row.get::<_, i64>("frame_width")?
                .clamp(1, i64::from(u32::MAX)),
        )
        .unwrap_or(1280),
        frame_height: u32::try_from(
            row.get::<_, i64>("frame_height")?
                .clamp(1, i64::from(u32::MAX)),
        )
        .unwrap_or(800),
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

pub(crate) fn capture_thread_directory(id: &str) -> String {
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
        if tid.is_empty() {
            return Err(AppError::InvalidArgument("thread_id 不能为空".into()));
        }
        let target_url = validate_http_url(url)?;

        let tid_check = tid.clone();
        self.db
            .write_async(move |tx| -> Result<Result<(), AppError>, os_db::DbError> {
                Ok(ensure_browser_allowed(tx, &tid_check))
            })
            .await??;

        let nav = self.browser_driver.navigate(&tid, &target_url).await?;
        let now = now_ms();
        let final_url = validate_http_url(&nav.final_url)?;
        let title = if nav.title.trim().is_empty() {
            final_url.clone()
        } else {
            nav.title
        };
        let frame_data_url = nav.frame_data_url;
        let frame_width = i64::from(nav.frame_width.max(1));
        let frame_height = i64::from(nav.frame_height.max(1));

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
                        handoff_reason, frame_data_url, frame_width, frame_height, updated_at_ms
                     ) VALUES (?1, ?2, 'agent', ?3, ?4, 0, 1, 1, NULL, ?5, ?6, ?7, ?8)
                     ON CONFLICT(thread_id) DO UPDATE SET
                        pending_approval_json = CASE WHEN url = excluded.url THEN pending_approval_json END,
                        frame_data_url = COALESCE(excluded.frame_data_url, CASE WHEN url = excluded.url THEN frame_data_url END),
                        cursor_json = CASE WHEN url = excluded.url THEN cursor_json END,
                        url = excluded.url,
                        title = excluded.title,
                        visible = 1,
                        loading = 0,
                        handoff_reason = NULL,
                        frame_width = excluded.frame_width,
                        frame_height = excluded.frame_height,
                        updated_at_ms = excluded.updated_at_ms",
                    params![
                        sid,
                        tid,
                        final_url,
                        title,
                        frame_data_url,
                        frame_width,
                        frame_height,
                        now
                    ],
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
            .write_async(move |tx| -> Result<Result<Option<BrowserSessionSnapshot>, AppError>, os_db::DbError> {
                if let Err(err) = ensure_browser_allowed(tx, &tid) {
                    return Ok(Err(err));
                }
                let snap = tx
                    .query_row(
                        "UPDATE browser_sessions
                         SET mode = 'agent', interactive = 0, handoff_reason = NULL, updated_at_ms = ?2
                         WHERE thread_id = ?1 AND EXISTS (SELECT 1 FROM threads WHERE id = ?1 AND archived = 0)
                         RETURNING *",
                        params![tid, now],
                        row_to_browser_session,
                    )
                    .optional()?;
                Ok(Ok(snap))
            })
            .await??;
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
