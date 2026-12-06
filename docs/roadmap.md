# Meridian Phase 1 实施路线与验收清单（M1–M4）

> 对应架构基线：[系统架构与核心接口契约（v1.0）](architecture.md) · 核心数据库：[0001_init.sql](../crates/os-db/migrations/0001_init.sql)

本计划仅描述 Phase 1 MVP 的可执行拆解：交付 **重 Rust 个人公司 OS 底座 + 完整 Video Studio + 最小可用 Code Studio + 统一 D65 暗房前端与 CFO 驾驶舱**，并同步验证代码部 × 视频部高并发运行。

---

## 0. 前置条件（本机工具链就绪）

当前主机已就绪：`Node.js v26.13.1`、`npm 11.20.0`、`git 2.56.0`、`WebView2 158.0.4370.61`。本机未安装 `winget`，开始 M1 Rust 编码前需通过官方安装包完成：

1. 安装 **Visual Studio 2022 Build Tools（MSVC C++ 桌面开发负载，需在管理员 PowerShell 中运行并触发 UAC）**：
   ```powershell
   curl.exe -sSfL https://aka.ms/vs/17/release/vs_BuildTools.exe -o "$env:TEMP\vs_BuildTools.exe"
   Start-Process -Wait -FilePath "$env:TEMP\vs_BuildTools.exe" -ArgumentList '--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'
   Remove-Item "$env:TEMP\vs_BuildTools.exe" -Force
   ```
2. 安装 **Rustup（用户态安装，无需管理员权限；需 Rust `>= 1.85` 以支持 `edition = "2024"`）**：
   ```powershell
   curl.exe -sSfL https://win.rustup.rs/x86_64 -o "$env:TEMP\rustup-init.exe"
   & "$env:TEMP\rustup-init.exe" -y --default-toolchain stable --default-host x86_64-pc-windows-msvc
   Remove-Item "$env:TEMP\rustup-init.exe" -Force
   ```
3. 重开终端验证编译基线：
   ```powershell
   rustc --version
   cargo --version
   cargo check --workspace
   ```

---

## 1. M1 — 骨架、凭据库与 WAL 持久化（`os-core` + `os-db` + `apps/desktop`）

### 交付范围
1. **`os-core`**：
   - 实现 `CredentialVault` 双层后端：Windows Credential Manager / OS Keychain 优先 + `~/.meridian/credentials.enc` AES-GCM 加密文件兜底（密钥零明文日志）。
   - 完善 `RedactionDfa`：移植 `agy-hub` 跨 chunk 增量状态机，覆盖 API Key、敏感 Header、Codex OAuth `access_token` / `refresh_token` / `id_token`。
   - 系统级安全辅助：路径归一化与防穿越校验（拒绝 UNC / 符号链接越界 / NUL 字节）、OS 回收站删档封装。
2. **`os-db`**：
   - 基于 `rusqlite`（WAL + `foreign_keys=ON` + `busy_timeout=5000`）实现连接池与版本化迁移器。
   - 补齐 13 张核心表的强类型 DAO：
     - `workspaces`（含作品锚点指纹与路径变动重连）
     - `threads` / `thread_nodes`（树形祖先回溯查询、`fork_thread`、叶子指针更新）
     - `pool_endpoints` / `role_routes`
     - `telemetry_llm_calls` / `telemetry_media_jobs` / `quota_cycles` / `quota_observations`
     - `resource_leases` / `attention_queue` / `workflows` / `sop_methods`
3. **`apps/desktop`**：
   - 初始化 Tauri v2（`src-tauri/`），挂载 Cargo Workspace crates，配置系统托盘、全局快捷键与基础 IPC Commands/Events 通道。

### 验收标准
- `cargo test -p os-core -p os-db` 全绿：
  - 重复执行 `0001_init.sql` 幂等不报错；
  - `thread_nodes` 树形分叉插入与从指定 `node_id` 回溯完整前缀链路正确；
  - `RedactionDfa` 对跨 2 个以上随机切片 chunk 的密钥完成 100% 脱敏掩码。

---

## 2. M2 — 并发流量池、双轨 Runtime 与治理底座（`os-pool` + `os-runtime` + `os-governance` + `os-telemetry`）

### 2.1 `os-pool`（100% 官方允许直连模式，严禁本地反代）
- 实现 `PoolRouter`：
  - 为每个端点维护独立 `tokio::sync::Semaphore(max_concurrency)`，`PoolLease` Drop 时自动归还并发许可；
  - 支持 5 种路由策略：`StickyPriority`（同 `thread_id` 优先粘在健康端点保 Prompt Cache）、`MostRemaining`、`ExpiringSoon`、`WeightedRoundRobin`、`LowestLatency`；
  - 冷却状态机：429 按 `retry-after` 或指数退避冷却，认证失效标 `auth_invalid`，**媒体 `Ambiguous` 触发 fail-closed 熔断（绝不自动切渠道重试）**。
- 迁入并转写 `agy-hub` Codex 订阅号池能力：
  - 隔离账号 `HOME` 管理（支持导入本机 `~/.codex` / `auth.json`、`account_id` 去重防串号）；
  - 通过 `codex app-server` JSON-RPC 读取 `account/rateLimits/read` 实时 5h / weekly 窗口；
  - `QuotaGuard`（满额自动降级切到 API 池、重置后恢复）+ 可选单周期熔断 `AutoWake`（默认严格关闭）。

### 2.2 `os-runtime`（双轨执行内核）
- **轨道 A：`NativeLoopDriver`（纯 Rust `pi-agent-core` 风格双层循环）**：
  - 实现 4 个直连 Wire Adapter（`reqwest` + SSE 解析）：`openai-completions`、`openai-responses`、`anthropic-messages`、`google-generative-ai`；
  - 双层循环：外层消费 `followup` 队列，内层执行 `transform_context → LLM Call → Tool Calls → Steer Check → Continue`；
  - **零损耗精确埋点**：发请求前统计 `ContextBreakdown` 各分类字节/Token；流式读取精确计算 `TTFT`、`stream_duration_ms`、`stream_tok_per_sec`；
  - **跨渠道/跨协议无缝热切**：Step 边界遇 429/5xx 自动切换池内下一健康端点（含跨 OpenAI ↔ Anthropic ↔ Gemini 消息格式转换），不丢会话历史。
- **轨道 B：`CliOrchestrator`（外部泛化 CLI 流转进 Loop）**：
  - 首批适配器：**Codex CLI（`codex app-server` 双向 JSON-RPC，支持真 `turn/steer` 与毫秒级 `turn/interrupt`）**、**Gemini / Antigravity CLI**、**Minimal Headless DSH CLI**；
  - 实现 Rust **`ScopedMcpGate`**（按会话签发一次性 `session_token`，过滤未授权工具、执行 `ResourceLease` 检查、在 MCP Result 末尾自动附带 `<studio_state_delta>` 与里程碑提醒）；
  - 实现 **Turn 末校验拦截**：截住 CLI `turn.completed`，先触发 `studio.verify_edits` 与 `loop_guard`，失败时自动通过 `turn/steer` 或同 `session_id` `resume` 补救（最多 2 次）；
  - 严格遵守 **“单步已产生写副作用则禁止跨号重试”** 红线，以及跨轨道 `CanonicalTranscript` Handoff 打包器。

### 2.3 `os-governance`（个人公司治理）
- `LeaseManager`：基于 `resource_leases` 表实现 10s 心跳 / 30s TTL / 崩溃自动回收；冲突返回结构化 `LEASE_CONFLICT`；
- `AttentionQueue`（CEO 收件箱）：汇总 `approval`、`ask_user`、`phase_gate`、`ambiguous_alert`、`merge_conflict`，解决后精准唤醒挂起的对应线程；
- `WorkflowEngine`：迁入 `video-workbench` 活计划滚动 2–6 步、`gates.json` 程序专读与同轮防自批（`current_turn_seq > ready_turn_seq`）、`SopDistiller` 脱敏提纯 + Diff 确认；
- `RoleRoute`：按 `role_id + studio_id` 绑定主执行轨道与自动降级链。

### 2.4 `os-telemetry`（自洽隔离的 CFO 精算核）
- 基于 `dedupe_key`（`response_id` 或 `thread:turn:step`）的零重复写入账本（仅统计 Meridian 本 OS 发起的调用与作业）；
- 迁入 `agy-lens` `pricing.mjs`（内置表 + LiteLLM/OpenRouter 同步 + 长上下文分层计价 + 池自定义折扣倍率）；
- 迁入 `agy-lens` `calibration.mjs` & `quota.mjs` 核心算法：动态重置周期记录、外部用量剔除（`external_used_fraction`）、`Ridge WLS + 解析 LOOCV` 权重校准；
- 聚合查询 API：支持 `company → studio → workspace → deliverable` 四级成本归因与 `Today / 7d / 30d / All` 切片。

### 验收标准
- `cargo test -p os-pool -p os-runtime -p os-governance -p os-telemetry` 全绿：
  - Red→Green 验证：轨道 A 在模拟 429 时无缝切池继续输出，且仅记录成功调用的去重账单；
  - 媒体 `Ambiguous` 绝对停止降级并向 `attention_queue` 插入告警；
  - `ScopedMcpGate` 拦截写校验失败后触发 `turn/steer` 补救，且有写副作用后禁止跨号重跑；
  - `ResourceLease` 冲突拒写并在 holder 过期/释放后自动恢复；
  - LOOCV 周期估值与 `output` / `reasoning` 隔离口径测试通过。

---

## 3. M3 — 双工作室并发接入（`studio-code` + `studio-video-bridge` + `workers/video-node`）

### 3.1 `studio-code`（纯 Rust 实现 `StudioPlugin`）
- 并发线程隔离：为每个写任务自动创建独立 `git worktree` 与分支，结束时生成结构化 Diff、支持单文件还原与合流冲突上报 `attention_queue`；
- 嵌入式伪终端：基于 `portable-pty` 提供多会话终端流；
- 文件监听与搜索：`notify` 增量变更事件 + 快速文本/符号检索；
- 工具面：`code_read` / `code_edit` / `code_write` / `code_shell` / `code_diff` / `code_worktree`。

### 3.2 `studio-video-bridge` + `workers/video-node`（剥离 DSH 的视频工作室）
- 从 `D:\Code\Agent\video-workbench` 迁入纯领域代码至 `workers/video-node/`：
  - 迁入：`src/host/{project,assets,packages,media,export,providers}`、`nodes/{media,composition,generation,voice}`、`drivers/`（8 组内置驱动）；
  - **彻底移除**：所有 38 个 `@deepseek-ai/dsh-*` 与 `@deepseek-ai/cordis` 包、双宿主兼容胶水与 `dsh-core-runtime`；
- 进程隔离与限流：
  - **控制面 Worker**：按需拉起 1 个轻量 Node 24 进程承载画布快照、血缘同步、节点校验与配音/生成编排，媒体通道选路与费用记账回流至 Rust `os-pool` + `os-telemetry`；
  - **Remotion 渲染 Worker 池**：独立 `Semaphore(1..=2)` 限制并发导出 MP4，渲染任务单独排队，绝不阻塞前端 60fps 预览与其它部门并发 Agent；
- 兼容性迁移工具（可选一键导入）：只读扫描 `~/.video-workbench` 既有 `assets/`（161 项动效参考资产）与 `methods/` 做法库并导入 Meridian。

### 验收标准
- `cargo test -p studio-code -p studio-video-bridge` 与 `npm --workspace=workers/video-node run typecheck` 通过；
- 并发集成测试：同时跑通「3 个 Code Worktree 并发改文件（零互相污染）+ 5 个 Video 兄弟节点写租约并行编辑 + 2 个 Remotion 导出排队限流」，全程无死锁、无项目目录脏文件（项目目录零 `.meridian/` 或 `.vw/`）。

---

## 4. M4 — 统一 D65 暗房前端与 CFO 驾驶舱（`apps/web` + `apps/desktop`）

### 4.1 统一交互外壳（`apps/web/src/design/` & `src/shell/`）
- 完整移植 `video-workbench`（`DESIGN.md`）的 D65 暗房/日光双主题 CSS 令牌、6 层 z-index 宪法与等宽时间码/金额规范；
- 布局结构：
  1. **极窄公司导航轨**：切换 `Video Studio` / `Code Studio` / `通道与组织中心` / `CFO 驾驶舱` / `SOP 做法库`；
  2. **左侧线程树**：按项目与工作室分组，支持 `pi` 风格从任意消息节点 **Fork 分叉** 并切换分支视图；
  3. **顶部 CEO 待办条（Attention Queue）**：实时显示全局待拍板的审批、`ask_user`、阶段门禁与异常告警，支持跨工作室一键处理；
  4. **右侧统一指挥流**：用 React 精准还原 `agy-hub` 实战交互——`worked-blocks` 过程折叠、追问排队（Followup Queue）、输入框上方子员工与改动托盘、多图上传与全局灯箱、轨道/通道实时切换与 Handoff；
  5. **顶栏迷你状态胶囊**：实时显示 `当前轨道/端点 · 上下文% · tok/s · 本交付物累计成本`。

### 4.2 核心功能页与工作室舞台
- **通道与组织中心（`pages/pools/`）**：API 粘性池配置与 `/models` 探测、Codex 多号 OAuth 登录/导入/排序/冷却状态、媒体渠道池、岗位默认轨道与自动降级链；
- **CFO 精确驾驶舱（`pages/cfo/`）**：移植 `agy-lens` 纯算法与视觉表达——100 点上下文构成矩阵、流式 `tok/s` 与 TTFT、各订阅池 5h/周 20 点额度条、1:1 周期估值方格柱图、活跃热力图、以及 **单条视频 / 单个 PR 全成本归因账单**（LLM + 子员工 + Prefill + 生图/生视频 + TTS）；
- **动态主舞台**：
  - `studios/video/`：迁入画布、60fps Remotion 导演台、多轨时间线、逐句配音、全局资产库与做法库；
  - `studios/code/`：Worktree 状态与分支管理、Inline Diff 审查与单文件还原、嵌入式 PTY 终端。

### 验收标准
- `npm --workspace=apps/web run build` 与 `cargo check --workspace` 全通过；
- Tauri v2 桌面端实机冒烟：
  1. 用 **API 粘性流量池（轨道 A）** + **Codex OAuth 号池（轨道 B）** 混排并发完成一条带分镜/配音/合成的视频制作与 MP4 导出；
  2. 同时开启 2 路 Code Studio Worktree 任务并完成 Diff 审阅与还原；
  3. CFO 驾驶舱精确对账单条成片全成本、100 点上下文与订阅周期估值（零重复计数）。

---

## 5. Phase 1 不可违背的退出红线（Exit Gates）

1. **零 DSH 宿主残留**：主仓与 `workers/video-node` 不得引入任何 `@deepseek-ai/dsh-*` 或 `@deepseek-ai/cordis` 依赖；
2. **零本地反代**：所有上游请求必须为客户端直连或官方 CLI 隔离直连；
3. **零双口径重复计数**：所有 LLM 调用按 `dedupe_key` 唯一落账，`output_tokens` 与 `reasoning_tokens` 严格分开；
4. **项目目录 100% 纯净**：用户视频与代码目录下绝不写入任何 `.meridian/`、`.vw/` 或临时配置数据库（Code Worktree 置于 OS 数据目录或受控 worktree 根目录）；
5. **媒体防重扣费 & 写后禁跨号重试**：`ambiguous` 状态必须 fail-closed 进 CEO 收件箱；外部 CLI 单步产生写副作用后严禁自动切号整轮重跑。

---

## 6. Phase 2 远期演进索引（M5–M7，暂未排期）

> **说明**：以下为 Phase 1 底座验收并打穿三仓迁移后的远期扩展设计（尚未进入实现阶段），架构细则请查阅对应设计文档。

- **设计基线索引**：
  - [UI 架构规范（`agy-monochrome` · Phase 1 权威版）](design/ui-architecture.md)
  - [统一做法 × 岗位 × 算力三层正交模型（Phase 2 目标设计）](design/playbook-role-model.md)
  - [自主流转 MCN 运营架构（Phase 2 目标设计）](design/autonomous-mcn-os.md)
- **M5 · 单号准无人出片闭环**：接入统一 `Method × Role × Pool` 四级继承解析与视频成品 Auto-QA Rubric，手动给 1 个选题跑通端到端自动生产、CEO 收件箱拍板与单条成本核算。
- **M6 · 单部门多账号产线**：新增 `os-scheduler` 定时/工单总线、`accounts` / `content_calendar` 账号实体与硬预算熔断、以及部门总监定时巡检与 CEO 晨晚报。
- **M7 · 调研提案 + 数据 ROI 飞轮**：按 `StudioPlugin` 协议接入 `studio-research`（提案卡投递收件箱）与 `studio-analytics`（24h/72h 外部表现 × `os-telemetry` 成本合表算 ROI），输出版本化 SOP 修订 Diff 与小样本灰度流程。
