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
    /// Opens default desktop state with [`AppOptions::default`], validating paths before writing to disk.
    ///
    /// # Errors
    /// Returns [`AppError`] if path resolution, path security checks, or database startup fails.
    pub fn open_default(
        fallback_dir: Option<PathBuf>,
        resource_dir: &Path,
    ) -> Result<Self, AppError> {
        Self::open_default_with_options(fallback_dir, resource_dir, AppOptions::default())
    }

    /// Opens default desktop state with host-supplied [`AppOptions`], validating paths before creating directories.
    ///
    /// # Errors
    /// Returns [`AppError`] if path resolution, path security checks, or database startup fails.
    pub fn open_default_with_options(
        fallback_dir: Option<PathBuf>,
        resource_dir: &Path,
        mut options: AppOptions,
    ) -> Result<Self, AppError> {
        let data_dir = if let Some(explicit_option) = options.data_dir.clone() {
            validate_absolute_data_dir(explicit_option, "options.data_dir")?
        } else if let Some(explicit) = env::var_os("MERIDIAN_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
        {
            validate_absolute_data_dir(explicit, "MERIDIAN_DATA_DIR")?
        } else if let Some(fallback) = fallback_dir {
            validate_absolute_data_dir(fallback, "app_data_dir")?
        } else {
            resolve_os_local_app_data_dir()?
        };
        let db_path = data_dir.join(DB_FILE_NAME);
        let worktree_root = options
            .worktree_root
            .clone()
            .unwrap_or_else(|| data_dir.join("worktrees"));
        MeridianApp::validate_startup_paths(&db_path, &data_dir, &worktree_root)?;

        std::fs::create_dir_all(&data_dir)
            .map_err(|e| AppError::Database(format!("creating data dir failed: {e}")))?;

        let worker_cfg = resolve_video_worker_config(&data_dir, resource_dir);
        options.data_dir = Some(data_dir.clone());
        options.worktree_root = Some(worktree_root);
        Self::open_at_with_config_and_options(db_path, data_dir, worker_cfg, options)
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
        Self::open_at_with_config_and_options(
            db_path,
            data_dir,
            video_config,
            AppOptions::default(),
        )
    }

    /// Opens desktop state at explicit `db_path` and `data_dir` with custom [`VideoWorkerConfig`] and [`AppOptions`].
    ///
    /// # Errors
    /// Returns [`AppError`] if startup path validation or application initialization fails.
    pub fn open_at_with_config_and_options(
        db_path: PathBuf,
        data_dir: PathBuf,
        video_config: VideoWorkerConfig,
        mut options: AppOptions,
    ) -> Result<Self, AppError> {
        options
            .app_version
            .get_or_insert_with(|| env!("CARGO_PKG_VERSION").to_owned());
        let effective_data_dir = options
            .data_dir
            .get_or_insert_with(|| data_dir.clone())
            .clone();
        let effective_worktree_root = options
            .worktree_root
            .get_or_insert_with(|| effective_data_dir.join("worktrees"))
            .clone();
        MeridianApp::validate_startup_paths(
            &db_path,
            &effective_data_dir,
            &effective_worktree_root,
        )?;
        let app = MeridianApp::open_at(db_path, video_config, options)?;
        Ok(Self { app: Arc::new(app) })
    }

    #[cfg(test)]
    pub(crate) fn open_at_with_options(
        db_path: PathBuf,
        data_dir: PathBuf,
        options: AppOptions,
    ) -> Result<Self, AppError> {
        let cfg = VideoWorkerConfig {
            data_dir: data_dir.clone(),
            ..Default::default()
        };
        Self::open_at_with_config_and_options(db_path, data_dir, cfg, options)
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
        .unwrap_or_else(|| {
            let bundled = resource_dir
                .join("workers/video-node/dist/bin")
                .join(if cfg!(windows) { "node.exe" } else { "node" });
            if bundled.is_file() {
                bundled.to_string_lossy().into_owned()
            } else {
                "node".into()
            }
        });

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

    struct TempStateDir(PathBuf);
    impl TempStateDir {
        fn new(label: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "meridian-state-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempStateDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(windows)]
    fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        matches!(status, Ok(s) if s.success())
    }

    #[cfg(unix)]
    fn create_junction_or_dir_link(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[test]
    fn open_default_with_options_opens_empty_db_and_rejects_unsafe_paths_without_creating_dirs() {
        let base = TempStateDir::new("startup");

        // 1. Valid empty DB open via open_default_with_options succeeds.
        let valid_data = base.0.join("valid_data");
        let valid_state = AppState::open_default_with_options(
            None,
            Path::new("."),
            AppOptions {
                data_dir: Some(valid_data.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(valid_data.join(DB_FILE_NAME).is_file());
        drop(valid_state);

        // 2. Overlapping worktree_root fails BEFORE creating data_dir or DB.
        let overlap_data = base.0.join("overlap_data");
        let err = AppState::open_default_with_options(
            None,
            Path::new("."),
            AppOptions {
                data_dir: Some(overlap_data.clone()),
                worktree_root: Some(overlap_data.join("vault")),
                ..Default::default()
            },
        )
        .err()
        .expect("overlapping worktree_root must fail");
        assert!(matches!(err, AppError::InvalidArgument(_)));
        assert!(
            !overlap_data.exists(),
            "failed startup must not create data_dir"
        );

        // 3. Reparse point on data_dir target & ancestor fails BEFORE creating subdirectories/DB.
        let real_target = base.0.join("real_target");
        std::fs::create_dir_all(&real_target).unwrap();
        let junction = base.0.join("junction_root");
        if create_junction_or_dir_link(&real_target, &junction) {
            let nested_under_junction = junction.join("nested_data");
            let err_anc = AppState::open_default_with_options(
                None,
                Path::new("."),
                AppOptions {
                    data_dir: Some(nested_under_junction.clone()),
                    worktree_root: Some(base.0.join("safe_wt")),
                    ..Default::default()
                },
            )
            .err()
            .expect("ancestor reparse point must fail");
            assert!(matches!(err_anc, AppError::InvalidArgument(_)));
            assert!(
                !nested_under_junction.exists(),
                "must not create directory inside reparse ancestor"
            );

            // Reparse point on -wal sidecar fails cleanly via open_at_with_config_and_options.
            let wal_dir = base.0.join("wal_data");
            std::fs::create_dir_all(&wal_dir).unwrap();
            let wal_link = wal_dir.join("meridian.db-wal");
            if create_junction_or_dir_link(&real_target, &wal_link) {
                let db_path = wal_dir.join("meridian.db");
                let err_wal = AppState::open_at_with_config_and_options(
                    db_path.clone(),
                    wal_dir.clone(),
                    VideoWorkerConfig::default(),
                    AppOptions {
                        worktree_root: Some(base.0.join("safe_wt2")),
                        ..Default::default()
                    },
                )
                .err()
                .expect("reparse point on -wal sidecar must fail");
                assert!(matches!(err_wal, AppError::InvalidArgument(_)));
                assert!(!db_path.exists());
                let _ = std::fs::remove_dir(&wal_link);
            }
            let _ = std::fs::remove_dir(&junction);
        }
    }
}
