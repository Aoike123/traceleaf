# Meridian 项目宪法（Constitution）

> 状态：AMENDED（Phase 0 架构锁定修正 · Module & Test Cohesive Sizing 修正案 · Strict Tauri-Kernel-Only 运行时与测试修正案 · Constitutional Lock v3.0.0）
> 适用范围：Meridian 全仓（`crates/os-*` 内核层 + `crates/os-app` 组合根 + `crates/studio-*` 工作室 + `apps/desktop` Tauri 壳层 + `apps/web` 前端 + `workers/video-node` + 测试与门禁脚本）
> 规范镜像：本文与 [`.specify/memory/constitution.md`](../../.specify/memory/constitution.md) 为同一宪法的双路径同步文本，二者红线与治理条款必须保持 100% 一致；与历史草案或局部设计文档冲突时，以本宪法及 `docs/specs/` 规范为准。

---

## 1. 不可妥协的架构红线（禁止补丁式软链）

### 1.1 纯原生净室融合，零历史目录搬运与跨栈胶水（Red Line 1）

1. **禁止整目录拷贝与软链联接**：严禁从 `video-workbench`、`agy-hub`、`agy-lens` 整目录拷贝源码或建立跨模块、跨仓库软链、目录联接（symlink / junction / NTFS reparse point）或指向外部仓库的 `file:` 本地路径依赖；该禁令覆盖 `crates/`、`apps/`、`workers/` 与 `docs/` 全仓源码交付树（含 `workers/video-node` 与 `apps/desktop` 源码及静态资源目录，不含 npm 本地安装生成的 `node_modules/` 依赖目录）。
2. **禁止历史胶水与 `@deepseek-ai/*` 依赖**：严禁在全仓（含 `package.json`、`Cargo.toml`、锁文件与运行时代码）出现 `/vw-api/*` HTTP shim、DSH Cordis 宿主胶水（`@deepseek-ai/dsh-*`、`@deepseek-ai/cordis`、`dsh-core-runtime`、`dsh-shell`、`cordis.patch.yml`、`adapter/dsh.ts`）或任何 `@deepseek-ai/*` 包依赖及跨栈粘合层。
   - Track B（`crates/os-runtime`）对外部 `dsh` CLI 的支持必须严格保持为「隔离环境变量下的子进程标准输入输出协议适配器」（`CliBackend::Dsh`），严禁引入任何 `@deepseek-ai/*` npm 包或 Cordis 运行时。
3. **Remotion 隔离与零本地反代**：
   - `apps/web` 严禁依赖或导入 `remotion` / `@remotion/*` 客户端包；Remotion 打包与成片合成渲染必须严格隔离于按需单次拉起的 `workers/video-node/src/remotion-runner.ts` 子进程，仅通过 stdio NDJSON（`RENDER_PROTOCOL_VERSION = 1`）通信，用完即退，严禁开启常驻本地控制端口或 HTTP shim。
   - 严禁运行任何本地反向代理；Track A / `Adaptive` 进程内直连必须走官方协议，Track B 必须使用隔离 `HOME` / 隔离密钥的官方 CLI 直连。

### 1.2 契约先行、数据单源与跨 Crate 单向依赖（Red Line 4）

1. **`docs/specs/IPC_CONTRACT.md` 为前后端通信唯一准绳（三方同构）**：
   - 所有前后端能力必须严格通过 `docs/specs/IPC_CONTRACT.md` 声明的 Rust DTO、全部已注册 Tauri Commands（53 条基线命令 + 16 条 Phase 2/R1/R3/组织与 N:M 组合 Hub 命令 = **69 条**，含 `switch_track`、`probe_pool_endpoint`、`delete_pool_endpoint`、`list_recent_media_jobs`、动态 `departments`/`employees` CRUD 与 `combo_hubs` / `switch_thread_combo_hub`）、**4 个** `os://*` 事件通道（`os://attention-updated`、`os://telemetry-updated`、`os://runtime-event`、`os://runtime-lagged`）、**13 个** SQLite 迁移（`0001`–`0013`）、**14 个** Rust Workspace Crate 与 **8 个**内置媒体/配音驱动（`ark`、`custom`、`dashscope`、`fal`、`minimax`、`openai_compat`、`openrouter`、`replicate`）与 `apps/web/src/lib/bridge/` 通信。
   - 严禁在 `apps/web/src/lib/bridge/` 之外的任何组件、上下文、挂件或动作模块（含 `lib/thread-actions.ts` 与 `studios/*/ports/*`）中访问 `window.__TAURI_INTERNALS__` 或直接调用 `invokeKernel`；`fork_thread`、`studio_call_tool`、`switch_track`、`switch_thread_combo_hub`、`probe_pool_endpoint`、`delete_pool_endpoint`、`departments`/`employees`/`combo_hubs` CRUD 与 `convertFileSrc` 必须严格收口为 `lib/bridge/` 具名封装，严禁注册未载入 `IPC_CONTRACT.md` 的暗门命令或带外 HTTP/WebSocket 通道。
   - `docs/specs/IPC_CONTRACT.md`、`apps/desktop/src-tauri/src/{lib.rs,commands.rs}`（及 `crates/os-app/src/dto.rs`）与 `apps/web/src/lib/bridge/` 三方必须保持 100% 签名、参数、返回结构（含 `browser_capture_to_thread -> BrowserCaptureResult`）与 SQLite 迁移编号对齐。
2. **Strict Tauri-Kernel-Only 运行时与测试**：
   - `apps/web/src/` 内严禁存在任何浏览器内预览回退存储、假种子数据（`preview-data`、`workspace-fixtures`、`external-seeds`）、假 TTS 适配器（`previewVideoPort`）或假 Code 适配器（`ExternalSeedCodeAdapter`）；上述文件与符号一经出现即为红线违规。
   - 在 Tauri 内核之外（`!hasTauriKernel()`）时，桥接层必须 fail-closed 抛出类型化运行时缺失错误（`TauriRuntimeRequiredError`），外壳仅渲染干净的 D65 断连提示，严禁回退到内存假数据渲染任何业务界面。
   - 全部 UI E2E 测试必须执行于真实编译的 Tauri 内核（`npm run test:e2e:tauri`，真实 WebView2 + CDP），严禁再以 Vite browser preview 模式运行 UI E2E。
3. **跨 Crate 依赖严格单向（`crates/os-*` 禁止反向依赖 `studio-*`）**：
   - **OS 内核层**（`crates/os-core`、`crates/os-db`、`crates/os-pool`、`crates/os-telemetry`、`crates/os-governance`、`crates/os-scheduler`、`crates/os-studio-sdk`、`crates/os-runtime`）必须严格保持单向依赖 DAG，**严禁**在 `[dependencies]` 或 `[dev-dependencies]` 中反向依赖任何 `crates/studio-*` crate（`studio-code`、`studio-video`、`studio-video-drivers`、`studio-video-bridge`）。跨工作室编排与工具调用必须且仅能通过 `crates/os-studio-sdk` 定义的 Trait（`StudioPlugin` / `StudioRegistry`）单向解耦。
   - **应用组合根边界**：`crates/os-app`（`MeridianApp`）仅作为宿主无关的应用服务门面与组合根（位于 `os-*` 内核层与 `studio-*` 插件层之上、`apps/desktop/src-tauri` 之下）；任何 OS 内核层 crate 严禁反向依赖 `os-app` 或 `studio-*`。
   - **媒体与配音桥接 DAG**：`crates/studio-video-bridge` 可按架构有向图单向依赖 `os-pool`、`os-telemetry`、`os-core`、`os-studio-sdk`、`studio-video` 与 `studio-video-drivers`，严禁反向依赖 `os-app` 或 `os-runtime`。

### 1.3 用户工作区 100% 纯净，零隐藏目录（Red Line 3）

1. **严禁污染用户工作区**：严禁向任何用户代码仓库或视频项目工作区写入 `.meridian/`、`.vw/` 或任何隐藏状态目录、临时配置数据库、回收站账本、Git Worktree 副本、CLI 隔离 `HOME` 或渲染暂存目录。
2. **宿主机受控目录隔离与路径守卫**：
   - 所有应用数据库（`meridian.db`）、凭据保险箱（`CredentialVault`）、CLI 隔离目录（`cli-homes/`）、Code Git Worktree（`worktrees/`）、`ManagedTrashStore` 回收站账本、全局资产库存储与 Remotion 渲染暂存区（`render-staging` / `MERIDIAN_RENDER_SCRATCH` / `os.tmpdir()`）必须严格落盘于宿主机受控 `data_dir` 或系统临时目录。
   - `os_core::path_guard`、`studio_code::path_guard`、`studio_video::path_guard` / `ManagedTrashStore` 与 `workers/video-node/src/path-guard.ts` 必须对工作区路径强制拦截 `.meridian` / `.vw` 路径段、`..` 穿越、UNC 路径、NUL 字节与符号链接/联接越界；`data_dir` 与所有已注册工作区根目录必须保持**严格互不包含**（`apps/desktop/src-tauri/src/state.rs` 与 `crates/os-app/src/{lib.rs,catalog/workspace.rs}` 强制校验，严禁在缺失 `app_data_dir` 时静默回退到 `.meridian-data` CWD 目录）。

### 1.4 平等三栏组织模型与作用域铁律（零特权总控，六个边界互不越界）

1. **消灭平级 8 空间与特权 CEO/财务窗口**：
   - 严禁存在凌驾于其他部门之上的 `ceo` 特权总控空间、全局财务/账号产线/部门日报独立页（前端必须破坏性删除 `ceo` 空间及 `CeoInboxStage`/`ApprovalQueueSection`/`CeoRunningTasksList`/`AccountMatrixPane`/`DepartmentReportPane`）。
   - 产品心智模型统一为：**动态「部门 → 员工 (Bot)」×「做法与模型职责组合 Hub」×「动态人类工学三栏视窗（`code` / `video`）」+ 左栏顶部纵向插件列 + 顶栏右上角常驻悬浮 `agy-lens` 算力胶囊**；任何运行时审批、人工确认、`ambiguous` 告警与 `InlineBrowserCard` 协作均**行内呈现于触发它的员工视窗与对话流内**，同时后端 `os-governance` 安全闸门与 `attention_queue` 保持完整降级防护不削弱。
2. **项目是容器，不是页签**：工作区目录是一部作品/一个仓库的物理真源。
3. **画布 vs 导演台分治**：画布管空间关系（Figma 舒展密度），导演台管时间线与成片（Resolve 紧凑密度），二者共享工作区与撤销栈，不共享选择语义与「组」模型。
4. **全局外壳固定骨架 + `WorkspaceViewRegistry` 双向槽位注册协议（左右适应性目录允许没有）**：
   - 全局左壳层**仅固定保留**左上角一列纵向插件入口（`部门/员工切换`、`全局资产库`、`做法与模型组合 Hub`、`引擎接入`、`偏好设置`及扩展插件槽位）与极简底栏状态位，通过发丝线与下方槽位隔开；
   - 每个动态主视角（`code`、`video` 及后续做法视窗）通过 **`WorkspaceViewRegistry` / `WorkspaceViewRegistration`** 向外壳双向注册三个自适应槽位：
     - `leftSlot?: ReactNode`（由当前视窗向外壳注册上下文目录，如 `code` 注册 Worktree/线程/部门树、`video` 注册项目文件/已入库/组，或注册为 `null` 表示不需要左目录——**允许完全没有、零空白占位**；即便 `leftSlot` 为 `null`，用户仍可通过左上固定插件 `部门/员工切换` 随时切人切部门）；
     - `centerStage: ReactNode`（动态主视角 + 底部统一 `Composer` 快速切换栏）；
     - `rightSlot?: ReactNode`（由当前视窗向外壳注册上下文右栏，如 `code` 注册项目文件树/实时文件预览/Worktree 与 Git Diff、`video` 注册视频属性/逐句配音与实时 TTS/生成/导出/按需资产选取，或注册为 `null` 表示不需要右栏——**允许完全没有、零空白占位**）。
5. **顶栏双悬浮浮层机制（`Overview` 上下文浮层 + `agy-lens` 遥测浮层，绝不做固定侧栏）**：
   - 顶栏中右区在存在可激活子代理或附加内容（`Review +/-`、`Files`、`Terminal`、`Subagents`、`Background Tasks`、`Artifacts`）时显示紧凑 **`Overview` 触发胶囊（无内容时允许没有）**，点击向下展开悬浮面板而非静态占栏；
   - 顶栏右上角常驻悬浮 **`agy-lens` 微胶囊**（实时 `tok/s`、上下文水位与花费 `$`），点击向下展开完整四时态遥测与清理浮层（`实时 | 概览 | 额度 | 历史与清理`，含点阵、`cy-drill` 与第 4 分段清理），**`agy-lens` 严格作为顶栏悬浮浮层存在，严禁作为固定右侧栏**。
6. **底栏 `Composer` 内快速切换 & 五层正交配置纪律（N:M 解耦 + 只读支配 + 零写后跨号重试）**：
   - **Layer 1（模型优先与协议兼容路由）**：`pool_endpoints` 缓存真实探测的 `supported_models`、`protocol` 与 `preferred_track`；`resolve_route` 仅在协议兼容的已启用池间按「显式兼容 `pool_id` → 跨池匹配 `model` → 首个协议兼容启用池」解析，严禁回退至硬编码 `'pool_api_sticky'` 或静态 5 模型。
   - **Layer 2（N:M `sop_methods` ↔ `combo_hubs` 晚绑定）**：通过 `method_combo_bindings` 关联推荐组合 Hub，任意固定做法可自由挂载任意兼容 `ComboHub`；规则使用 `exclusive_group`、`priority`、`auto_substitute` 与 `preferred_patterns` 对实时 `AvailableModelPool` 晚绑定，受阻退避时透传 `↪ 替补` 提示。
   - **Layer 3（`Thread > Employee > Method > Global` 逐字段独立作用域级联）**：`combo_hub_source`、`usage_priority_source`、`pinned_account_source` 逐字段独立求解，并对已删自定义组合执行 `missing_combo_hub` 安全降级；底栏 `Composer`（`[ + ]` / `[ 组合配置 Hub ▾ ]` / `[ 主控引擎 · 模型 ▾ ]` / `[ 强度 / 模式 ▾ ]`）默认仅作用于当前 `Thread` 级热覆盖。
   - **Layer 4（单向只读支配与 `clamp_effort`）**：配置支配严格遵循只读单向覆盖与 `param_priority`（`'panel' | 'role' | 'call'`）+ `lock_model`，切换主控引擎时按 `EFFORT_LADDER` 自动收敛 `clamp_effort`，并与 `execution_baseline`（`'lean' | 'risk_tested' | 'custom'`）严格正交解耦。
   - **Layer 5（`UsagePriority` × `QuotaGuard` 自动恢复）**：支持在 `'matrix'`（ComboHub 路由）与固定主控引擎之间无损切换而不改写规则；`QuotaGuard` 追踪 5h/周/RPM 冷却并在 `resets_at` 自动恢复，同时**100% 守住产生写副作用后禁止跨号重试与 `ambiguous` 行内 fail-closed 锁死底线**。

---

## 2. 视觉宪章（单一 D65 暗房系统 + R2 工业级重设计授权）

1. **单一极性与零散值 Hex 清零**：全站仅保留 D65 黑曜石暗房单一深色极性，严禁 `light-dark()`、浅色模式切换（含 `[data-theme="light"]` / `[data-color-scheme="light"]`）或高对比刺眼白块主按钮。除 `apps/web/src/design/tokens.css`（及遥测 `#4c8df6` 白名单 `telemetry.css`）外，全站 `.css` / `.tsx` / `.ts` UI 代码硬编码十六进制色值必须归零；统一以本宪法及同步更新后的 `docs/specs/IA_AND_UI_DESIGN.md`、`docs/specs/FEEL_SPEC.md` 为唯一准绳。
2. **六层中性表面阶梯（允许 3A 表面纵深调优）**（`apps/web/src/design/tokens.css` 为唯一色值真源，并由 `video-{canvas,director,editors}.css` 共用；其中 `--surface-stage` 在 CSS 根令牌中对应 `--surface: #0b0c0e`，并由 `--vw-stage` 别名复用）：
   - `--surface-monitor: #0A0B0E`（监视器外框、纯黑播放区 `--monitor-pure: #000000`）
   - `--surface-stage: #0B0C0E`（对应 `--surface`，底层舞台、画布点阵底、时间线轨道底）
   - `--surface-panel: #121417`（单一顶栏、左右侧栏底）
   - `--surface-strip: #16191F`（光学配光条、托盘底、凹陷控件）
   - `--surface-card: #181B20`（卡片、节点、输入区，微渐变 `--surface-card-top: #1E2229` / `--surface-card-bot: #171A20`）
   - `--surface-raise: #20242B`（悬停、抬升浮层，走带控制 `--transport-bg: #22262E`）
   - **R2 授权（Phase 3A 静态重设计解锁 · Pinned Direction）**：
     - **已锁定视觉基准方向（Pinned Direction）**：单极性 **D65 黑曜石暗房深色体系**（`data-theme="dark"` + 钨丝琥珀 `#E59A38` 主焦点 + 胶片青 `#38A39D` + 信号朱红 `#E0483E`），空间结构与工业质感严格对标 **Claude Code Desktop**（克制对话流与渐进披露）、**Figma**（无限画布与贴边轨密度）、**DaVinci Resolve**（暗房监视器与时间线导演台）与 **Grok Bot**（高信噪比流式节律与内嵌实时视口），并落实为**「左栏纵向插件列 + 动态部门员工树 | 动态 `code`/`video` 中间视窗 | 联动右栏 | 顶栏右上角悬浮 `agy-lens` 微胶囊」**架构。后续 `refactoring-ui` 与 `impeccable` 执行 Phase 3A 时直接沿用本宪法锁定的 Pinned Direction，禁止弹出初始化或方向询问弹窗。
     - 在严格保留单一 D65 深色极性与基线色域的前提下，**解除**对视觉层级、卡片表面纵深（梯级反差、内高光 `--rim-top`/`--rim-float` 及悬浮浮层/抽屉柔和环境阴影）、排版呼吸感（字阶、行高、留白节奏与宽裕表单/阅读栏宽）、线性 SVG 图标精致度、信息密度（渐进披露以削减同屏冗余按钮噪声）、四级按钮跨工作室统一（将 `.vw-btn*` 收敛到统一四级文法）及三栏结构重组的过死静态锁定，允许 Phase 3A 执行工业级全面重设计并同步收敛 `IA_AND_UI_DESIGN.md` 与 `FEEL_SPEC.md`。
3. **单一主焦点信号色 + 无障碍对比度 + 量化数据保护区**：
   - 全站交互主焦点统一为 **钨丝琥珀 `#E59A38`**（高亮 `#F5C378`、`.dk-switch-track` 开关滑块 `--switch-knob: #FFFFFF`）；音轨/已就绪为 **胶片青 `#38A39D`**；播放头/吸附线/错误为 **信号朱红 `#E0483E`**，暗房报错前景文字统一使用 **`--crit-soft: #F27D75`**（满足 WCAG AA `>= 4.5:1`），所有交互图标按钮命中面积 **`>= 24×24px`**（`WCAG 2.5.8`）。
   - 严禁在非遥测图表区（含设置开关 `.dk-switch-track`）混用旧式 Google 蓝（`#4c8df6`）；`--c-*` / `--t-*` / `--q-*` 数据色仅允许用于顶栏悬浮 `agy-lens` 遥测点阵、热力图与池标识（允许状态徽章使用琥珀/青/朱红语义浅底用于运行轨道与算力池切换提示）。
4. **视觉噪声结构禁令**：
   - 禁止 `transition` 使用 `all`、`width`、`height`、`left`、`top`、`grid-template-columns`、`grid-template-rows`；
   - 禁止圆角卡片内的单边彩色竖条（`border-left: 2px|3px|4px solid` 或 `inset 2px 0 0`）；
   - 禁止过度盒中盒（单模块可见边框最多 1 层，优先用留白与发丝线分离层级）；
   - 禁止全大写宽字距眉标、霓虹外发光、重投影、大面积磨砂玻璃模糊块；
   - 禁止原生 `<dialog>`、原生 `<select>` 与命令式弹窗；
   - 禁止在 UI 界面使用装饰性 emoji 或 `⏸ / ✓` 字符代替线性 SVG 图标；
   - 禁止把 Google 蓝/琥珀双套 Token、双顶栏（`.vw-topbar`）、左栏顶部横向挤压按钮排或双宽左栏带入运行时。

---

## 3. 创作者白话与工程隔离底线

1. **创作者白话纪律**：用户可见界面严禁出现内部工具名（`vw_*`、`mcp__*`）、字段名（`role_id`、`productKind`、`active_leaf_id`、`view_kind`）、原始 JSON、系统绝对路径、感叹号或客套语。
2. **3A 静态重设计解耦与 `docs/specs/FEEL_SPEC.md` 物理动效保护（Red Line 2）**：
   - **Phase 3A 静态重设计范围**：经本宪法修正案授权，Phase 3A 可按三栏「左栏纵向插件列 + 部门员工树 | 动态 `code`/`video` 中央视窗 | 联动右栏 | 顶栏悬浮 `agy-lens`」结构重塑静态视觉层级、卡片表面纵深、排版呼吸感、图标精致度、信息密度与组件美学（对标 **Claude Code Desktop / Figma / DaVinci Resolve / Grok Bot**），并同步收敛 `docs/specs/IA_AND_UI_DESIGN.md` 与测试断言，然后独立提交。
   - **Phase 3B 物理动效与交互手感硬约束（持续保护）**：`docs/specs/FEEL_SPEC.md` 中的核心物理动效与微交互手感受保护，未经 §4.3 正式修订程序严禁私自弱化：`cubic-bezier(0.16, 1, 0.3, 1)`（`130ms / 150ms / 220ms`）、`cubic-bezier(0.22, 1, 0.36, 1)`（`150ms / 220–280ms`）、`240ms` `::details-content`、布局过渡禁令（仅 GPU 合成属性）、`scrollbar-gutter: stable`、`>= 65%` 视频主舞台空间占比、`Shift+\` 记忆收放与 5 级 `Esc` 退栈顺序、无限画布可打断缩放/漫游/吸附/非模态编辑浮窗、`cy-drill` 原地展开零跳动（`<= 1px`）及 `@media (prefers-reduced-motion: reduce)` 降级。
   - 静态检查 `npm --workspace=apps/web run check:ui-feel`、结构卫生测试 `apps/web/tests/workbench-structure.test.ts` 与 Playwright 护栏 `npm --workspace=apps/web run test:feel`（含 WCAG 2.2 AA 与 `>= 24×24px` 命中区）必须 100% 通过。
3. **运行时账本与防重熔断底线**：
   - 所有 LLM 遥测必须严格分列 `output_tokens` 与 `reasoning_tokens`，并按 `dedupe_key` 在数据库层唯一去重落账。
   - 单步产生写副作用或计费提交后严禁跨账号/跨端点自动重试；媒体生成返回 `ambiguous` 必须 fail-closed 停止自动降级并**行内呈现在触发它的员工对话/编辑器视窗与注意力提醒中等待人工确认**，UI 禁止提供自动重试或换池按钮。
4. **Git 授权底线**：未经用户明确授权，严禁执行 `git commit`、`git push` 或 `git tag`。

---

## 4. 宪法治理、变更流程与合规门禁（Governance & Enforcement）

### 4.1 模块与测试统一内聚体量标准（Module & Test Cohesive Sizing Standard · v2.2.0 新增工程护栏，v3.0.0 原样保留）

> 生产模块与测试/E2E 套件**同标准适用**，不存在纯测试豁免（`os-app/src/tests.rs`、`ipc_tests.rs`、`cli_sessions.rs` 等纯测试文件不再豁免体量盘点）：

1. **统一体量阈值**：单一源码文件（生产模块、内联测试、外置测试与 E2E 套件一视同仁）目标体量 `300–600` 行；超过 `800` 行必须主动拆分；`1,000` 行为硬性上限。超过 `600` 行即视为拆分预警，禁止继续增长。
2. **内聚拆分边界**：拆分必须沿真实内聚边界进行——按业务域、状态机或契约（IPC/DTO/协议）边界切分，产出语义完整子模块；严禁按行数机械均分或按任务轮次命名。
3. **禁止轮次式命名与尾部无限追加**：严禁 `tests_round1.rs`、`step-c1-*.ts` 等按开发轮次/步骤命名的文件；严禁向既有单体 `tests.rs` 无限尾部追加用例——新增行为域必须新建按域命名的测试文件或迁移至既有同域套件。
4. **辅助代码复用与去重**：优先复用同 Crate/测试套件本地的 helper（fixture 构造器、mock 驱动、临时目录工具），合并冗余 setup/teardown；去重合并严禁丢失任何行为断言——每一条既有断言（含错误路径、边界值与 fail-closed 语义）在重组后必须原样保留并通过。
5. **台账对齐**：本标准与 `docs/design/architecture-overview.md` §3「模块拆分明细与次级大文件边界台账」及 §3.3 统一体量标准保持一致；架构台账盘点不再排除纯测试文件。

### 4.2 最高效力与规划约束

- 本宪法（`docs/specs/CONSTITUTION.md` 与 `.specify/memory/constitution.md`）具有最高治理效力，优先于任何局部设计草案、旧仓库迁移惯例或代码便捷实现。
- 任何后续规格编写（`/speckit-specify`）、技术规划（`/speckit-plan`）、任务拆解（`/speckit-tasks`）、一致性审查（`/speckit-analyze`）及代码评审，必须逐条核验 4 条核心红线、第 2–3 节冻结约束与 §4.1 模块/测试统一体量标准。

### 4.3 正式规范变更流程（Amendment Procedure）

任何拟修订本宪法、`docs/specs/FEEL_SPEC.md` 硬参数、`docs/specs/IPC_CONTRACT.md` 冻结契约或 `docs/specs/IA_AND_UI_DESIGN.md` 空间架构的变更，必须严格履行以下 4 步：

1. **书面变更提案**：明确列出目标条款、修改前/后对照、技术/体验依据与兼容性影响范围；禁止在功能开发 PR 中顺带暗改规范硬参数。
2. **授权审批**：取得项目负责人/用户明确书面批准后，方可修改对应冻结规范文件。
3. **双文本与门禁同步**：同步修订 `docs/specs/CONSTITUTION.md` 与 `.specify/memory/constitution.md`，保持二者红线 100% 一致，并同步更新对应的静态检查、Rust/TS 单测或 Playwright 护栏。
4. **语义化版本号递增**：
   - `MAJOR`：移除、弱化或破坏性重定义任何冻结红线或核心原则；
   - `MINOR`：新增红线/治理章节，或实质性收紧可验证执行边界；
   - `PATCH`：无语义变化的措辞澄清、排版修正或文件路径同步。

### 4.4 红线自动化门禁矩阵与已知缺口清单

| 红线 | 当前自动化门禁 | 当前人工/待补门禁缺口 |
| :--- | :--- | :--- |
| **Red Line 1**（净室融合 / 零软链 / 零 shim / 零 `@deepseek-ai/*`） | `apps/web`: `check:ui-feel` + `workbench-structure.test.ts`（`check:ui-feel` 对 `preview-data` / `workspace-fixtures` / `external-seeds` / `previewVideoPort` / `ExternalSeedCodeAdapter` / `*fixtures*` 等预览与 mock 文件及符号实施硬禁令，命中即失败）；`workers/video-node`: `worker.test.ts`（`Exit Gate #1`）；全仓 DAG / reparse point 静态门禁已落地 | 持续在每次发布前执行全仓静态 hygiene 扫描 |
| **Red Line 2**（D65 单一暗房 / 零散值 Hex / 3B 物理动效保护） | `npm --workspace=apps/web run check:ui-feel`（含 `tokens.css` 外 Hex 零容忍、布局过渡禁令、原生控件禁令、预览/mock 文件与符号硬禁令）、`workbench-structure.test.ts`、`npm --workspace=apps/web run test:feel`（含 `feel-guardrails` + `a11y-keyboard` WCAG 2.2 AA，执行于真实 Tauri 内核） | Phase 3A/3B 重设计后同步更新 `test:feel` 断言以覆盖三栏动态视窗、左栏纵向插件列、联动右栏与悬浮 `agy-lens`，同时保持 3B 物理动效硬约束零漂移 |
| **Red Line 3**（工作区零 `.meridian/` / `.vw/` + 互不包含） | `os-core::path_guard`、`studio-code` worktree/path_guard 测试、`studio-video` trash/path_guard 测试、`studio-video-bridge` `zero_node`/`one_shot` 测试、`workers/video-node` `remotion-runner.test.ts` / `worker.test.ts`；`state.rs` 已移除 `.meridian-data` CWD 回退、`crates/os-app/src/catalog/workspace.rs` 已强制互不包含 | 持续验证 `MERIDIAN_DATA_DIR` 与工作区目录隔离测试 |
| **Red Line 4**（`IPC_CONTRACT.md` 三方同构 + 单向 Crate DAG） | `IPC_CONTRACT.md` 全量 69 命令 / 4 事件 / 13 迁移（`0001`–`0013`）/ 14 Crate / 8 内置媒体驱动对齐；`crates/os-runtime/Cargo.toml` 零 `studio-*` 依赖；`apps/web/src/lib/bridge/` 唯一 `invokeKernel`/`__TAURI_INTERNALS__` 出口且 `!hasTauriKernel()` 时 fail-closed 抛出 `TauriRuntimeRequiredError`；`apps/desktop`：`cargo test` (`ipc_tests`)；`apps/web`：`bridge-ipc.test.ts`、`workbench-structure.test.ts`；UI E2E 统一为 `npm run test:e2e:tauri`（真实 WebView2 + CDP 内核 E2E，替代 Vite preview E2E） | 新增命令（#54–#69）与 `0005`–`0013` 迁移经 §4.3 三方同步注册与测试覆盖 |

**Version**: 3.0.0 | **Ratified**: 2026-12-07 | **Last Amended**: 2026-12-08
