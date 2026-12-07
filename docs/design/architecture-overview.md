# Meridian OS 架构概览

> **核心定位**：Meridian 是个人 AI 公司 OS 的宿主与运行时内核，当前由根 Cargo Workspace 统一管理的 **13 个 Rust Crate + Remotion 渲染 Runner + React/Tauri v2 前端壳**构成，所有数据持久化于本地 SQLite。

## 1. 整体分层

| 层 | 模块 / 路径 | 核心职责 |
| :--- | :--- | :--- |
| **共享底座** | [`crates/os-core`](file:///D:/Code/Agent/Meridian/crates/os-core) | 时间（`now_ms`）、唯一 ID、跨平台进程树回收（`ProcessTree` / `AsyncProcessTree` + 有界流读取）、安全路径守卫（`path_guard`）、秘钥脱敏（`RedactionDfa`）与系统秘钥库（`CredentialVault`）。 |
| **持久化层** | [`crates/os-db`](file:///D:/Code/Agent/Meridian/crates/os-db) | **单源单仓 Schema 与迁移**（`0001_schema.sql` 含 `attention_outbox` 与 `playbook_trial_runs` 视图、`0002_seed_defaults.sql`），统一连接锁、`run` / `write_async` 异步封装及唤醒通知（`subscribe_attention_wakeup`）。 |
| **算力与账本** | [`crates/os-pool`](file:///D:/Code/Agent/Meridian/crates/os-pool)、[`crates/os-telemetry`](file:///D:/Code/Agent/Meridian/crates/os-telemetry) | 进程内直连路由（`ManagedPoolRouter` 就地更新保留并发许可、`HostAuth` 免 vault 解析、失败闭锁 `ambiguous` 熔断）、100 点上下文预算归因、严格分离 `output_tokens` 与 `reasoning_tokens`、按 `dedupe_key` 去重与 Ridge WLS / LOOCV 配额校准。 |
| **治理与调度** | [`crates/os-governance`](file:///D:/Code/Agent/Meridian/crates/os-governance)、[`crates/os-scheduler`](file:///D:/Code/Agent/Meridian/crates/os-scheduler) | 工作区隔离并发租约（`scoped_lease_key`）、CEO 注意力收件箱（`resolve_attention_and_apply` 事务级 SOP 发布/回滚与唤醒）、SOP 版本/金丝雀灰度、部门工单 SLA 状态机、Auto-QA 门禁（`playbook_trial_runs`）与零 Token 日报。 |
| **插件契约** | [`crates/os-studio-sdk`](file:///D:/Code/Agent/Meridian/crates/os-studio-sdk) | 极薄 `StudioPlugin` trait、`StudioRegistry` 有序注册中心（含 `shutdown_all`）、`ToolResult.workspace_released` 与共享 JSON Schema 校验 `validate_tool_arguments`。 |
| **执行内核** | [`crates/os-runtime`](file:///D:/Code/Agent/Meridian/crates/os-runtime) | 双轨调度（Track A 纯 Rust `NativeLoopDriver` 四大协议直连流 + Track B 外部 CLI `CliOrchestrator` 含 `CliDriverRegistry`、Scoped MCP 门禁、4 MiB 行上限与 `CancellationToken` 传播），所有会话状态与分支历史由 `OsDb` 持久化并在工具调用前释放租约以防单许可死锁。 |
| **工作室域** | [`crates/studio-code`](file:///D:/Code/Agent/Meridian/crates/studio-code)、[`crates/studio-video`](file:///D:/Code/Agent/Meridian/crates/studio-video)、[`crates/studio-video-drivers`](file:///D:/Code/Agent/Meridian/crates/studio-video-drivers)、[`crates/studio-video-bridge`](file:///D:/Code/Agent/Meridian/crates/studio-video-bridge)、[`workers/video-node`](file:///D:/Code/Agent/Meridian/workers/video-node) | `CodeStudio`（Git Worktree 隔离、PTY 进程组清理、每句柄异步锁）；`VideoStudioBridge` 原生本地工具 + `MediaDriverRegistry` + 按次拉起一次性 `workers/video-node/src/remotion-runner.ts`（`RENDER_PROTOCOL_VERSION = 1`，宿主机 staging 目录原子发布、`RenderGate(1..=2)`、队列上限 32、15 分钟超时、工作区隔离状态与取消工具 `vw_export_cancel`、`MediaJobRecorder` 遥测回写）。 |
| **应用门面** | [`crates/os-app`](file:///D:/Code/Agent/Meridian/crates/os-app) | 与宿主 UI 解耦的应用服务门面与组合根（`MeridianApp`、`StudioLeases`、`turn_service`、`tool_service`、`catalog_service`、`governance`），统一承载 `studio_call_tool` 与 `cancel_queued_render`，无 shadow thread 冗余缓存，租约按 `<studio>:<workspace>:<resource>` 隔离且不中断在途写入。 |
| **桌面/前端壳** | [`apps/desktop/src-tauri`](file:///D:/Code/Agent/Meridian/apps/desktop/src-tauri)、[`apps/web`](file:///D:/Code/Agent/Meridian/apps/web) | 合并进根 Cargo Workspace 的超薄 Tauri v2 IPC 包装壳（仅通过 `MeridianApp` 暴露命令，退出时调用 `app.shutdown().await`）与 React 界面及对应桥接层（`apps/web/src/lib/bridge/`）。 |

## 2. 不可协商的退出门槛（Exit Gates）

1. **零 `@deepseek-ai/*` / `cordis`**：外部 CLI 调度统一走 `os-runtime` 的 ACP / Codex / DSH 协议适配与 `ManagedPoolRouter`。
2. **零本地反代 / 零端口**：Track A 进程内直连官方 API；Track B 隔离各 CLI Home；视频导出为一次性 stdio NDJSON `remotion-runner.ts` 子进程，无常驻控制监听端口。
3. **账本与遥测零篡改**：`output_tokens` 与 `reasoning_tokens` 严格分列，`dedupe_key` 数据库级防重，Render 终态通过 `MediaJobRecorder` 落盘 `telemetry_media_jobs`。
4. **用户项目目录 100% 纯净**：绝对不在用户项目根目录下创建 `.meridian/`、`.vw/` 或临时 staging 文件；Trash 元数据与渲染暂存区全部落在宿主机 `data_dir`。
5. **Ambiguous 状态默认闭锁**：遇到 `ambiguous` 或已发生实际写入的错误时绝不自动切换账号/端点重试，必须通过 CEO Inbox 人工确认后解锁。
