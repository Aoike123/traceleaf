# Meridian 文档索引

本文档为 Meridian 仓库的唯一文档导航入口，按「冻结宪法与核心规范」「系统架构与运维台账」「各工作区说明」分类索引（所有已废弃的历史迁移草案已破坏性清理，不存在双套口径）。

## 冻结宪法与核心规范（`docs/specs/`）

- [Meridian 项目宪法（v2.2.0）](specs/CONSTITUTION.md)（同步镜像：[`.specify/memory/constitution.md`](../.specify/memory/constitution.md)）— 4 条不可妥协架构红线、单一 D65 暗房视觉宪章、平等三栏组织模型、6 项作用域边界与治理修订流程。
- [统一信息架构与 D65 暗房视觉规范（IA_AND_UI_DESIGN）](specs/IA_AND_UI_DESIGN.md) — 四方基线（Claude Code Desktop / Figma / DaVinci Resolve / Grok Bot）、动态「部门 → 员工 (Bot)」×「N:M 做法 ↔ ComboHub」、`WorkspaceViewRegistry` 三栏双向槽位与顶栏双悬浮面板（`Overview` + `agy-lens`）、WCAG 2.2 AA 与 D65 令牌/四级按钮文法。
- [三路手感与物理交互参数冻结规范（FEEL_SPEC）](specs/FEEL_SPEC.md) — 冻结的动效曲线/时长、画布/导演台物理参数、流内浏览器视口与顶栏悬浮遥测点阵交互契约。
- [净室前后端通信契约（IPC_CONTRACT）](specs/IPC_CONTRACT.md) — 69 条已注册 Tauri IPC 命令、4 个 `os://*` 事件通道与 13 个 SQLite 迁移文件（`0001`–`0013`）三方对齐清单。

## 系统架构与工程台账

- [系统架构、分层调优与实机验收清单](architecture.md) — 核心架构决策（ADR-01..09）、14-Crate 单向依赖 DAG、`ExecutionTrack::Adaptive` / `QuotaGuard` / `CanonicalTranscript::handoff()`、`Scoped MCP Gate` 4 层保证、**3A/3B UI 分层调优指南**与**实机桌面端 E2E 边界及手工冒烟清单**。
- [全仓模块拓扑与次级文件边界台账](design/architecture-overview.md) — 14 个拆分子模块化的 Rust Crate、React `WorkspaceViewRegistry` 三栏动态架构拓扑、退出门槛与**R4 拆分实测明细及次级大文件边界台账**。

## 工作区入口（Workspace READMEs）

- [`apps/desktop/README.md`](../apps/desktop/README.md) — Tauri v2 原生壳与宿主受控目录说明。
- [`apps/web/README.md`](../apps/web/README.md) — React 18 D65 暗房前端结构与校验命令。
- [`workers/video-node/README.md`](../workers/video-node/README.md) — 按需单次 Remotion 渲染 Worker 与创意资产包说明。
