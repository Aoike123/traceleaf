# Meridian 全仓架构总览（Wave 4 基线）

> **关联文档**：[系统架构与接口契约（v1.0）](../architecture.md) · [Phase 1 实施路线图](../roadmap.md) · [UI 架构规范](ui-architecture.md) · [Video Studio Rust 迁移蓝图](video-rust-migration.md)

本文提供 Meridian 在 Wave 4 完成后的端到端架构地图：涵盖 **12 个 Rust Core/Studio Crates**、**Tauri v2 桌面宿主（`apps/desktop/src-tauri`）**、**模块化 React 18 精密操作台（`apps/web`）** 与 **按需单次拉起的 Remotion Runner + 创意资产（`workers/video-node`）**，并明确信任边界、锁与预算隔离、5 条退出红线（Exit Gates #1–#5）及前端复杂度设计约束。

---

## 1. 全仓数据流与进程边界

```mermaid
flowchart LR
  WEB["apps/web (React 18 · agy-monochrome D65 暗房)"] -->|"Tauri IPC Commands & Events"| TAURI["apps/desktop/src-tauri (Tauri v2 宿主)"]
  TAURI -->|"调度 / 治理 / 账本"| OS["Rust OS Core (os-core · os-db · os-pool · os-telemetry · os-governance · os-scheduler · os-runtime)"]
  OS -->|"os-studio-sdk StudioPlugin"| CODE["crates/studio-code (Git Worktree · Diff · PTY)"]
  OS -->|"os-studio-sdk StudioPlugin"| VBRIDGE["crates/studio-video-bridge (控制面 + RenderGate 1..=2)"]
  VBRIDGE -->|"Tier 1-2 纯 Rust 工具与 8 组驱动"| VIDEO["crates/studio-video + crates/studio-video-drivers"]
  VBRIDGE -->|"Tier 3 仅 vw_export_render 按需单次拉起"| RUNNER["workers/video-node/src/remotion-runner.ts (RenderQueue limit=1 · 用完即退)"]
  ASSETS["workers/video-node/nodes/** (composition · media · voice · pack.json)"] -.->|"声明式创意资产与合成契约"| RUNNER
```

---

## 2. 12-Crate Rust 核心层分工

| 层级 | Crate | 核心职责与边界 |
| :--- | :--- | :--- |
| **OS 底座** | `crates/os-core` | 通用原语与 `OsError`、OS Keychain / AES-GCM 凭据库（`CredentialVault`）、跨 chunk 脱敏状态机（`RedactionDfa`）、路径穿越与符号链接防线（`path_guard`）。 |
| **OS 底座** | `crates/os-db` | `rusqlite` WAL 持久化引擎、版本化迁移器（`0001_init.sql`、`0002_playbooks_and_mcn.sql`）与强类型 DAO（会话树、遥测账本、配额周期、租约、审批队列、SOP 与 MCN 账号）。 |
| **算力与路由** | `crates/os-pool` | 官方直连流量池路由器（严禁本地反代）：分端点 `tokio::sync::Semaphore` 并发控制、5 种路由策略（含 `StickyPriority`）、429 冷却与媒体 `Ambiguous` 熔断状态机。 |
| **精算与遥测** | `crates/os-telemetry` | 基于 `dedupe_key` 去重的自洽成本账本、100 点上下文矩阵（`allocate_context_dots`）、多层定价、Ridge WLS + 解析 LOOCV 周期校准与 4 级成本归因（严格分离 `output_tokens` 与 `reasoning_tokens`）。 |
| **公司治理** | `crates/os-governance` | 节点级 `ResourceLease`（心跳/TTL 自动回收）、`AttentionQueue`（CEO 收件箱）、滚动活计划与门禁（`gates.json` 防自批）、SOP 提纯与角色路由。 |
| **调度与质检** | `crates/os-scheduler` | 确定性 MCN 排期总线、`CronExpr` 解析、跨部门工单状态机（`DeptTicket`）、零 Token 部门巡检（`DepartmentHeadLoop`）、视频 Auto-QA Rubric 门禁与 SOP Canary 灰度守卫。 |
| **插件契约** | `crates/os-studio-sdk` | 解耦的工作室 `StudioPlugin` Trait、`StudioSessionCtx`、`ToolDef` 与 `ScopedMcpGate` 协议边界；确保 `crates/os-*` 零反向依赖具体工作室。 |
| **双轨执行** | `crates/os-runtime` | **Track A**（纯 Rust `NativeLoop` 直连 4 种 Wire 协议并采集精确 TTFT / `tok/s` / 上下文快照）与 **Track B**（外部 CLI 编排器 + `ScopedMcpGate` + Turn 末 `verify_edits` 与自动 `steer`）。 |
| **代码工作室** | `crates/studio-code` | 自动隔离的 Git Worktree 并发监督器、`--numstat` 与 hunk Diff 解析、单文件还原、嵌入式 PTY 终端（`pty`）与路径安全校验（`path_guard`）。 |
| **媒体驱动** | `crates/studio-video-drivers` | 8 组纯 Rust 媒体协议驱动（`custom`、`openai-compatible`、`openrouter`、`fal`、`replicate`、`dashscope`、`ark`、`minimax`）与模型 profile 路由。 |
| **视频领域** | `crates/studio-video` | 纯 Rust 视频项目扫描、画布/节点模型校验、配音修订与本地工具实现，彻底替换常驻 Node 控制面。 |
| **视频桥接** | `crates/studio-video-bridge` | 实现 `StudioPlugin`、调度 Tier 1–2 原生 Rust 工具与媒体驱动、以 `RenderGate`（并发钳制为 `1..=2`）限流按需拉起单次 Remotion 渲染子进程。 |

---

## 3. Desktop 宿主、薄 React 前端与按需 Video Worker

### 3.1 Tauri v2 Desktop 宿主（`apps/desktop/src-tauri`）
- `src/state.rs` 初始化 `AppState`（挂载 `OsDb`、12-crate 服务实例与 `resolve_video_worker_config`）。
- `src/lib.rs` 暴露 Tauri IPC Commands（`get_bootstrap_state`、`list_attention_queue`、`resolve_attention_item`、`create_thread`、`fork_thread`、`send_turn`、`video_call_tool`、`code_call_tool`、`list_role_profiles`、`list_unified_methods`、`resolve_role_binding`、`evaluate_qa_gate` 等），并订阅后端广播向前端推送 `os://attention-updated`、`os://telemetry-updated`、`os://runtime-event`。
- 进程退出时调用 `video_studio.shutdown()` 清理在途导出子进程。

### 3.2 薄 React 前端（`apps/web/src`）
- **视觉与布局约束**：严格遵循 `agy-monochrome`（`src/design/tokens.css` 与 `global.css`）：左侧导航固定 4 个一级入口（`总览`、`组织与做法`、`模型池`、`设置`），Video Studio 监看区保持恒定 `#0A0B0E`（`--vw-monitor`）且**底部不设输入框（NO bottom composer）**。
- **Wave 4 模块化目录结构**：
  - `src/contracts/os.ts`：前后端共享 IPC 与领域类型契约。
  - `src/lib/bridge/`（由 `src/lib/bridge.ts` 全量 re-export）：拆分为 `types.ts`、`core.ts`、`playbooks.ts`、`video.ts`、`attention-cards.ts`、`telemetry.ts`、`telemetry-history.ts`、`index.ts`。
  - `src/lib/workspace-fixtures/`（由 `src/lib/workspace-fixtures.ts` 全量 re-export）：拆分为 `types.ts`、`shell-fixtures.ts`、`quota-fixtures.ts`、`history-live-video.ts`、`index.ts`。
  - `src/lib/preview-data/`（由 `src/lib/preview-data.ts` 全量 re-export）：拆分为 `types.ts`、`threads-and-pools.ts`、`telemetry-and-studio.ts`、`initial-state.ts`、`playbook-preview.ts`、`index.ts`。
  - `src/app/` 与 `src/App.tsx`：拆分 `useTauriKernelSync.ts`、`useWorkbenchActions.ts`、`useDerivedTelemetry.ts`、`CenterStageRouter.tsx`、`SettingsStage.tsx`。
  - `src/shell/right-rail/` 与 `src/shell/RightTelemetryRail.tsx`：拆分 `formatters.ts`、`OverviewPane.tsx`、`QuotaPane.tsx`、`HistoryPane.tsx`、`LivePane.tsx`、`VideoInspectorPanes.tsx`。
  - `src/studios/video/`：拆分 `VideoCanvasPane.tsx`、`VideoDirectorPane.tsx`、`VideoLibraryAndMethodPanes.tsx`、`VideoStudioStage.tsx`。

### 3.3 按需单次 Remotion Runner 与创意资产（`workers/video-node`）
- **按需单次进程**：仅在 `vw_export_render` 执行真实视频合成导出时，由 `studio-video-bridge` 拉起 `workers/video-node/src/remotion-runner.ts`（内置 `RenderQueue(limit = 1)` 与 `path-guard.ts`），输出单行 JSON 后立即退出，零常驻内存与监听端口。
- **创意资产保留**：`workers/video-node/nodes/**`（包含 `composition/`、`media/`、`voice/`、`generation/pack.json`）与 `src/host/export/remotion/runtime.ts` 完整保留，为合成与导出提供声明式 Schema 与动效求值。

---

## 4. 信任、锁与预算边界

| 边界维度 | 强约束机制 | 落点位置 |
| :--- | :--- | :--- |
| **工具与文件权限** | 外部 CLI 仅通过带一次性 `session_token` 的 `ScopedMcpGate` 调工具；路径经 `path_guard` 校验拒绝 `..`、UNC 与符号链接逃逸；凭据零明文落盘。 | `os-core` · `os-runtime` · `studio-code` · `workers/video-node/src/path-guard.ts` |
| **并发锁隔离** | 代码部按任务隔离独立 Git Worktree；视频部按节点持 `ResourceLease`（心跳续期 + TTL 自动回收）放行兄弟节点并行；导出经 `RenderGate(1..=2)` 物理隔离。 | `os-governance` · `studio-code` · `studio-video-bridge` |
| **预算与防重熔断** | 单号日/月硬预算上限触线自动冻结，仅 CEO 收件箱审批解锁；媒体生成 `ambiguous` 状态触发 fail-closed 熔断，禁止自动切池或重提。 | `os-pool` · `os-scheduler` · `apps/web/src/lib/bridge/attention-cards.ts` |

---

## 5. 五条退出红线（Exit Gates #1–#5）

1. **Gate #1 · 零 DSH 宿主残留**：全仓与 `workers/video-node` 彻底剥离 `@deepseek-ai/dsh-*` 与 `@deepseek-ai/cordis` 依赖。
2. **Gate #2 · 零本地反代**：所有模型与媒体请求走客户端直连或隔离 `HOME` 的官方 CLI 直连。
3. **Gate #3 · 零双口径重复计数**：LLM 调用按 `dedupe_key` 唯一落账，且 **`output_tokens` 与 `reasoning_tokens` 严格分离**，严禁合并或互相混算。
4. **Gate #4 · 项目目录 100% 纯净**：用户视频与代码项目目录绝不写入 `.meridian/`、`.vw/` 等隐藏状态库（Code Worktree 与导出缓存由宿主数据目录受控管理）。
5. **Gate #5 · 媒体防重扣费 & 写后禁跨号重试**：`ambiguous_alert` 必须 fail-closed 进入 CEO 收件箱且仅呈现人工核对动作（禁止重试/切池文案）；外部 CLI 单步产生写副作用后禁止自动跨号重跑。

---

## 6. 前端复杂度与性能设计规范

1. **禁止渲染热路径出现 $O(n^2)$ 嵌套查询**：在 `.map()`、`.reduce()` 或列表过滤内严禁嵌套 `.find()`、`.includes()`、`.some()`、`.filter()`；统一通过 `useMemo` 预建 `Map` / `Set` 索引（如 `nodeById`、`leaseByKey`、`routeByRoleId`、`stoppedSet`、`cleanedSet`、`revertedSet`、`expandedSet`）。
2. **单遍聚合（Single-Pass Aggregation）**：遥测总览、历史按模型/按线程归因、部门日报汇总、Token 分组与渲染队列统计均在单次遍历内完成，避免多次 `.filter()` 扫描与临时 `flatMap` 分配。
3. **事件流 $O(1)$ 去重**：实时 `usage_recorded` 事件通过 `Set<string>`（`seenDedupeKeysRef`）做 $O(1)$ 幂等去重，避免随会话事件增长退化为 $O(n^2)$。
4. **树遍历线性化**：会话分支叶子深度计算（`listBranchLeaves`）使用共享节点索引与记忆化深度缓存，保证 $O(n)$ 时间复杂度并防护环路。
