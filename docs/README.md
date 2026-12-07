# Meridian 文档索引

本文档为 Meridian 仓库的文档导航入口，按「冻结宪法与核心规范」「系统架构」「专题设计」分类索引。

## 冻结宪法与核心规范（`docs/specs/`）

- [Meridian 项目宪法（v1.2.0）](specs/CONSTITUTION.md)（同步镜像：[`.specify/memory/constitution.md`](../.specify/memory/constitution.md)）— 4 条不可妥协建筑红线、单一 D65 暗房视觉宪章、6 项作用域边界与治理修订流程。
- [统一信息架构与 D65 暗房视觉规范（IA_AND_UI_DESIGN）](specs/IA_AND_UI_DESIGN.md) — 四方基线（Claude Code Desktop / Figma / DaVinci Resolve / Grok Bot）、8 个 `SpaceId` 空间结构、单顶栏 40px 与 D65 令牌/四级按钮文法。
- [三路手感与物理交互参数冻结规范（FEEL_SPEC）](specs/FEEL_SPEC.md) — 冻结的动效曲线/时长、画布/导演台物理参数、流内浏览器视口与遥测点阵交互契约。
- [净室前后端通信契约（IPC_CONTRACT）](specs/IPC_CONTRACT.md) — 53 条已注册 Tauri IPC 命令、4 个 `os://*` 事件通道与 4 个 SQLite 迁移文件三方对齐清单。

## 系统架构与专题设计（`docs/design/`）

- [系统架构与核心接口契约](architecture.md) — 核心架构决策（ADR-01..09）、14-crate 单向依赖 DAG 与双轨执行 `Scoped MCP Gate` 4 层保证。
- [全仓架构总览](design/architecture-overview.md) — 14 个拆分子模块化的 Rust Crate、Tauri v2 宿主（`BrowserDriver` / `FileCredentialVault` / 零 CWD 回退）、模块化 React 前端、按需 Remotion Runner 与退出门槛。
- [Video Studio Rust 迁移架构与资产审计蓝图](design/video-rust-migration.md) — Tier 1–3 纯 Rust 接管、`remotion-runner.ts` 单次渲染与 `workers/video-node` 裁剪实测对比。
- [统一做法 × 岗位 × 算力三层正交模型](design/playbook-role-model.md) — `Method × Role × Pool` 四级继承解析与版本化灰度/回滚设计。
- [自主流转 MCN 运营架构](design/autonomous-mcn-os.md) — Human-on-the-Loop 多账号产线、部门巡检与 ROI 飞轮设计。
