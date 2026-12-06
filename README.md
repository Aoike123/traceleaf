# Meridian

**Meridian** 是一个本地优先的个人 Super-Agent 公司 OS（桌面优先、高并发、全成本透明），基于 **Tauri v2 + 重 Rust (`tokio` / `rusqlite`) 核心底座 + 单一套 Vite / React 18 D65 暗房统一前端**构建，通过极薄 `StudioPlugin` 协议挂载多个业务工作室（首期包含 **Video Studio 视频工作室** 与 **Code Studio 代码工作室**）。

> 当前状态：v1.0 架构、数据库/Trait 契约与 Phase 1 实施路线已落盘；原 TS 草案已完整归档至本地分支 `archive/v0-ts-draft`。

## 目录拓扑

| 路径 | 职责说明 |
| :--- | :--- |
| [`crates/`](crates/) | Rust Workspace（9 个严格单向依赖核心 crate：`os-core`、`os-db`、`os-pool`、`os-telemetry`、`os-governance`、`os-studio-sdk`、`os-runtime`、`studio-code`、`studio-video-bridge`） |
| [`workers/video-node/`](workers/video-node/) | 按需拉起的薄 Node 24 Worker（承载 Remotion 渲染与现有 `video-workbench` `nodes/` / `drivers/`，彻底剥离 DSH 宿主） |
| [`apps/desktop/`](apps/desktop/) | Tauri v2 桌面原生壳（窗口、系统托盘、快捷键、OS 原生能力与命令桥） |
| [`apps/web/`](apps/web/) | 单一套 Vite + React 18 + TS 统一前端（D65 暗房系统、`agy-hub` 实战指挥流范式、算力池中心、CFO 精确驾驶舱与工作室动态舞台） |
| [`docs/architecture.md`](docs/architecture.md) | 个人公司 OS v1.0 完整系统架构、双轨执行协议、高并发治理与迁移契约 |
| [`docs/roadmap.md`](docs/roadmap.md) | Phase 1（M1–M4）可执行实施计划、模块拆解、验收测试与退出红线 |
| [`crates/os-db/migrations/0001_init.sql`](crates/os-db/migrations/0001_init.sql) | `rusqlite` WAL 核心库 DDL（会话树、流量池、四级成本遥测、周期校准、租约与 CEO 收件箱） |

## 本机环境前置要求（Windows）

- **Node.js `>= 22 / 24`**（运行 `apps/web` 与按需拉起的 `workers/video-node`）
- **WebView2 Runtime**（Windows Tauri v2 必需）
- **Visual Studio C++ Build Tools (MSVC)** + **Rustup (`rustc` + `cargo`)**（用于编译 Rust 核心工作区与 Tauri 桌面壳）

## 文档与契约入口

- [系统架构与核心接口契约（v1.0）](docs/architecture.md)
- [Phase 1 实施路线与验收清单（M1–M4）](docs/roadmap.md)
- [SQLite WAL 核心 Schema (`0001_init.sql`)](crates/os-db/migrations/0001_init.sql)
- [Cargo Workspace 清单](Cargo.toml)
