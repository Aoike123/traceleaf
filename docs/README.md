# Meridian 文档索引

本文档为 Meridian 仓库的文档导航入口，按「系统基线」「实施路线」「架构与专题设计」分类索引。

## 核心基线与路线图

- [系统架构与核心接口契约（v1.0）](architecture.md) — 锁定架构决策（ADR-01..09）、Crate 依赖 DAG、双轨执行与 `Scoped MCP Gate` 4 层保证。
- [Phase 1 实施路线与验收清单（M1–M4）](roadmap.md) — 仓库工具链、M1–M4 交付范围、验收标准、Exit Gates #1–#5 及 Phase 2 远期索引。

## 专题架构与设计文档（`docs/design/`）

- [全仓架构总览（Wave 4 基线）](design/architecture-overview.md) — 12-crate Rust 核心、Tauri v2 宿主、模块化 React 前端、按需 Remotion Runner、信任/锁/预算边界与复杂度规范。
- [UI 架构规范（`agy-monochrome` · Phase 1 权威版）](design/ui-architecture.md) — D65 暗房/日光双主题令牌、三栏布局、遥测语义文法与精密操作台交互规范。
- [Video Studio Rust 迁移架构与资产审计蓝图](design/video-rust-migration.md) — Tier 1–3 纯 Rust 接管、`remotion-runner.ts` 单次渲染与 `workers/video-node` 裁剪实测对比。
- [统一做法 × 岗位 × 算力三层正交模型](design/playbook-role-model.md) — `Method × Role × Pool` 四级继承解析与版本化灰度/回滚设计（Phase 2）。
- [自主流转 MCN 运营架构](design/autonomous-mcn-os.md) — Human-on-the-Loop 多账号产线、部门巡检与 ROI 飞轮设计（Phase 2）。
