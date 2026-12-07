# Meridian 项目宪法（Constitution）

> 状态：FROZEN（Phase 0 宪法修订 · Constitutional Lock v1.2.1）
> 适用范围：Meridian 全仓（`crates/os-*` 内核层 + `crates/os-app` 组合根 + `crates/studio-*` 工作室 + `apps/desktop` Tauri 壳层 + `apps/web` 前端 + `workers/video-node` + 测试与门禁脚本）
> 规范镜像：本文与 [`.specify/memory/constitution.md`](../../.specify/memory/constitution.md) 为同一宪法的双路径同步文本，二者红线与治理条款必须保持 100% 一致；与历史草案或局部设计文档冲突时，以本宪法及 `docs/specs/` 冻结规范为准。

---

## 1. 不可妥协的架构红线（禁止补丁式软链）

### 1.1 纯原生净室融合，零历史目录搬运与跨栈胶水（Red Line 1）

1. **禁止整目录拷贝与软链联接**：严禁从 `video-workbench`、`agy-hub`、`agy-lens` 整目录拷贝源码或建立跨模块、跨仓库软链、目录联接（symlink / junction / NTFS reparse point）或指向外部仓库的 `file:` 本地路径依赖；该禁令覆盖 `crates/`、`apps/`、`workers/` 与 `docs/` 全仓范围（含 `workers/video-node` 与 `apps/desktop`）。
2. **禁止历史胶水与 `@deepseek-ai/*` 依赖**：严禁在全仓（含 `package.json`、`Cargo.toml`、锁文件与运行时代码）出现 `/vw-api/*` HTTP shim、DSH Cordis 宿主胶水（`@deepseek-ai/dsh-*`、`@deepseek-ai/cordis`、`dsh-core-runtime`、`dsh-shell`、`cordis.patch.yml`、`adapter/dsh.ts`）或任何 `@deepseek-ai/*` 包依赖及跨栈粘合层。
   - Track B（`crates/os-runtime`）对外部 `dsh` CLI 的支持必须严格保持为「隔离环境变量下的子进程标准输入输出协议适配器」（`CliBackend::Dsh`），严禁引入任何 `@deepseek-ai/*` npm 包或 Cordis 运行时。
3. **Remotion 隔离与零本地反代**：
   - `apps/web` 严禁依赖或导入 `remotion` / `@remotion/*` 客户端包；Remotion 打包与成片合成渲染必须严格隔离于按需单次拉起的 `workers/video-node/src/remotion-runner.ts` 子进程，仅通过 stdio NDJSON（`RENDER_PROTOCOL_VERSION = 1`）通信，用完即退，严禁开启常驻本地控制端口或 HTTP shim。
   - 严禁运行任何本地反向代理；Track A 必须使用进程内直连官方协议，Track B 必须使用隔离 `HOME` / 隔离密钥的官方 CLI 直连。

### 1.2 契约先行、数据单源与跨 Crate 单向依赖（Red Line 4）

1. **`docs/specs/IPC_CONTRACT.md` 为前后端通信唯一准绳（53 命令 + 4 事件 + 4 迁移三方同构）**：
   - 所有前后端能力必须严格通过 `docs/specs/IPC_CONTRACT.md` 声明的 Rust DTO、全部 **53 条**已注册 Tauri Commands（33 条核心命令含 `list_pool_strategies`/`set_pool_strategy` + 20 条 Phase 2 命令）、**4 个** `os://*` 事件通道（`os://attention-updated`、`os://telemetry-updated`、`os://runtime-event`、`os://runtime-lagged`）及 **4 个** SQLite 迁移（`0001`–`0004`）与 `apps/web/src/lib/bridge/` 通信。
   - 严禁在 `apps/web/src/lib/bridge/` 之外的任何组件、舞台或动作模块（含 `lib/thread-actions.ts` 与 `studios/*/ports/*`）中访问 `window.__TAURI_INTERNALS__` 或直接调用 `invokeKernel`；`fork_thread`、`studio_call_tool` 与 `convertFileSrc` 必须严格收口为 `lib/bridge/` 具名封装，严禁注册未载入 `IPC_CONTRACT.md` 的暗门命令或带外 HTTP/WebSocket 通道。
   - `docs/specs/IPC_CONTRACT.md`、`apps/desktop/src-tauri/src/{lib.rs,commands.rs}`（及 `crates/os-app/src/dto.rs`）与 `apps/web/src/lib/bridge/` 三方必须保持 100% 签名、参数、返回结构（含 `browser_capture_to_thread -> BrowserCaptureResult`）与 SQLite 迁移编号对齐。
2. **Web 无内核预览模式同构隔离**：
   - Web 无内核预览模式必须共用 `apps/web/src/lib/bridge/` 下的同构内存存储适配器；严禁在 UI 组件内部硬编码假业务数据、空壳「发现市场」或伪造成功回执；运行时目录（`apps/web/src/{app,shell,stages,studios}`）严禁直接导入 `preview-data` 或 `workspace-fixtures`。
3. **跨 Crate 依赖严格单向（`crates/os-*` 禁止反向依赖 `studio-*`）**：
   - **OS 内核层**（`crates/os-core`、`crates/os-db`、`crates/os-pool`、`crates/os-telemetry`、`crates/os-governance`、`crates/os-scheduler`、`crates/os-studio-sdk`、`crates/os-runtime`）必须严格保持单向依赖 DAG，**严禁**在 `[dependencies]` 或 `[dev-dependencies]` 中反向依赖任何 `crates/studio-*` crate（`studio-code`、`studio-video`、`studio-video-drivers`、`studio-video-bridge`）。跨工作室编排与工具调用必须且仅能通过 `crates/os-studio-sdk` 定义的 Trait（`StudioPlugin` / `StudioRegistry`）单向解耦。
   - **应用组合根边界**：`crates/os-app`（`MeridianApp`）仅作为宿主无关的应用服务门面与组合根（位于 `os-*` 内核层与 `studio-*` 插件层之上、`apps/desktop/src-tauri` 之下）；任何 OS 内核层 crate 严禁反向依赖 `os-app` 或 `studio-*`。
   - **既有合规债务锁定**：当前 `crates/os-runtime/Cargo.toml` 存在的 `[dev-dependencies] studio-code`（用于 `tests/cli_sessions.rs` 与 `tests/native_turns.rs`）属待清零的历史逆向测试依赖，严禁新增任何 `crates/os-*` → `studio-*` 依赖，并须在后续测试清理中替换为 `os-runtime` 内置 mock `StudioPlugin`。

### 1.3 用户工作区 100% 纯净，零隐藏目录（Red Line 3）

1. **严禁污染用户工作区**：严禁向任何用户代码仓库或视频项目工作区写入 `.meridian/`、`.vw/` 或任何隐藏状态目录、临时配置数据库、回收站账本、Git Worktree 副本、CLI 隔离 `HOME` 或渲染暂存目录。
2. **宿主机受控目录隔离与路径守卫**：
   - 所有应用数据库（`meridian.db`）、凭据保险箱（`CredentialVault`）、CLI 隔离目录（`cli-homes/`）、Code Git Worktree（`worktrees/`）、`ManagedTrashStore` 回收站账本、全局片库存储与 Remotion 渲染暂存区（`render-staging` / `MERIDIAN_RENDER_SCRATCH` / `os.tmpdir()`）必须严格落盘于宿主机受控 `data_dir` 或系统临时目录。
   - `os_core::path_guard`、`studio_code::path_guard`、`studio_video::path_guard` / `ManagedTrashStore` 与 `workers/video-node/src/path-guard.ts` 必须对工作区路径强制拦截 `.meridian` / `.vw` 路径段、`..` 穿越、UNC 路径、NUL 字节与符号链接/联接越界；`data_dir` 与所有已注册工作区根目录必须保持**严格互不包含**（`apps/desktop/src-tauri/src/state.rs` 与 `crates/os-app/src/{lib.rs,catalog_service.rs}` 强制校验，严禁在缺失 `app_data_dir` 时静默回退到 `.meridian-data` CWD 目录）。

### 1.4 作用域铁律（六个边界互不越界）

1. **项目是容器，不是页签**：工作区目录是一部作品/一个仓库的物理真源。
2. **画布 vs 导演台分治**：画布管空间关系（Figma 舒展密度），导演台管时间线与成片（Resolve 紧凑密度），二者共享工作区与撤销栈，不共享选择语义与「组」模型。
3. **片库 vs 已入库分治**：一级「片库」管理跨项目全局资产（模板、`voice.timbre` 音色、通用媒体、回收站、用到项目）；项目左栏「已入库」仅做只读试听与拖拽复用。
4. **做法库 vs 分工策略 vs 执行护栏分治**：做法库管「怎么做（步骤链/版本/门禁/旧 Skill 清洗）」；分工策略管「谁来做（角色路由草稿 → 显式应用）」；执行护栏管「安全边界（即时全局生效）」；引擎中心管「资源/凭据/密钥/测速」。
5. **浏览器协作归属对话流**：浏览器会话严格绑定单次运行（`run_id / thread_id`），以内嵌吸顶视口形态出现在对话流中，严禁设立独立顶层浏览器页。
6. **清理归位历史第 4 子视图**：清理操作面向同一批会话记录，严格收口在右栏 `历史` 的第 4 分段（`按总量 | 按会话 | 会话列表 | 清理`），严禁设立独立顶层清理页。

---

## 2. 不可妥协的视觉宪章（单一 D65 暗房系统）

1. **单一极性与零散值 Hex 清零**：全站仅保留 D65 黑曜石暗房单一深色极性，严禁 `light-dark()`、浅色模式切换（含 `[data-theme="light"]` / `[data-color-scheme="light"]`）或高对比刺眼白块主按钮。除 `apps/web/src/design/tokens.css`（及遥测 `#4c8df6` 白名单 `telemetry.css`、`quota-fixtures.ts`）外，全站 `.css` / `.tsx` / `.ts` UI 代码硬编码十六进制色值必须归零；所有旧式浅色、`34px`/`232px`/`#ededef` 等冲突规范文档已于 Phase 0 清理替代，统一以本宪法及 `docs/specs/IA_AND_UI_DESIGN.md`、`docs/specs/FEEL_SPEC.md` 为唯一准绳。
2. **六层中性表面阶梯**（`apps/web/src/design/tokens.css` 与 `video-darkroom.css` 共用唯一真源；其中 `--surface-stage` 在 CSS 根令牌中对应 `--surface: #0b0c0e`，并由 `--vw-stage` 别名复用）：
   - `--surface-monitor: #0A0B0E`（监视器外框、纯黑播放区 `--monitor-pure: #000000`）
   - `--surface-stage: #0B0C0E`（对应 `--surface`，底层舞台、画布点阵底、时间线轨道底）
   - `--surface-panel: #121417`（单一 40px 顶栏、左右侧栏底）
   - `--surface-strip: #16191F`（26px 光学配光条、托盘底、凹陷控件）
   - `--surface-card: #181B20`（卡片、节点、输入区，微渐变 `--surface-card-top: #1E2229` / `--surface-card-bot: #171A20`）
   - `--surface-raise: #20242B`（悬停、抬升浮层，走带控制 `--transport-bg: #22262E`）
3. **单一主焦点信号色 + 无障碍对比度 + 量化数据保护区**：
   - 全站交互主焦点统一为 **钨丝琥珀 `#E59A38`**（高亮 `#F5C378`，`.dk-switch-track` 开关滑块 `--switch-knob: #FFFFFF`）；音轨/已就绪为 **胶片青 `#38A39D`**；播放头/吸附线/错误为 **信号朱红 `#E0483E`**，暗房报错前景文字统一使用 **`--crit-soft: #F27D75`**（满足 WCAG AA `>= 4.5:1`），所有交互图标按钮命中面积 **`>= 24×24px`**。
   - 严禁在非遥测图表区（含设置开关 `.dk-switch-track`）混用旧式 Google 蓝（`#4c8df6`）；`--c-*` / `--t-*` / `--q-*` 数据色仅允许用于右栏遥测点阵、热力图与池标识。
4. **视觉噪声十条禁令**：
   - 禁止 `transition` 使用 `all`、`width`、`height`、`grid-template-columns`、`grid-template-rows`；
   - 禁止圆角卡片内的单边彩色竖条（`border-left: 2px|3px|4px solid` 或 `inset 2px 0 0`）；
   - 禁止盒中盒（单模块可见边框最多 1 层，优先用留白与 `1px solid var(--line)` 分隔）；
   - 禁止全大写宽字距眉标、霓虹外发光、重投影、大面积磨砂玻璃模糊块；
   - 禁止原生 `<dialog>`、原生 `<select>`（白名单标准单行设置除外）与命令式弹窗；
   - 禁止在 UI 界面使用装饰性 emoji 或 `⏸ / ✓` 字符代替线性 SVG 图标；
   - 禁止把 Google 蓝/琥珀双套 Token、双顶栏（视频内再套 `.vw-topbar` 顶栏）、双左栏（>48px 主导航与视频抽屉并排挤死舞台）带入运行时。

---

## 3. 创作者白话与工程隔离底线

1. **创作者白话纪律**：用户可见界面严禁出现内部工具名（`vw_*`、`mcp__*`）、字段名（`role_id`、`productKind`、`active_leaf_id`）、原始 JSON、系统绝对路径、感叹号或客套语。
2. **`docs/specs/FEEL_SPEC.md` 物理参数冻结锁定（Red Line 2）**：
   - 未经第 4 节规定的**正式规范变更流程**，**严禁修改** `docs/specs/FEEL_SPEC.md` 中的任何交互手感与物理动效硬参数（含 `cubic-bezier(0.16, 1, 0.3, 1)` / `cubic-bezier(0.22, 1, 0.36, 1)`、`130ms / 150ms / 220ms / 240ms / 220–280ms`、布局过渡禁令、`scrollbar-gutter: stable`、`40px` 顶栏 / `26px` 配光条、`48px` 视频左轨、`>= 65%` 主舞台占比、`40px` 贴边侧轨、`Shift+\` 与 `Esc` 退栈顺序、无限画布 `24px/120px` 点阵 / `>= 3px` 拖拽 / `44px` 边缘漫游 / `14px/frame` / `6/cam.k` 吸附 / `20px` 批注钉 / `320×240` 非模态浮窗、导演台 `clamp(164px, 28vh, 260px)` / `150px` 底限 / `44px` 轨道头 / `12px` 标尺前导、流内浏览器 `min(42vh, 360px)` / 底部托盘 `220px/180px` / Composer `44px–168px`、遥测 `100-dot (20×5)` / `20-dot` / `10×3 cy-drill` 原地展开零跳动 / `8+16` 与 `16+32` 无页码渐进分页）。
   - 所有冻结组件的 DOM 层次、间距基准、动效曲线与微交互阈值受 `docs/specs/FEEL_SPEC.md` 保护，静态检查 `npm --workspace=apps/web run check:ui-feel`、结构卫生测试 `apps/web/tests/workbench-structure.test.ts` 与 Playwright 护栏 `npm --workspace=apps/web run test:feel` 必须 100% 通过。
3. **运行时账本与防重熔断底线**：
   - 所有 LLM 遥测必须严格分列 `output_tokens` 与 `reasoning_tokens`，并按 `dedupe_key` 在数据库层唯一去重落账。
   - 单步产生写副作用或计费提交后严禁跨账号/跨端点自动重试；媒体生成返回 `ambiguous` 必须 fail-closed 停止自动降级并进入 CEO 收件箱人工确认，UI 禁止提供自动重试或换池按钮。
4. **Git 授权底线**：未经用户明确授权，严禁执行 `git commit`、`git push` 或 `git tag`。

---

## 4. 宪法治理、变更流程与合规门禁（Governance & Enforcement）

### 4.1 最高效力与规划约束

- 本宪法（`docs/specs/CONSTITUTION.md` 与 `.specify/memory/constitution.md`）具有最高治理效力，优先于任何局部设计草案、旧仓库迁移惯例或代码便捷实现。
- 任何后续规格编写（`/speckit-specify`）、技术规划（`/speckit-plan`）、任务拆解（`/speckit-tasks`）、一致性审查（`/speckit-analyze`）及代码评审，必须逐条核验 4 条核心红线与第 2–3 节冻结约束。

### 4.2 正式规范变更流程（Amendment Procedure）

任何拟修订本宪法、`docs/specs/FEEL_SPEC.md` 硬参数、`docs/specs/IPC_CONTRACT.md` 冻结契约或 `docs/specs/IA_AND_UI_DESIGN.md` 空间架构的变更，必须严格履行以下 4 步：

1. **书面变更提案**：明确列出目标条款、修改前/后对照、技术/体验依据与兼容性影响范围；禁止在功能开发 PR 中顺带暗改规范硬参数。
2. **授权审批**：取得项目负责人/用户明确书面批准后，方可修改对应冻结规范文件。
3. **双文本与门禁同步**：同步修订 `docs/specs/CONSTITUTION.md` 与 `.specify/memory/constitution.md`，保持二者红线 100% 一致，并同步更新对应的静态检查、Rust/TS 单测或 Playwright 护栏。
4. **语义化版本号递增**：
   - `MAJOR`：移除、弱化或破坏性重定义任何冻结红线或核心原则；
   - `MINOR`：新增红线/治理章节，或实质性收紧可验证执行边界；
   - `PATCH`：无语义变化的措辞澄清、排版修正或文件路径同步。

### 4.3 红线自动化门禁矩阵与已知缺口清单

| 红线 | 当前自动化门禁 | 当前人工/待补门禁缺口 |
| :--- | :--- | :--- |
| **Red Line 1**（净室融合 / 零软链 / 零 shim / 零 `@deepseek-ai/*`） | `apps/web`: `check:ui-feel` + `workbench-structure.test.ts`；`workers/video-node`: `worker.test.ts`（`Exit Gate #1`） | `workers/video-node` 尚缺 symlink 与 `/vw-api/` 检查；`crates/*` 与 `apps/desktop/*` 尚缺跨仓软链与禁词 CI 扫描 |
| **Red Line 2**（`FEEL_SPEC.md` 不可私改 + D65 暗房 + 零散值 Hex） | `npm --workspace=apps/web run check:ui-feel`、`workbench-structure.test.ts`、`npm --workspace=apps/web run test:feel`；Phase 0 已对齐四方基线并清理冲突旧文档 | Phase 3A-FE/3B-FE/4 推进：`tokens.css` 外硬编码 Hex 归零并写入 `check-ui-feel` 门禁、GPU `transform` 合成、5 级 `Esc`/`Shift+\`、`cy-drill` 零跳动与 Playwright WCAG 2.2 AA 断言 |
| **Red Line 3**（工作区零 `.meridian/` / `.vw/` + 互不包含） | `os-core::path_guard`、`studio-code` worktree/path_guard 测试、`studio-video` trash/path_guard 测试、`studio-video-bridge` `zero_node`/`one_shot` 测试、`workers/video-node` `remotion-runner.test.ts` / `worker.test.ts` | Phase 2A 推进：彻底移除 `apps/desktop/src-tauri/src/state.rs` 的 `.meridian-data` CWD 回退，并在 `crates/os-app` 强制执行 `data_dir` 与已注册工作区互不包含校验 |
| **Red Line 4**（`IPC_CONTRACT.md` 53 命令同构 + 单向 Crate DAG） | Phase 0 已完成 `IPC_CONTRACT.md` 全量 53 命令 / 4 事件 / 4 迁移对齐；`apps/desktop`：`cargo test` (`ipc_tests`)；`apps/web`：`bridge-ipc.test.ts`、`workbench-structure.test.ts` | Phase 2A/2B 推进：移除 `crates/os-runtime` `[dev-dependencies] studio-code` 并补 Cargo DAG / 软链 CI 扫描；补全 `UpsertPoolEndpointRequest.secret` 前端透传、`fork_thread` / `studio_call_tool` / `convertFileSrc` 收口进 `lib/bridge/` 并禁止外部访问 `invokeKernel` / `__TAURI_INTERNALS__` |

**Version**: 1.2.1 | **Ratified**: 2026-12-07 | **Last Amended**: 2026-12-07
