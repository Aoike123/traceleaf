//! End-to-end checks at the SDK boundary.

mod golden;
mod one_shot;
mod zero_node;

use crate::{ExecutionMode, VideoStudioBridge, VideoWorkerConfig};
use os_studio_sdk::{StudioPlugin, StudioSessionCtx, ToolCall, ToolResult};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = loop {
            let p = std::env::temp_dir().join(format!(
                "meridian-video-bridge-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&p) {
                Ok(()) => break p,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        };
        let f = Self(dir);
        f.write(
            "project/canvas.json",
            r#"{"nodes":[{"id":"script","asset":"intro.md"}],"edges":[]}"#,
        );
        f.write("project/intro.md", "Opening\r\nSecond line\r\n");
        f.write("project/preview.mp4", "fixture");
        f.write(
            "project/preview.qa.json",
            r#"{"durationSec":2.5,"width":1920,"height":1080,"fps":30,"blackFrameRatio":0.125}"#,
        );
        f.write("legacy/methods/hook.md", "# Opening\nSet the scene.");
        for name in ["first", "duplicate"] {
            f.write(
                &format!("legacy/assets/{name}.json"),
                r#"{"id":"card","title":"Card","dsh_id":"private"}"#,
            );
        }
        f
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn ctx(&self) -> StudioSessionCtx {
        StudioSessionCtx {
            studio_id: "video".into(),
            workspace_id: "ws".into(),
            root_path: self.0.join("project"),
            thread_id: "thread".into(),
            role_id: "director".into(),
            focus_json: None,
        }
    }

    fn config(&self) -> VideoWorkerConfig {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        VideoWorkerConfig {
            data_dir: self.0.join(".meridian"),
            worker_entry: repo
                .join("workers/video-node/src/index.ts")
                .to_str()
                .unwrap()
                .into(),
            ..Default::default()
        }
    }

    fn native(&self) -> VideoStudioBridge {
        let b = VideoStudioBridge::new(VideoWorkerConfig {
            node_bin: "__nonexistent_node_binary__".into(),
            ..self.config()
        });
        assert_eq!(b.execution_mode(), ExecutionMode::Native);
        b
    }

    fn worker(&self) -> VideoStudioBridge {
        use crate::transport::{NodeWorkerConfig, NodeWorkerTransport};
        let cfg = self.config();
        let transport = NodeWorkerTransport::new(
            NodeWorkerConfig::new("node", &cfg.worker_entry, &self.0)
                .with_env("MERIDIAN_DATA_DIR", cfg.data_dir.to_str().unwrap()),
        );
        let b = VideoStudioBridge::new(cfg).with_transport(Arc::new(transport));
        assert_eq!(b.execution_mode(), ExecutionMode::Transport);
        b
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

async fn call(
    b: &VideoStudioBridge,
    ctx: &StudioSessionCtx,
    name: &str,
    arguments: Value,
) -> ToolResult {
    b.call_tool(
        ctx,
        ToolCall {
            call_id: name.into(),
            name: name.into(),
            arguments,
        },
    )
    .await
    .unwrap()
}

async fn success(b: &VideoStudioBridge, ctx: &StudioSessionCtx, name: &str, args: Value) -> Value {
    let result = call(b, ctx, name, args).await;
    assert!(result.ok, "{name}: {:?}", result.content);
    json!(result)
}
