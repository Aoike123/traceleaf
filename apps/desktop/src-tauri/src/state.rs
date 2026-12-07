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
    pub app: Arc<MeridianApp>,
}

impl AppState {
    pub fn open_default(
        fallback_dir: Option<PathBuf>,
        resource_dir: &Path,
    ) -> Result<Self, AppError> {
        let data_dir = env::var_os("MERIDIAN_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or(fallback_dir)
            .unwrap_or_else(|| {
                env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(".meridian-data")
            });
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
