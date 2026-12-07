# Meridian — 个人 Super-Agent 公司 OS 系统架构与接口契约（v1.0）

## 0. 已锁定架构决策总表（ADR）

| # | 决策维度 | 已拍板结论 |
| :--- | :--- | :--- |
| ADR-01 | **仓库形态** | 新建独立 Monorepo（目标品牌 **Meridian**），干净迁入重构，保持原 `video-workbench` / `agy-hub` / `agy-lens` 不受破坏；旧版 TS 草案保留在 `archive/v0-ts-draft` 分支 |
| ADR-02 | **运行与技术栈** | **Tauri v2 + 重 Rust OS 底座（`tokio` + `rusqlite`）+ 单一套 Vite / React 18 / TS（D65 暗房）统一前端**；仅 Video Studio 的 Remotion 与存量 TS 节点包/驱动以**按需拉起的薄 Node 24 Worker** 挂接 |
| ADR-03 | **存储与会话模型** | 全量 `rusqlite` WAL 统一存储会话树、遥测账本、配额周期、计划/租约与索引；原生支持 **`pi` 风格树形会话分叉（Fork/Tree）**；用户代码/视频项目目录保持 100% 纯净（零隐藏状态目录） |
| ADR-04 | **双轨执行引擎** | **轨道 A（内部专项 Loop）**：纯 Rust 双层 `NativeLoop` + 4 协议直连；**轨道 B（外部泛化 CLI Loop）**：首批支持 **Codex CLI（`codex app-server` 多账号 OAuth 池）**、**Gemini / Antigravity CLI**、**Minimal Headless DSH CLI**，通过 Rust 内置 `Scoped MCP Gate` + Turn 末自动 `steer` 实现全治理保真 |
| ADR-05 | **算力池合规边界** | **坚决不做反代**，100% 官方允许直连模式（轨道 A 客户端选路直连；轨道 B 隔离 `HOME` 官方 CLI 直连）；跨平台 `FileCredentialVault` 加密保管密钥 + 流式跨 chunk 脱敏 DFA |
| ADR-06 | **高并发三层治理** | `tokio` 异步调度 + 分端点并发槽位（`Semaphore` 放大多号池吞吐）+ 分部门隔离（代码部自动 Git Worktree / 视频部节点级 `ResourceLease` + Remotion 独立 1–2 路渲染限流队列）+ 顶部 **CEO 待办收件箱（Attention Queue）** |
| ADR-07 | **CFO 精确看板** | 仅统计本 OS 内部发起的任务消耗（API 池 + 托管 CLI + 视频媒体作业），数据 100% 自洽隔离；外部占用由 `agy-lens` 外部用量过滤器自动剔除以保证周期估值精度 |
| ADR-08 | **统一 UI 范式** | 单一套 React + D65 黑曜石暗房设计系统（见 [宪法](specs/CONSTITUTION.md)、[UI 规范](specs/IA_AND_UI_DESIGN.md) 与 [手感规范](specs/FEEL_SPEC.md)），对齐 Claude Code Desktop / Figma / DaVinci Resolve / Grok Bot 四方基线与 8 大模块化工作空间（`worked-blocks` 折叠、诚实顺序排队、子员工/Diff 托盘、`BrowserDriver` 支撑的流内吸顶浏览器、非模态编辑浮窗、遥测点阵），彻底淘汰双套 UI 与 DSH 宿主 |
| ADR-09 | **Phase 1 MVP** | Rust OS 底座 + 完整 Video Studio + 最小可用 Code Studio（Worktree 并发 + Diff 审查 + PTY 终端）同步落地 |

---

## 1. Crate 依赖 DAG（编译期单向约束）

```mermaid
flowchart TD
  CORE["os-core<br/>(ID / 错误 / FileCredentialVault / 脱敏 DFA / process 树)"]
  DB["os-db<br/>(rusqlite WAL / 0001..0004 迁移 / DAO)"]
  POOL["os-pool<br/>(router + pool_db / 5 策略 / Semaphore / ambiguous 闭锁)"]
  TEL["os-telemetry<br/>(context / pricing / LOOCV calibration / CycleDrill / store)"]
  GOV["os-governance<br/>(活计划 / gates / SOP diff / ResourceLease / CEO 收件箱)"]
  SCHED["os-scheduler<br/>(部门工单总线 / 账号硬预算 / Auto-QA / 零Token日报)"]
  SDK["os-studio-sdk<br/>(StudioPlugin Trait / StudioRegistry / Scoped MCP 协议)"]
  RT["os-runtime<br/>(runtime 子模块 / Track A NativeLoop + Track B CliOrchestrator)"]
  CODE["studio-code<br/>(worktree + plugin + diff + PTY 终端)"]
  VIDEOCORE["studio-video + studio-video-drivers<br/>(纯 Rust 工作区/资产/媒体驱动)"]
  VIDEO["studio-video-bridge<br/>(tools + verification + 按需 Remotion 渲染池)"]
  OSAPP["os-app<br/>(MeridianApp: catalog / assets / governance / BrowserDriver)"]
  APP["apps/desktop (Tauri v2 53 IPC · 零 CWD 回退) + apps/web (React 18 D65 模块化 UI)"]

  CORE --> DB
  CORE --> POOL
  DB --> POOL
  CORE --> TEL
  DB --> TEL
  CORE --> GOV
  DB --> GOV
  POOL --> GOV
  CORE --> SCHED
  DB --> SCHED
  GOV --> SCHED
  TEL --> SCHED
  CORE --> SDK
  GOV --> SDK
  CORE --> RT
  DB --> RT
  POOL --> RT
  TEL --> RT
  GOV --> RT
  SDK --> RT
  SDK --> CODE
  GOV --> CODE
  CORE --> CODE
  CORE --> VIDEOCORE
  POOL --> VIDEOCORE
  SDK --> VIDEO
  GOV --> VIDEO
  POOL --> VIDEO
  TEL --> VIDEO
  CORE --> VIDEO
  VIDEOCORE --> VIDEO
  RT --> OSAPP
  SCHED --> OSAPP
  CODE --> OSAPP
  VIDEO --> OSAPP
  OSAPP --> APP
```

**编译期护栏**：`crates/os-*` 内核层（含 `[dev-dependencies]`）绝对禁止反向依赖 `os-app` 或任何 `studio-*` crate（`crates/os-runtime/Cargo.toml` 已彻底移除逆向测试依赖），保证跨工作室零侵入单向 DAG；前端 `apps/web/src/lib/bridge/` 严密隔离所有 `invokeKernel` 与 `__TAURI_INTERNALS__` 访问。

---

## 2. 双轨执行与 `Scoped MCP Gate` 4 层保证

外部 CLI（`codex app-server` / `gemini` / `dsh`）接入视频部与代码部时，通过 4 层硬机制确保完全流转进工作台治理环：

1. **工具面硬收口**：Rust `os-runtime` 为每个 CLI 会话动态暴露带一次性 `session_token` 的本地 `Scoped MCP Gate`；禁止 CLI 原生越权写工具（视频子员工与做法库锁定 `--sandbox read-only` + `mcp_servers.os_studio`，`tool_timeout_sec = 86400`），所有写操作 100% 经 `os-governance` 的 `Admission` 与 `ResourceLease`。
2. **Turn 前门禁**：唤起 `turn/start` 前在 Rust 同步校验 `WorkflowGate` 与 `Admission`，未通过直接拒绝。
3. **Step 间动态状态附带（Post-Tool State Delta）**：每次 MCP `tools/call` 返回前比对 `render_context().state_hash` 与 `loop_guard` 步数，有变化时在返回值末尾附带 `<studio_state_delta>` / `<milestone_notice>`。
4. **Turn 末校验拦截与自动 `steer`**：收到 CLI `turn.completed` 时先截住，触发 `studio.verify_edits(wrote_targets)` 与 `loop_guard`；校验失败通过 `turn/steer`（或同 session `resume`）原地自动续跑补救子 Turn（最多 2 次），通过后才释放 `ResourceLease` 并广播 `TurnCompleted`。

### 不可妥协的运行时安全铁律

- **有副作用禁止跨号重试**：某步一旦写入文件或提交计费媒体作业后失败，严禁自动切号/切渠道重跑该步。
- **媒体生成 `ambiguous` 绝对 fail-closed**：上游状态不明时立即停止自动降级并记入 `attention_queue` 告警，防止双倍扣费。
- **崩溃零死锁**：`ResourceLease` 10s 心跳 / 30s TTL，且与 `PoolLease` 的 Rust `Drop` 绑定，任何进程或任务异常退出毫秒级回收槽位与租约。

---

## 3. 高并发三层调度架构（代码部 × 视频部并行）

```mermaid
flowchart LR
  CEO["CEO 统一驾驶台 + 顶部 Attention Queue (只冒泡审批/门禁/问答/冲突)"]

  subgraph SCHED["Rust tokio 全局并发调度器"]
    Q_CODE["代码部 并发任务 (3-8 路)<br/>自动独立 Git Worktree · 完毕汇总 Diff 审阅"]
    Q_VID["视频部 并发任务 (5-15 路)<br/>纯作品目录 + 节点级 ResourceLease 放行兄弟并发"]
    Q_REN["Remotion 渲染限流池<br/>Semaphore(1..=2) 物理隔离 · 不拖垮 Agent I/O"]
  end

  subgraph POOL_SEM["os-pool 分端点并发信号量 (多号池 = 并发放大器)"]
    S_CODEX["Codex 多号 OAuth 池 (app-server 长连接)"]
    S_API["三方 API 粘性池 (保 Prompt Cache + 429 自动分流)"]
    S_MEDIA["媒体生成渠道池 (ambiguous 立即熔断)"]
  end

  CEO --> Q_CODE & Q_VID
  Q_VID -->|"vw_export 独立排队"| Q_REN
  Q_CODE --> S_CODEX & S_API
  Q_VID --> S_API & S_CODEX & S_MEDIA
  Q_CODE & Q_VID -.->|"需拍板卡点"| CEO
```

---

## 4. 三仓资产迁移地图

| 原仓库资产 | 处置策略 | 落入 Meridian 位置 |
| :--- | :--- | :--- |
| `video-workbench`: `agent/{workflow,guidance,worker-registry,guards}`, `workshop/conversion` | 上提泛化为 Rust 治理层 | `crates/os-governance/` |
| `video-workbench`: `project`, `assets`, `providers`, `packages`, `nodes/`, `drivers/`, `export/remotion` | 保留为按需 Node 24 Worker 复用，彻底剥离 38 个 DSH 包 | `workers/video-node/` + `crates/studio-video-bridge/` |
| `video-workbench`: `client/{ui,workspace,editor,workshop}`, `DESIGN.md` | 迁入统一 Vite/React D65 前端 | `apps/web/src/design/` + `apps/web/src/studios/video/` |
| `video-workbench`: `plugin.ts`, `adapter/dsh.ts`, `cordis.patch.yml`, `dsh-core-runtime.ts`, `dsh-shell.ts` | **彻底抛弃** | — |
| `agy-hub`: `codex-accounts`, `codex-quota`, `quota-guard`, `codex-wake`, `gateways`, `redact-dfa`, `responsibilities` | 转写升级为 Rust 并发模块（补齐粘性池 + `Semaphore` + Keychain） | `crates/os-pool/` + `crates/os-governance/` |
| `agy-hub`: `backends/{codex,dsh}`, `chrome-mcp-gate` | 升级为 `codex app-server` + `Scoped MCP Gate` + Gemini/DSH 适配 | `crates/os-runtime/` |
| `agy-hub`: `web/`（worked-blocks、追问队列、子员工托盘、Diff 抽屉、多号配置页） | 算法与交互范式用 React + D65 令牌统一重现 | `apps/web/src/shell/` + `apps/web/src/studios/code/` + `apps/web/src/stages/engines/` |
| `agy-lens`: `lib/{calibration,pricing,quota,context}`, `web/format.js` | 转写核心算法进 Rust（仅算本 OS 自洽账本）+ React 渲染看板 | `crates/os-telemetry/` + `apps/web/src/shell/right-rail/` |

---

## 5. 规范与契约索引

> 详细红线、UI/手感规范与 53 条 IPC 接口定义见 `docs/specs/` 冻结规范族：

- [Meridian 项目宪法（v1.2.2）](specs/CONSTITUTION.md)
- [统一信息架构与 D65 暗房视觉规范（IA_AND_UI_DESIGN）](specs/IA_AND_UI_DESIGN.md)
- [三路手感与物理交互参数冻结规范（FEEL_SPEC）](specs/FEEL_SPEC.md)
- [净室前后端通信契约（IPC_CONTRACT · 53 IPC + 4 事件 + 4 迁移）](specs/IPC_CONTRACT.md)
- [全仓架构总览（14 Rust Crates）](design/architecture-overview.md)
