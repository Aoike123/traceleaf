# Meridian

**Meridian** 是一个本地优先的个人 Super-Agent 公司 OS（桌面优先、高并发、全成本透明），基于 **Tauri v2 + 14 个模块化 Rust Crate（`tokio` + `rusqlite`）+ 单一套 Vite / React 18 D65 黑曜石暗房前端**构建，通过极薄 `StudioPlugin` 协议挂载业务工作室（**Video Studio 视频工作室** 与 **Code Studio 代码工作室**）。

## 目录拓扑

| 路径 | 职责说明 |
| :--- | :--- |
| [`crates/`](crates/) | Rust Workspace（13 个内核/工作室领域 Crate + 1 个 Tauri 宿主 Crate 共 **14 个** Workspace Crate，严格遵守 `os-*` 单向 DAG） |
| [`workers/video-node/`](workers/video-node/) | 按需单次拉起的薄 Node 24 Worker（承载 `remotion-runner.ts` 与保留创意资产，彻底剥离 `@deepseek-ai/*`；详见 [`workers/video-node/README.md`](workers/video-node/README.md)） |
| [`apps/desktop/`](apps/desktop/) | Tauri v2 桌面原生壳（69 条 IPC 命令、4 个 `os://*` 事件通道、系统托盘与宿主受控目录管理；详见 [`apps/desktop/README.md`](apps/desktop/README.md)） |
| [`apps/web/`](apps/web/) | 单一套 Vite + React 18 + TS 统一前端（单一 D65 黑曜石暗房、平等三栏 `WorkspaceViewRegistry` 动态视窗、顶栏双悬浮浮层 `Overview` + `agy-lens`、WCAG 2.2 AA 与 Playwright 门禁；详见 [`apps/web/README.md`](apps/web/README.md)） |
| [`docs/specs/`](docs/specs/) | 冻结宪法（`CONSTITUTION.md` v2.1.0）与 UI / 手感 / IPC 权威规范 |
| [`crates/os-db/migrations/`](crates/os-db/migrations/) | `rusqlite` WAL 幂等迁移（**8 个迁移**：`0001_schema.sql` – `0008_dispatch_lease_and_cleanup_jobs.sql`） |

## 本机环境前置要求（Windows）

- **Node.js `>= 22 / 24`**（运行 `apps/web` 与按需拉起的 `workers/video-node`）
- **WebView2 Runtime**（Windows Tauri v2 必需）
- **Visual Studio C++ Build Tools (MSVC)** + **Rustup (`rustc` + `cargo`)**（用于编译 Rust 核心工作区与 Tauri 桌面壳）

## 文档与契约入口

- [Meridian 文档总索引](docs/README.md)
- [项目宪法（v2.1.0）](docs/specs/CONSTITUTION.md) · [镜像宪法](.specify/memory/constitution.md)
- [统一信息架构与 D65 暗房规范](docs/specs/IA_AND_UI_DESIGN.md) · [物理交互手感规范](docs/specs/FEEL_SPEC.md)
- [前后端通信契约（69 IPC + 4 事件 + 8 迁移）](docs/specs/IPC_CONTRACT.md)
- [系统架构、3A/3B 分层调优与桌面端验收清单](docs/architecture.md)
- [全仓 14-Crate / 前端模块拓扑与边界台账](docs/design/architecture-overview.md) · [Cargo Workspace 清单](Cargo.toml)
