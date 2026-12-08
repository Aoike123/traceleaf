# Meridian — 个人 Super-Agent 公司 OS 系统架构、分层调优与实机验收清单

> 本文档与 [`docs/design/architecture-overview.md`](design/architecture-overview.md) 及 [`docs/specs/`](specs/CONSTITUTION.md) 构成 Meridian 唯一架构真源，覆盖运行决策、14-Crate 单向依赖 DAG、双轨执行与调度模型、3A/3B UI 分层调优边界及桌面端实机冒烟清单。

---

## 0. 已锁定架构决策总表（ADR）

| # | 决策维度 | 已拍板结论 |
| :--- | :--- | :--- |
| ADR-01 | **仓库形态** | 独立净室 Monorepo（**Meridian**），零历史仓库整目录拷贝、零外部 `file:` 路径依赖；源码交付树（`crates/`、`apps/`、`workers/`、`docs/`，不含 `node_modules/`）零 symlink/junction/NTFS reparse point。 |
| ADR-02 | **运行与技术栈** | **Tauri v2 + 14 个模块化 Rust Crate（`tokio` + `rusqlite`）+ 单一套 Vite / React 18 / TS（单一 D65 黑曜石暗房）统一前端**；仅 Video Studio 的 Remotion 导出通过按需单次拉起的 Node 子进程（`workers/video-node/src/remotion-runner.ts`，要求 Node `>= 22.18.0`，见 `workers/video-node/package.json` `engines`；**Node 可执行文件不随安装包捆绑**，运行时供给方式见 §2.1）执行。 |
| ADR-03 | **存储与会话模型** | 全量 `rusqlite` WAL（**13 个幂等迁移** `0001_schema.sql`–`0013_media_dispatch_idempotency.sql`）统一存储会话树、部门与员工（`departments` / `employees`）、N:M 组合矩阵（`combo_hubs` / `method_combo_bindings`）、可扩展工作室、媒体派发租约/幂等账本（`job_dispatch_ledger`）、异步清理任务队列表（`cleanup_jobs`）、单调资源租约代次（`lease_generation`）与调度出站账本、遥测账本、配额周期、计划/租约、全局片库、浏览器会话与流池策略；原生支持 `pi` 风格树形会话分叉（Fork/Tree）；用户代码/视频项目目录保持 100% 纯净（零 `.meridian/` / `.vw/`，且 `data_dir` 与工作区严格互不包含，开启前先以只读连接预检目录重合）。 |
| ADR-04 | **三态执行内核（Track A / B / `Adaptive`）** | **轨道 A（内部专项 Loop）**：纯 Rust 双层 `NativeLoop` + 4 协议直连；**轨道 B（外部泛化 CLI Loop）**：支持 **Codex CLI（`codex app-server` 多账号 OAuth 池）**、**Gemini / Antigravity CLI**、**Minimal Headless DSH CLI**，通过 Rust 内置 `Scoped MCP Gate` + Turn 末自动 `steer` 实现全治理保真；**`ExecutionTrack::Adaptive`**：在协议兼容 `pool_chain` 间动态轮转，借助 `CanonicalTranscript::handoff()` 剥离源协议签名 `native` 块并执行流式脱敏后无损跨轨接力。 |
| ADR-05 | **算力池合规边界** | **坚决不做反代**，100% 官方允许直连模式（轨道 A/`Adaptive` 客户端选路直连；轨道 B 隔离 `HOME` 官方 CLI 直连）；跨平台 `FileCredentialVault` 加密保管密钥 + 流式跨 chunk 脱敏 DFA。 |
| ADR-06 | **高并发与行内人机闸门** | `tokio` 异步调度 + 分端点并发槽位（`Semaphore`）+ 分部门隔离（代码部自动 Git Worktree / 视频部节点级 `ResourceLease` + Remotion `1–2` 路渲染限流）+ `os-scheduler` 账号硬预算熔断 / Auto-QA 门禁 / 部门工单；所有运行时审批、人工问答、`phase_gate`、`merge_conflict`、浏览器接管 `paused_handoff` 与 `ambiguous` 锁死告警 **100% 行内呈现在触发它的员工视窗与对话流中**（后端 `os-governance` 与 `attention_queue` 保持完整降级防护）。 |
| ADR-07 | **五层正交配置与 CFO 精算核** | ① Model-First 协议兼容 `resolve_route`（基于真实 `probe_pool_endpoint` 缓存的 `supported_models`）；② N:M `sop_methods` ↔ `combo_hubs` 晚绑定（`method_combo_bindings`、`exclusive_group`、`auto_substitute`）；③ `Thread > Employee > Method > Global` 逐字段独立作用域级联与 `missing_combo_hub` 安全降级；④ 只读单向支配（`param_priority` + `lock_model` + `clamp_effort` / `EFFORT_LADDER` + 正交 `execution_baseline`）；⑤ `UsagePriority`（`Matrix \| Pinned`）× `os-pool::QuotaGuard`（追踪 5h/周/RPM 冷却并在 `resets_at_ms` 自动恢复）。`os-telemetry` 严格分离 `output_tokens` 与 `reasoning_tokens` 并按 `dedupe_key` 唯一落账。 |
| ADR-08 | **平等三栏 UI 范式与双悬浮浮层** | 单一套 React + D65 黑曜石暗房设计系统（见 [宪法 v3.0.0](specs/CONSTITUTION.md)、[UI 规范](specs/IA_AND_UI_DESIGN.md) 与 [手感规范](specs/FEEL_SPEC.md)），彻底删除平级 8 空间与特权 `ceo` 窗口，收敛为 **左栏固定纵向插件列（`LEFT_PLUGIN_STACK`）+ `WorkspaceViewRegistry` 双向自适应三栏（`leftSlot?` \| `centerStage` \| `rightSlot?`）+ 顶栏双悬浮浮层（`Overview` + `agy-lens`）+ 统一底栏 `Composer` 快切栏**。 |
| ADR-09 | **双工作室并发落地** | Rust OS 底座 + 完整 Video Studio（无限画布 + 导演台时间线 + 跨项目片库 + 做法库）+ Code Studio（Worktree 并发 + Diff 审阅/单文件还原 + PTY 终端）同步落地。 |

---

## 1. 14-Crate 依赖 DAG（编译期单向约束）

```mermaid
flowchart TD
  CORE["os-core<br/>(ID / 错误 / FileCredentialVault / 脱敏 DFA / process 树)"]
  SDK["os-studio-sdk<br/>(StudioPlugin Trait / StudioRegistry / 预编译 Schema / Bounded Lifecycle)"]
  DB["os-db<br/>(rusqlite WAL / 0001..0013 迁移 / DAO / org)"]
  POOL["os-pool<br/>(router + pool_db / 5 策略 / QuotaGuard / ambiguous 闭锁)"]
  TEL["os-telemetry<br/>(context / pricing / LOOCV calibration / CycleDrill / store)"]
  GOV["os-governance<br/>(活计划 / gates / SOP diff / ResourceLease / attention)"]
  SCHED["os-scheduler<br/>(部门工单总线 / 账号硬预算 / Auto-QA / 零Token日报)"]
  RT["os-runtime<br/>(runtime/worker · delegation · NativeLoop · CliOrchestrator · Scoped MCP)"]
  CODE["studio-code<br/>(worktree + plugin + diff + PTY 终端)"]
  VDRV["studio-video-drivers<br/>(8 个内置媒体/配音驱动 + 可扩 try_register)"]
  VCORE["studio-video<br/>(纯 Rust 工作区/资产/音频校验)"]
  VIDEO["studio-video-bridge<br/>(tools + media_gen 驱动接线 + verification + Remotion 渲染池)"]
  OSAPP["os-app<br/>(MeridianApp: catalog / org_service / config_resolver / BrowserDriver)"]
  APP["meridian-desktop<br/>(apps/desktop Tauri v2 69 IPC · 零 CWD 回退 + apps/web React 18 UI)"]

  CORE --> DB
  CORE --> POOL
  DB --> POOL
  CORE --> TEL
  DB --> TEL
  CORE --> GOV
  DB --> GOV
  CORE --> SCHED
  DB --> SCHED
  GOV --> SCHED
  CORE --> RT
  DB --> RT
  GOV --> RT
  POOL --> RT
  SDK --> RT
  TEL --> RT
  CORE --> CODE
  GOV --> CODE
  SDK --> CODE
  CORE --> VDRV
  CORE --> VCORE
  CORE --> VIDEO
  POOL --> VIDEO
  SDK --> VIDEO
  TEL --> VIDEO
  VCORE --> VIDEO
  VDRV --> VIDEO
  CODE --> OSAPP
  CORE --> OSAPP
  DB --> OSAPP
  GOV --> OSAPP
  POOL --> OSAPP
  RT --> OSAPP
  SCHED --> OSAPP
  SDK --> OSAPP
  TEL --> OSAPP
  VIDEO --> OSAPP
  VDRV --> OSAPP
  GOV --> APP
  OSAPP --> APP
  RT --> APP
  SDK --> APP
  VIDEO --> APP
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

### 2.1 Remotion 导出 Worker 的 Node 运行时供给与打包资源边界（Windows / macOS / Linux）

Video Studio 的 Remotion 导出依赖一次性拉起的 `remotion-runner.ts` Node 子进程（每作业一个进程，进程树用完即退）。其运行时供给边界如下（对照 `apps/desktop/src-tauri/src/state.rs::resolve_video_worker_config`、`apps/desktop/src-tauri/tauri.conf.json` `bundle.resources` 与 `crates/studio-video-bridge/src/plugin.rs::ping`）：

1. **Node 可执行文件不随安装包捆绑**：`tauri.conf.json` 的 `bundle.resources` 仅打包 Worker 源码与打包产物（`workers/video-node/package.json`、`workers/video-node/src/`、`workers/video-node/bundle/`），**不包含任何平台 Node 二进制**（`node.exe` / `node`）。三个桌面平台（Windows / macOS / Linux）一致适用此边界。
2. **`node` 解析顺序（三平台一致）**：
   - 环境变量 `MERIDIAN_NODE_BIN`（非空值优先，可为可执行文件名或绝对路径）；
   - 否则回退为字面量 `"node"`，由 OS `PATH` 在启动导出时解析。
   - 因此，在**未安装 Node 且未配置 `MERIDIAN_NODE_BIN` 的干净系统**上，安装后导出的前提不成立：`ping()` 健康探测会以 `node_bin <value>: <error>` 诊断项报告失败，导出作业在拉起子进程阶段失败。这是已知的安装包级缺口（审计编号 R4-L1 P1-06），发版验收必须在每个目标平台完成「干净系统安装 → 配置或预装 Node → 真实导出」冒烟（见 §5.2 第 3 条）。
3. **Worker 入口解析顺序**：环境变量 `MERIDIAN_VIDEO_WORKER_ENTRY`（非空值优先）→ 安装包捆绑资源 `resource_dir/workers/video-node/src/remotion-runner.ts`（存在即用）→ 开发环境 `apps/desktop/src-tauri/../../../workers/video-node/src/remotion-runner.ts`（存在即用）→ 兜底相对路径 `workers/video-node/src/remotion-runner.ts`。历史配置中的 `index.ts` 入口自动解析为同目录 `remotion-runner.ts`。
4. **Node 版本要求**：`workers/video-node/package.json` 声明 `engines.node: ">= 22.18.0"`；宿主供给的 `node` 必须满足该版本下限，否则导出运行时行为不受支持。文档与验收清单**不假设任何具体安装路径**（不预设 Node 安装器、不预设 `node` 的绝对路径），仅约束上述解析顺序与版本下限。
5. **其余相关环境变量**：`MERIDIAN_RENDER_CONCURRENCY`（渲染并发上限，缺省 `1`，`RenderGate` 钳制为 `1..=2`）；`MERIDIAN_DATA_DIR`（宿主数据目录，与 Node 供给无关，见 §5.2 第 1 条）。
6. **发布依赖解析缺口**：`workers/video-node/bundle/build.mjs` 的 `--with-runtime` 构建步骤以 `npm install --no-package-lock` 按 `package.json` 版本区间重新解析 `node_modules`，未固定锁文件——发布产物的传递依赖可能与开发锁文件不一致（R4-L1 P1-06 同项）。修复该缺口属于 `workers/**` 边界，本仓库文档仅如实记录现状。

---

## 3. 高并发三层调度架构（代码部 × 视频部并行）

```mermaid
flowchart LR
  ORG["部门 → 员工 (Bot) 动态三栏视窗 + 行内 Attention Queue (审批/门禁/问答/ambiguous)"]

  subgraph SCHED["Rust tokio 全局并发调度器"]
    Q_CODE["代码部 并发任务 (3-8 路)<br/>自动独立 Git Worktree · 完毕汇总 Diff 审阅"]
    Q_VID["视频部 并发任务 (5-15 路)<br/>纯作品目录 + 节点级 ResourceLease 放行兄弟并发"]
    Q_REN["Remotion 渲染限流池<br/>Semaphore(1..=2) 物理隔离 · 不拖垮 Agent I/O"]
  end

  subgraph POOL_SEM["os-pool 分端点并发信号量 + QuotaGuard (多号池 = 并发放大器)"]
    S_CODEX["Codex 多号 OAuth 池 (app-server 长连接)"]
    S_API["三方 API 粘性池 (保 Prompt Cache + 429 自动分流)"]
    S_MEDIA["媒体与配音渠道池 (studio-video-drivers · ambiguous 立即熔断)"]
  end

  ORG --> Q_CODE & Q_VID
  Q_VID -->|"vw_export 独立排队"| Q_REN
  Q_CODE --> S_CODEX & S_API
  Q_VID --> S_API & S_CODEX & S_MEDIA
  Q_CODE & Q_VID -.->|"行内卡点"| ORG
```

---

## 4. UI 分层调优指南（3A 静态视觉层 vs 3B 物理动效层）

后续任何界面调优或缺陷修复必须严格保持 **3A 视觉/密度层** 与 **3B 物理动效/交互层** 的边界分离，且严禁在未履行 `CONSTITUTION.md` §4.3 修订程序前改动 `docs/specs/FEEL_SPEC.md` 中的冻结硬参数：

| 层次 | 负责域与文件边界 | 调优准绳与禁区 |
| :--- | :--- | :--- |
| **3A · 静态视觉、令牌与结构密度层** | `apps/web/src/design/{tokens,base,shell,stages,studios,telemetry,video-canvas,video-director,video-editors}.css`、`stages/**`、`shell/**`、`studios/**`（DOM 结构、按钮层级、空/错/载态、上下文菜单、文案、ARIA 标签） | 1. 全站色值唯一真源为 `tokens.css`（仅 `telemetry.css` 允许 `--t-agent` `#4c8df6`）；报错前景使用 `--crit-soft`（`#F27D75` >= 4.5:1），非遥测开关用 `.dk-switch-track`（`--accent` `#E59A38`）。<br>2. 严格遵守 4 级按钮（`.btn-cta-final[.is-compact]` / `.btn-ink` / `.btn-inst` / `.btn-ghost` & `.btn-danger`）、`.dk-input`、`DarkroomSelect`、无框中盒、无 `border-left: 2\|3\|4px` 竖条、无全大写眉标、交互靶区 `>= 24×24px`。<br>3. 静态 DOM 与数值逻辑：`worked-blocks` 折叠结构、`.cy-stage` 双层 grid 叠放、`100-dot` / `20-dot` 非零保底与 `< 99.95%` 防假 `100%`、3 态 `safeGuide`（`关 \| 16:9 \| 9:16`）、`8+16` / `16+32` 无页码分页。<br>4. **严禁**在此层引入手势 rAF 循环、缓动曲线或布局过渡属性。 |
| **3B · 物理动效、GPU 合成与交互手感层** | `stages.css` / `telemetry.css` / `shell.css` / `video-*.css` 中的动效规则，及 `InfiniteCanvas.tsx`、`useCanvasGestures.ts`、`MultiTrackTimeline.tsx`、`QuotaPane.tsx`、`ShellNavigationContext.tsx`、`VideoStudioStage.tsx`、`FloatingEditor.tsx` | 1. **只允许 GPU 合成属性过渡**（`transform` / `opacity` / `color` / `border-color` / `background-color`）；禁止 `all`、`width`、`height`、`left`、`top`、`grid-template-*` 过渡（例如 `.browser-live-cursor` 与 `.switch-track::after` 必须使用 `translate3d` / `translateX`）。<br>2. **物理曲线与可打断性**：空间/暗房严格采用 `cubic-bezier(0.16, 1, 0.3, 1)`（`130/150/220ms`）与 `240ms` `::details-content`；遥测采用 `cubic-bezier(0.22, 1, 0.36, 1)`（`150ms` / `220–280ms`）；画布 `fitToScreen()` 必须在 `pointerdown`/`wheel` 时瞬时打断并归还控制权。<br>3. **画布/时间线/壳层手感**：`rAF` 合帧缩放/平移/标尺拖洗、`>= 3px` 框选、`44px` 边缘漫游（`14px/frame`）、`6/vp.k` 边+中线吸附（`Alt` 屏蔽）、时间线 `150px` 拖拽底限、`.cy-drill` `--ox` `scaleX(0.18)->scaleX(1)` 零高度跳动（`<= 1px`）+ `Esc` 归还焦点、`Shift+\` 记忆双侧栏开关、5 级 `Esc` 退栈及 `@media (prefers-reduced-motion: reduce)` 降级。<br>4. **严禁**在此层私自更改色值、字号、静态间距或放宽 `FEEL_SPEC.md` 数值阈值。 |

---

## 5. 自动化门禁与实机桌面端 E2E 冒烟边界清单

### 5.1 自动化门禁边界（CI / CLI 可全自动复现）

| 门禁层 | 执行命令 | 覆盖范围（已自动化） | 明确未覆盖（需实机冒烟） |
| :--- | :--- | :--- | :--- |
| **Rust 后端静态与单测** | `$env:PATH = "C:\Users\LAPTOP\.cargo\bin;$env:PATH"; cargo fmt --all -- --check; cargo machete; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace` | 14 个 Crate 编译期格式/零警告/零未使用依赖、DAG 单向性、`FileCredentialVault`、`os_core::path_guard`、`data_dir` 互不包含、69 IPC 与伪故障注入、`ExecutionTrack::Adaptive` / `QuotaGuard` / `CanonicalTranscript::handoff()`、`studio-video-drivers`、`0005` 组织迁移、mock `BrowserDriver` 与 one-shot runner 契约测试 | 真实宿主机外部 `codex` / `dsh` / `gemini` CLI 长连接响应与真实 Chrome/Edge 渲染页面 |
| **前端静态与 TS/Worker 门禁** | `npm --workspace=apps/web run check:ui-feel; npm run verify:ts` | 零 `tokens.css` 外硬编码 Hex、零布局过渡、零外部 `invokeKernel`/`__TAURI_INTERNALS__`、零原生 `<select>`/`<dialog>`、零 `.vw-topbar`、TS 类型检查、Bridge 69 命令契约单测、5 层轨道解析与 Reducer 单测及 Vite 构建 | WebView2 真实原生渲染管线与 `asset://` 协议本地媒体解码 |
| **Playwright + Axe-Core E2E** | `npm run test:e2e:tauri`（真实 WebView2 + CDP Tauri 内核 E2E） | `1440×900` 与 `1280×800` 下 `code` / `video` 三栏动态视窗、左栏纵向插件覆盖层与顶栏 `Overview`/`agy-lens` 悬浮胶囊 WCAG 2.2 AA（`axe-core`）、`>= 24×24px` 命中区、`Tab`/焦点陷阱、`DarkroomSelect` 键盘、`Shift+\`、5 级 `Esc`、`.cy-drill` 高度变化 `<= 1px`、IME `isComposing` 与零横向溢出（**统一执行于真实编译的 Tauri 内核，替代 Vite preview E2E**） | Windows Media Foundation/Remotion 真实 MP4 编码导出与多路子进程抢占 |

### 5.2 实机 Tauri 桌面端手工冒烟清单（发版前必跑）

1. **冷启动与宿主数据目录隔离**：
   - 运行 `cargo tauri dev`（或构建产物启动）；核对 `MERIDIAN_DATA_DIR` / `%LOCALAPPDATA%\Meridian` 下生成 `meridian.db` 与 `vault/`，且用户项目根目录零 `.meridian/`、`.vw/`、`.meridian-data/`。
   - 尝试注册 `data_dir` 本身或其父目录为工作区，确认被前端提示拒绝（互不包含拦截生效）。
2. **跨重启加密凭据与真实链路**：
   - 在 `引擎与模型` 添加并编辑带密钥的服务节点、触发 `测速` 或真实对话请求；重启桌面端确认密钥从 `FileCredentialVault` 正常恢复且界面无明文泄露。
   - 跑通 1 条 Track A 直连、Track B（Codex/DSH）或 `Adaptive` 多池轮转对话：验证 `worked-blocks` 实时流、`Composer` 运行中排队（「本轮完成后自动发出」）及顶栏悬浮 `agy-lens` 微胶囊展开的 `实时` / `概览` / `额度` / `历史与清理` 账本更新（`output_tokens` 与 `reasoning_tokens` 分列）。
3. **Video Studio 实机导演台、`studio-video-drivers` 与 Remotion MP4 导出**：
   - 打开一个包含音视频/字幕的本地视频项目，验证 `convertFileSrc` / `asset_protocol_scope` 下本地素材预览正常播放与 3 态 `safeGuide`（`关 | 16:9 | 9:16`）切换；测试联动右栏的 `VoiceStudioEditor` 逐句配音合成（`vw_synthesize_voice`）与生图/生视频触发（`vw_generate_image` / `vw_generate_video`）。
   - 触发「导出成片」与连续 2 路导出排队（验证 `RenderGate(1..=2)` 与 `cancel_queued_render`），确认 `workers/video-node/src/remotion-runner.ts` 产出的 MP4 原子落盘至工作区输出路径且子进程用完即退（任务管理器无残留 Node 守护进程）。
   - **Node 供给与安装包验证（Windows / macOS / Linux 各自执行，对照 §2.1）**：安装包不捆绑 Node 二进制，须确认目标机器可经 `MERIDIAN_NODE_BIN`（绝对路径或可执行名）或 `PATH` 解析到满足 `engines.node >= 22.18.0` 的 `node`；在未安装 Node 且未设置 `MERIDIAN_NODE_BIN` 的干净系统上，导出必须失败并给出 `ping()` 诊断（`node_bin <value>: <error>`），不产生静默假成功。
4. **流内浏览器与 Code Worktree 真实隔离**：
   - 若本机已安装 Edge/Chrome（或配置 `MERIDIAN_BROWSER_BIN`），在对话内触发 `browser_navigate` / `browser_capture_to_thread` 验证真实截图回传；在 Code Studio 创建 Worktree 会话执行命令与单文件 Diff 还原，确认主工作区未被污染。

---

## 6. 规范与契约索引

> 详细红线、UI/手感规范与 69 条 IPC 接口定义见 `docs/specs/` 冻结规范族：

- [Meridian 项目宪法（v3.0.0）](specs/CONSTITUTION.md)（同步镜像：[`.specify/memory/constitution.md`](../.specify/memory/constitution.md)）
- [统一信息架构与 D65 暗房视觉规范（IA_AND_UI_DESIGN）](specs/IA_AND_UI_DESIGN.md)
- [三路手感与物理交互参数冻结规范（FEEL_SPEC）](specs/FEEL_SPEC.md)
- [净室前后端通信契约（IPC_CONTRACT · 69 IPC + 4 事件 + 13 迁移）](specs/IPC_CONTRACT.md)
- [全仓 14-Crate / 前端模块拓扑与次级文件边界台账](design/architecture-overview.md)
- [归档设计参考（非现行实现）](reference/deferred-video-domain-models.md) 与 [Tauri 内核 E2E 真实种子参考](reference/tauri-e2e-seed-reference.md)
