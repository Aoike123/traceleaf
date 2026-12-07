# `@meridian/desktop` — Tauri v2 桌面原生壳

`apps/desktop/src-tauri` 是 Meridian 的超薄桌面宿主层，仅通过 [`crates/os-app`](../../crates/os-app)（`MeridianApp`）向外暴露能力，不包含独立业务逻辑：

- **53 条 IPC 命令 & 4 个 `os://*` 事件**：[`src/lib.rs`](src-tauri/src/lib.rs) 注册全部 53 条 `#[tauri::command]` 并通过防抖合并的异步任务转发 `os://attention-updated`、`os://telemetry-updated`、`os://runtime-event`、`os://runtime-lagged`（避免 SQLite 锁阻塞 broadcast drain）。
- **宿主受控数据目录与零 CWD 回退**：[`src/state.rs`](src-tauri/src/state.rs) 严格解析 `MERIDIAN_DATA_DIR`、`app_data_dir` 或 OS 本地应用数据目录，彻底禁止 `.meridian-data` CWD 回退；资产协议作用域仅在启动与 `register_workspace` 时向已校验工作区根目录授权。
- **跨平台凭据与系统托盘**：依托 `os_core::vault::FileCredentialVault` 保管端点密钥，提供托盘菜单并在退出时调用 `app.shutdown().await`。

## 验证命令

```powershell
cargo test -p meridian-desktop
```
