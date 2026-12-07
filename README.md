# Meridian

**Meridian** 是一个本地优先的个人 Super-Agent 公司 OS（桌面优先、高并发、全成本透明），基于 **Tauri v2 + 重 Rust (`tokio` / `rusqlite`) 核心底座 + 单一套 Vite / React 18 D65 暗房统一前端**构建，通过极薄 `StudioPlugin` 协议挂载多个业务工作室（包含 **Video Studio 视频工作室** 与 **Code Studio 代码工作室**）。

## 目录拓扑

| 路径 | 职责说明 |
| :--- | :--- |
| [`crates/`](crates/) | Rust Workspace（13 个领域/内核 Crate + 1 个 Tauri 桌面宿主 Crate 共 **14 个** Workspace Crate，严格遵守 `os-*` 单向 DAG） |
| [`workers/video-node/`](workers/video-node/) | 按需单次拉起的薄 Node 24 Worker（承载 `remotion-runner.ts` 与保留创意资产，彻底剥离 `@deepseek-ai/*`） |
| [`apps/desktop/`](apps/desktop/) | Tauri v2 桌面原生壳（53 条 IPC 命令、4 个 `os://*` 事件通道、系统托盘与宿主受控目录管理） |
| [`apps/web/`](apps/web/) | 单一套 Vite + React 18 + TS 统一前端（单一 D65 黑曜石暗房、流内吸顶浏览器、工作块聚合、CFO 遥测与双工作室舞台） |
| [`docs/specs/`](docs/specs/) | 冻结宪法（`CONSTITUTION.md` v1.2.0）与 UI / 手感 / IPC 权威规范 |
| [`crates/os-db/migrations/`](crates/os-db/migrations/) | `rusqlite` WAL 幂等迁移（`0001_schema.sql` – `0004_pool_strategies_and_turn_recovery.sql`） |

## 本机环境前置要求（Windows）

- **Node.js `>= 22 / 24`**（运行 `apps/web` 与按需拉起的 `workers/video-node`）
- **WebView2 Runtime**（Windows Tauri v2 必需）
- **Visual Studio C++ Build Tools (MSVC)** + **Rustup (`rustc` + `cargo`)**（用于编译 Rust 核心工作区与 Tauri 桌面壳）

## 文档与契约入口

- [Meridian 文档总索引](docs/README.md)
- [项目宪法（v1.2.0）](docs/specs/CONSTITUTION.md) · [镜像宪法](.specify/memory/constitution.md)
- [统一信息架构与 D65 暗房规范](docs/specs/IA_AND_UI_DESIGN.md) · [物理交互手感规范](docs/specs/FEEL_SPEC.md)
- [前后端通信契约（53 IPC + 4 事件）](docs/specs/IPC_CONTRACT.md)
- [系统架构与核心接口契约](docs/architecture.md) · [Cargo Workspace 清单](Cargo.toml)
