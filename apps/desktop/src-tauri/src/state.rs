use std::{
    env,
    path::{Path, PathBuf},
    sync::Arc,
};

use os_app::{AppOptions, MeridianApp, error::AppError};
use studio_video_bridge::VideoWorkerConfig;

const DB_FILE_NAME: &str = "meridian.db";
const WORKER_ENTRY_REL: &str = "workers/video-node/src/remotion-runner.ts";
const DEV_WORKSPACE_REL_ROOT: &str = "../../..";

/// Thin Tauri-managed state wrapper around [`MeridianApp`].
#[derive(Clone)]
pub struct AppState {
    pub(crate) app: Arc<MeridianApp>,
}

fn has_tilde_prefix(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\")
}

fn validate_absolute_data_dir(path: PathBuf, source: &str) -> Result<PathBuf, AppError> {
    if path.as_os_str().is_empty() || has_tilde_prefix(&path) || !path.is_absolute() {
        return Err(AppError::Database(format!(
            "{source} must be an expanded absolute path, got `{}`",
            path.display()
        )));
    }
    Ok(path)
}

fn resolve_os_local_app_data_dir_with<F>(mut get_env: F) -> Result<PathBuf, AppError>
where
    F: FnMut(&str) -> Option<String>,
{
    let non_empty = |val: Option<String>| -> Option<PathBuf> {
        val.map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };

    let candidate = if cfg!(windows) {
        non_empty(get_env("LOCALAPPDATA"))
            .or_else(|| non_empty(get_env("APPDATA")))
            .map(|p| p.join("Meridian"))
    } else if cfg!(target_os = "macos") {
        non_empty(get_env("HOME")).map(|p| p.join("Library/Application Support/Meridian"))
    } else {
        non_empty(get_env("XDG_DATA_HOME"))
            .map(|p| p.join("meridian"))
            .or_else(|| non_empty(get_env("HOME")).map(|p| p.join(".local/share/meridian")))
    };

    let path = candidate.ok_or_else(|| {
        AppError::Database(
            "could not resolve OS local app data directory; set MERIDIAN_DATA_DIR to an absolute path"
                .into(),
        )
    })?;
    validate_absolute_data_dir(path, "OS local app data directory")
}

fn resolve_os_local_app_data_dir() -> Result<PathBuf, AppError> {
    resolve_os_local_app_data_dir_with(|key| env::var(key).ok())
}

impl AppState {
    pub fn open_default(
        fallback_dir: Option<PathBuf>,
        resource_dir: &Path,
    ) -> Result<Self, AppError> {
        let data_dir = if let Some(explicit) = env::var_os("MERIDIAN_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            validate_absolute_data_dir(explicit, "MERIDIAN_DATA_DIR")?
        } else if let Some(fallback) = fallback_dir {
            validate_absolute_data_dir(fallback, "app_data_dir")?
        } else {
            resolve_os_local_app_data_dir()?
        };
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| AppError::Database(format!("creating data dir failed: {e}")))?;

        let worker_cfg = resolve_video_worker_config(&data_dir, resource_dir);
        Self::open_at_with_config(data_dir.join(DB_FILE_NAME), data_dir, worker_cfg)
    }

    pub fn open_at(db_path: PathBuf, data_dir: PathBuf) -> Result<Self, AppError> {
        let cfg = VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        };
        Self::open_at_with_config(db_path, data_dir, cfg)
    }

    pub fn open_at_with_config(
        db_path: PathBuf,
        data_dir: PathBuf,
        video_config: VideoWorkerConfig,
    ) -> Result<Self, AppError> {
        let worktree_root = data_dir.join("worktrees");
        let app = MeridianApp::open_at(
            db_path,
            video_config,
            AppOptions {
                app_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                data_dir: Some(data_dir),
                worktree_root: Some(worktree_root),
                ..Default::default()
            },
        )?;
        Ok(Self { app: Arc::new(app) })
    }

    #[cfg(test)]
    pub(crate) fn open_at_with_options(
        db_path: PathBuf,
        data_dir: PathBuf,
        mut options: AppOptions,
    ) -> Result<Self, AppError> {
        let cfg = VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        };
        options
            .app_version
            .get_or_insert_with(|| env!("CARGO_PKG_VERSION").to_owned());
        options.data_dir.get_or_insert_with(|| data_dir.clone());
        options
            .worktree_root
            .get_or_insert_with(|| data_dir.join("worktrees"));
        let app = MeridianApp::open_at(db_path, cfg, options)?;
        Ok(Self { app: Arc::new(app) })
    }

    pub fn in_memory() -> Result<Self, AppError> {
        Self::in_memory_with_options(VideoWorkerConfig::default(), AppOptions::default())
    }

    pub fn in_memory_with_options(
        video_config: VideoWorkerConfig,
        mut options: AppOptions,
    ) -> Result<Self, AppError> {
        options
            .app_version
            .get_or_insert_with(|| env!("CARGO_PKG_VERSION").to_owned());
        let app = MeridianApp::in_memory_with_options(video_config, options)?;
        Ok(Self { app: Arc::new(app) })
    }
}

pub fn resolve_video_worker_config(data_dir: &Path, resource_dir: &Path) -> VideoWorkerConfig {
    let node_bin = env::var("MERIDIAN_NODE_BIN")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "node".to_string());

    let worker_entry = env::var("MERIDIAN_VIDEO_WORKER_ENTRY")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| {
            let bundled = resource_dir.join(WORKER_ENTRY_REL);
            if bundled.is_file() {
                bundled.to_string_lossy().into_owned()
            } else {
                let dev_root = Path::new(env!("CARGO_MANIFEST_DIR")).join(DEV_WORKSPACE_REL_ROOT);
                let candidate = dev_root.join(WORKER_ENTRY_REL);
                if candidate.is_file() {
                    candidate.to_string_lossy().into_owned()
                } else {
                    WORKER_ENTRY_REL.to_string()
                }
            }
        });

    let render_limit = env::var("MERIDIAN_RENDER_CONCURRENCY")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1);

    VideoWorkerConfig {
        node_bin,
        worker_entry,
        data_dir: data_dir.to_path_buf(),
        render_concurrency_limit: render_limit,
        ..VideoWorkerConfig::default()
    }
}

#[cfg(test)]
mod video_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_local_app_data_dir_fails_closed_when_missing_or_relative() {
        let missing = resolve_os_local_app_data_dir_with(|_| None);
        assert!(matches!(missing, Err(AppError::Database(_))));

        let tilde = resolve_os_local_app_data_dir_with(|_| Some("~/meridian".into()));
        assert!(matches!(tilde, Err(AppError::Database(_))));

        let relative = resolve_os_local_app_data_dir_with(|_| Some("relative/data".into()));
        assert!(matches!(relative, Err(AppError::Database(_))));

        let abs_base = if cfg!(windows) {
            r"C:\Users\Test\AppData\Local"
        } else {
            "/home/test"
        };
        let ok = resolve_os_local_app_data_dir_with(|key| match key {
            "LOCALAPPDATA" | "HOME" => Some(abs_base.into()),
            _ => None,
        })
        .unwrap();
        assert!(ok.is_absolute());
        assert!(!ok.to_string_lossy().contains("meridian-data"));
    }

    #[test]
    fn open_default_fails_closed_on_relative_or_tilde_fallback() {
        let err = AppState::open_default(Some(PathBuf::from("~/bad")), Path::new("."))
            .err()
            .expect("tilde fallback must fail closed");
        assert!(matches!(err, AppError::Database(_)));
    }
}
