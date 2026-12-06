# `@meridian/video-node` — 按需拉起的薄 Node 24 视频 Worker

由 Rust `crates/studio-video-bridge` 按需拉起，完全剥离 DSH / Cordis 宿主包依赖：

- **控制面 Worker**：复用 `video-workbench` 的 `nodes/`（`media` / `composition` / `generation` / `voice`）与 8 组 `drivers/`，通过 stdio JSON-RPC 与 Rust 底座通信；媒体流量池选路与费用记账由 Rust `os-pool` + `os-telemetry` 统一接管。
- **渲染 Worker 池**：仅在触发 MP4 导出时由 Rust `Semaphore(1..=2)` 申请槽位独立启动 Remotion 渲染进程，彻底隔离重 CPU/GPU 负载，不阻塞并发 Agent 线程。
