# Meridian OS 全仓模块拓扑与边界台账

> **核心定位**：Meridian 是个人 AI 公司 OS 的宿主与运行时内核，由根 Cargo Workspace 统一管理的 **14 个模块化 Rust Crate + 按需单次 Remotion 渲染 Runner + 模块化 React/Tauri v2 D65 暗房前端**构成，所有持久化状态落盘于宿主受控 `data_dir` 下的本地 SQLite 与加密凭据库。

## 1. Rust 后端 14-Crate 分层与子模块拓扑

| 层 | Crate / 路径 | 最终拆分子模块与核心职责 |
| :--- | :--- | :--- |
| **共享底座** | [`crates/os-core`](../../crates/os-core) | `id.rs`、`time.rs`、`path_guard.rs`、`redaction.rs`（`RedactionDfa` 跨分片脱敏）、`vault.rs`（`CredentialVault` / `FileCredentialVault` 跨平台加密凭据落盘与 `MemoryCredentialVault`）；`process/`（`mod.rs`、`streams.rs`、`sync_tree.rs`、`async_tree.rs`、`windows_job.rs` 跨平台进程树回收）。 |
| **持久化层** | [`crates/os-db`](../../crates/os-db) | **单源单仓 Schema 与 13 个幂等迁移**（`0001_schema.sql`、`0002_seed_defaults.sql`、`0003_assets_browser_guardrails.sql`、`0004_pool_strategies_and_turn_recovery.sql`、`0005_departments_and_employees.sql`、`0006_extensible_studios_and_integrity.sql`、`0007_runtime_dispatch_and_scheduler_ledger.sql`、`0008_dispatch_lease_and_cleanup_jobs.sql`、`0009_cleanup_quarantine_and_quota_keys.sql`、`0010_endpoint_generation.sql`、`0011_config_version_and_overrides.sql`、`0012_lease_generation.sql`、`0013_media_dispatch_idempotency.sql`，含 `departments`/`employees`/`combo_hubs`/`method_combo_bindings`、`threads` 组合字段与所有权收敛、`config_notices`、`job_dispatch_ledger` 租约/消歧/请求指纹字段、`cleanup_jobs`（逻辑键与认领租约）、`attention_outbox_quarantine`、`endpoint_generation_seq`/`endpoint_generations`、`runtime_meta` 单调配置版本与显式线程 ComboHub 覆盖追踪、`resource_leases.lease_generation` 单调租约代次与调度出站账本、遥测账本、配额周期、计划/租约、全局片库、浏览器会话与流池策略）；`lib.rs`（含只读重叠预检 `open_read_only_existing`）、`catalog.rs`、`governance.rs`、`json.rs`、`ledger.rs`、`mcn.rs`、`org.rs`、`playbooks.rs`、`records.rs`、`threads.rs` 与唤醒通知（`subscribe_attention_wakeup`）。 |
| **算力与账本** | [`crates/os-pool`](../../crates/os-pool)<br>[`crates/os-telemetry`](../../crates/os-telemetry) | `os-pool`：`autowake.rs`、`quota.rs`（`QuotaGuard` / `QuotaGuardRegistry` 5h/周/RPM 冷却追踪与 `resets_at_ms` 自动恢复）、`registry.rs`、`pool_db/`（`mod.rs`、`endpoints.rs`、`strategies.rs`、`ambiguities.rs`、`codec.rs`）、`router/`（`mod.rs` `ManagedPoolRouter`、`breakers.rs`、`endpoint_state.rs`、`health.rs`、`outcomes.rs`、`selection.rs`），支持 5 种持久化路由策略与 `ambiguous` 闭锁熔断。<br>`os-telemetry`：`context.rs`（100 点上下文归因）、`calibration/`（`ridge.rs`、`weights.rs` LOOCV 校准）、`pricing/`（`models.rs` 分层定价）、`quota/`（`activity.rs`、`segments.rs` `CycleDrill`）、`store/`（`attribution.rs` 按 `dedupe_key` 去重与 `output_tokens`/`reasoning_tokens` 严格分列）。 |
| **治理与调度** | [`crates/os-governance`](../../crates/os-governance)<br>[`crates/os-scheduler`](../../crates/os-scheduler) | `os-governance`：`attention.rs`、`budget.rs`、`lease.rs`、`playbooks.rs`、`roles.rs`、`route.rs`、`sop/`（`diff.rs`）、`workflow/`（`gates.rs`）。<br>`os-scheduler`：`canary.rs`、`cron.rs`、`head_loop.rs`、`qa_gate.rs`、`tickets.rs`、`sqlite/`（`digest.rs`、`qa.rs`、`tickets.rs`）。 |
| **插件契约** | [`crates/os-studio-sdk`](../../crates/os-studio-sdk) | `lib.rs`：极薄 `StudioPlugin` trait、`StudioRegistry` 有序注册中心（含 `shutdown_all`）、`ToolResult.workspace_released` 与共享 JSON Schema 校验 `validate_tool_arguments`。 |
| **执行内核** | [`crates/os-runtime`](../../crates/os-runtime) | 严格遵守单向 DAG（`Cargo.toml` 零 `studio-*` 依赖，含 `[dev-dependencies]` 均已解耦为内置 mock）。包含 `cli_orchestrator/`（`acp.rs`、`codex.rs`、`driver.rs`、`dsh.rs`、`launch.rs`）、`native_loop.rs`、`scoped_mcp.rs`、`mcp_http.rs`、`delegation/`（`mod.rs`、`dispatch.rs`、`await_turn.rs`）、`guardrails.rs`、`redaction.rs`、`sse.rs`、`wire.rs`（`CanonicalTranscript::handoff()` 跨轨脱敏并剥离源协议签名 `native` 块）、`context.rs`、`lib.rs`（`ExecutionTrack::{Native, ExternalCli, Adaptive}`），以及 `runtime/`（`mod.rs` `AgentRuntimeImpl`、`config.rs`、`workspace.rs`、`turn.rs`、`thread_cache.rs`、`worker/{mod,execute,finalize}.rs`、`attachments.rs`、`persistence.rs`）。 |
| **工作室域** | [`crates/studio-code`](../../crates/studio-code)<br>[`crates/studio-video`](../../crates/studio-video)<br>[`crates/studio-video-drivers`](../../crates/studio-video-drivers)<br>[`crates/studio-video-bridge`](../../crates/studio-video-bridge)<br>[`workers/video-node`](../../workers/video-node) | `studio-code`：`diff/`（`parse.rs`）、`plugin/`（`mod.rs` `CodeStudio`、`shell_calls.rs`、`dispatch.rs`、`context.rs`）、`worktree/`（`mod.rs`、`types.rs`、`supervisor.rs`、`merge.rs`、`hidden_scan.rs`）、`pty.rs`、`git.rs`、`path_guard.rs`。<br>`studio-video`：`project/`（`annotations/anchors.rs`、`groups.rs`、`lineage/freshness.rs`、`nodetypes/builtins.rs`、`plan_normalize.rs`、`store.rs`、`trace.rs`、`trash/{cursor,payload}.rs`）、`tools/`（`composition.rs`、`file_ops.rs`、`legacy_importer/publish.rs`、`node_io.rs`、`path_guard/verified.rs`、`qa_probe.rs`、`scanner.rs`、`storage.rs`、`voice.rs`）。<br>`studio-video-drivers`：`http.rs`、`profiles.rs`（`profiles/catalog.json`）、`transform.rs`、`types.rs`、`base64_util.rs`、`drivers/`（`ark.rs`、`custom.rs`、`dashscope.rs`、`fal.rs`、`media.rs` + `media/multipart.rs`、`metadata.rs`、`minimax.rs`、`openai_compat.rs`、`openrouter.rs`、`replicate.rs`）。<br>`studio-video-bridge`：`media_gen/`（`mod.rs`、`driver.rs`、`voice.rs`、`request.rs`、`dispatch.rs` 接线 `studio-video-drivers` 实现 `vw_generate_image` / `vw_generate_video` / `vw_synthesize_voice` 与 `probe_media_endpoint`）、`native.rs`、`plugin.rs`、`protocol/payloads.rs`、`render_gate.rs`、`render_jobs.rs`、`runner.rs`、`tools/`（`catalog.rs`、`leases.rs`、`validation.rs`、`wire.rs`）、`verification/`（`golden.rs`、`one_shot.rs`、`zero_node.rs`）。<br>`workers/video-node`：一次性 stdio NDJSON `src/remotion-runner.ts`（`RENDER_PROTOCOL_VERSION = 1`）、`render-queue.ts`、`path-guard.ts`、`protocol.ts`、`src/host/export/remotion/{entry.tsx,runtime.ts}` 及保留创意资产 `nodes/`。 |
| **应用门面** | [`crates/os-app`](../../crates/os-app) | 与宿主解耦的组合根 `MeridianApp`（`lib.rs`、`dto.rs`、`error.rs`、`leases.rs`、`delegation.rs`、`config_resolver/{mod,cascade,effort,routes,tests}.rs` 5 层正交配置与 `EFFORT_LADDER`/`clamp_effort`、`org_service.rs` 部门/员工/ComboHub/N:M 绑定与单事务原子更新、`cleanup_service.rs`、`guardrails_service.rs`、`methods_service.rs`、`tool_service.rs`、`turn_service.rs`）；`browser_service.rs`（含可插拔 `BrowserDriver` trait 与 `HostChromiumBrowserDriver`）；`assets/`（`mod.rs`、`apply.rs`、`catalog.rs`、`dir_pin.rs`）；`catalog/`（`mod.rs`、`endpoints/{mod,parse,store,probe,cleanup}.rs`、`render.rs`、`role_routes.rs`、`telemetry.rs`、`workspace.rs` 强制校验 `data_dir`/工作区互不包含）；`governance/`（`mod.rs`、`attention.rs`、`bindings.rs`、`mcn.rs`、`playbooks/`）。 |
| **桌面壳层** | [`apps/desktop/src-tauri`](../../apps/desktop/src-tauri) | `main.rs`、`lib.rs`（注册 **69 条** IPC 命令与 4 个 `os://*` 事件，异步 `forward_runtime_events` 通过防抖合并遥测任务解耦广播通道与 SQLite 锁）、`commands.rs`（+ `commands/{tests,ipc_tests}.rs`）、`state.rs`（严格解析 `MERIDIAN_DATA_DIR` / `app_data_dir` / OS 用户应用数据目录，零 `.meridian-data` CWD 回退）。 |

---

## 2. React 前端模块拓扑（`apps/web/src` 与质量门禁）

| 域 | 路径 | 模块划分与职责 |
| :--- | :--- | :--- |
| **D65 令牌与样式** | `apps/web/src/design/` | `tokens.css`（全站唯一色值与字阶/圆角真源）、`base.css`、`shell.css`、`stages.css`、`studios.css`、`telemetry.css`、`video-canvas.css`、`video-director.css`、`video-editors.css`（已按画布/导演台/编辑器拆分子表并清零 `.mvw-*`、`.vw-topbar*` 与散落 Hex）。 |
| **应用外壳与 Hook** | `apps/web/src/app/` | `WorkbenchContext.tsx`、`CenterStageRouter.tsx`、`WorkspaceViewRegistry.tsx`（双向注册 `leftSlot?` / `rightSlot?` / `overviewSummary?`）、`spaces.ts`（`LEFT_PLUGIN_STACK` 固定纵向插件列表与 `SPACE_REGISTRY`）、`useDerivedTelemetry.ts`、`useLocalPreference.ts`、`useTauriKernelSync.ts` + `kernelMessageMapper.ts`、`useWorkbenchActions.ts`；`contexts/`（`KernelSessionContext.tsx`、`OperationsCatalogContext.tsx`、`ShellNavigationContext.tsx`、`VideoWorkspaceContext.tsx`）；`hooks/`（`useApprovalAndPoolActions.ts`、`useThreadStreaming.ts` + `threadStreamingReducer.ts` + `trackResolution.ts`、`useWorkspaceCatalogSync.ts`）。 |
| **唯一 IPC 桥接层** | `apps/web/src/lib/bridge/` | `index.ts`、`core.ts`、`org.ts`、`platform.ts`、`playbooks.ts`、`video.ts`、`types.ts`、`attention-cards.ts`、`telemetry.ts`、`telemetry-history.ts`；全仓唯一允许访问 `window.__TAURI_INTERNALS__` 与 `invokeKernel` 的模块，统一具名封装全部 **69 条** IPC 命令（含 `forkThread`、`studioCallTool`、`switchTrack`、`switchThreadComboHub`、`probePoolEndpoint`、`deletePoolEndpoint`、`departments`/`employees`/`combo_hubs` CRUD）与 `convertFileSrc`。 |
| **外壳与顶栏双浮层** | `apps/web/src/shell/` | `TitleBar.tsx` + `TitleBarPopovers.tsx`（`OverviewTitleTrigger` 上下文浮层 + `AgyLensTitleCapsule` 顶栏悬浮微胶囊，**无固定右遥测栏**）、`LeftRail.tsx`（顶部固定 `LEFT_PLUGIN_STACK` + 发丝线 + 自适应 `leftSlot`）、`CommandPalette.tsx`、`Composer.tsx`（`[+]` / `[组合配置 Hub ▾]` / `[主控引擎·模型 ▾]` / `[强度·基线 ▾]`）、`InlineBrowserCard.tsx`、`DarkroomSelect.tsx`、`ActivityLogBar.tsx`、`PlaybookSteps.tsx`、`Icons.tsx`；`right-rail/`（供顶栏悬浮 `agy-lens` 与工作区右栏复用：`LivePane.tsx`、`OverviewPane.tsx`、`QuotaPane.tsx` `.cy-stage` 零跳动下钻、`DirectorAssistantPane.tsx`、`VideoNodeInspectorPane.tsx`、`RunAttributionBar.tsx`、`RightSheetContainer.tsx`、`formatters.ts`、`history/{HistoryPane,HistoryStatsSummary,HistoryActivitySection,HistoryCleanupSubview}.tsx`）。 |
| **动态三栏视窗与插件覆盖层** | `apps/web/src/stages/`<br>`apps/web/src/studios/` | **左栏插件覆盖层**（`stages/org/OrgSwitchDrawer`、`stages/assets/{AssetHubStage,AssetDetail,AssetForm,assetFields}`、`stages/workshop/{WorkshopStage,MethodForm,LegacySkillsDrawer,methodFields}`、`stages/strategy/{StrategyStage,RoleRoutingPanel,GuardrailsPanel}`、`stages/engines/{EnginesStage,AddServiceDrawer,PoolEndpointsList,MediaTtsProvidersPane,cliPresets}`、`stages/settings/SettingsStage`，已彻底销毁 `stages/ceo/`）；<br>**动态员工主视角**（`studios/code/`：`CodeStudioStage`、`CodeConversationStream`、`CodeDockPanels`、`CodeLaunchBar`、`CodeRightInspector`、`useCodeWorktreeState`、`ports/codeStudioPort`；`studios/video/`：`VideoStudioStage`、`panels/{VideoRightInspector,WorkspaceFileTree}`、`canvas/{InfiniteCanvas,useCanvasGestures,CanvasNodeCard,NodeCardPreview,CanvasHudAndPopovers,CanvasAnnotations,CanvasEdges,GroupFrame}`、`director/{DirectorStage,MonitorViewport,MultiTrackTimeline,ExportDialog,ProductImpactDialog,audioMixer}`、`editors/{NodeDocumentModal,VoiceStudioEditor}`、`components/{FloatingEditor,OpticalCueStrip,OverlayPortal}`、`ports/{videoStudioPort,tauriVideoPort,previewVideoPort,unconnectedVideoPort,videoPortShared}`、`state/{useVideoWorkspace,workspaceSaveQueue,useCanvasDocumentActions,useDirectorBridgeSync}`）。 |
| **自动化门禁与测试** | `apps/web/scripts/`<br>`apps/web/tests/`<br>`apps/web/e2e/` | `scripts/check-ui-feel.mjs`（拦截非 `tokens.css` Hex、布局属性过渡、`invokeKernel`/`__TAURI_INTERNALS__` 越界、原生 `<select>`/`<dialog>`、`.vw-topbar`、`border-left` 竖条、全大写眉标）；`tests/`（`bridge-ipc`、`canvas-motion`、`playbook-resolver`、`telemetry-math`、`track-resolution-and-reducer`、`workbench-structure`）；`e2e/`（`feel-guardrails.spec.ts`、`a11y-keyboard.spec.ts` + `@axe-core/playwright` WCAG 2.2 AA 全覆盖扫描）。 |

---

## 3. 模块拆分明细与次级大文件边界台账（Secondary Module Ledger）

### 3.0 R4 已完成拆分的模块实测明细

> 以下 6 组核心模块已完成模块化拆分，实测文件大小与总行数如下（物理行数按文件实际行计）：

| 原单体模块 | 拆分后子模块路径 | 磁盘大小 / 总行数 | 职责归属 |
| :--- | :--- | :---: | :--- |
| `os-runtime/src/runtime/worker.rs` | `crates/os-runtime/src/runtime/worker/mod.rs`<br>`crates/os-runtime/src/runtime/worker/execute.rs`<br>`crates/os-runtime/src/runtime/worker/finalize.rs` | `5.9 KB` / `175` 行<br>`13.3 KB` / `344` 行<br>`11.5 KB` / `263` 行 | Actor 轮次队列消费与取消守卫<br>轮次超时、轨道分派与 `Adaptive` 多池接力<br>终态事件广播与 `FinishedTurn` 持久化 |
| `os-runtime/src/delegation.rs` | `crates/os-runtime/src/delegation/mod.rs`<br>`crates/os-runtime/src/delegation/dispatch.rs`<br>`crates/os-runtime/src/delegation/await_turn.rs` | `12.3 KB` / `371` 行<br>`5.7 KB` / `163` 行<br>`5.9 KB` / `179` 行 | `OrchestratedStudioPlugin` 与委托生命周期入口<br>子线程构建与目标轨道/上下文解析派发<br>父级取消传播与受控等待汇总 |
| `os-app/src/catalog/endpoints.rs` | `crates/os-app/src/catalog/endpoints/mod.rs`<br>`crates/os-app/src/catalog/endpoints/parse.rs`<br>`crates/os-app/src/catalog/endpoints/store.rs`<br>`crates/os-app/src/catalog/endpoints/probe.rs`<br>`crates/os-app/src/catalog/endpoints/cleanup.rs` | `0.1 KB` / `6` 行<br>`5.1 KB` / `152` 行<br>`12.0 KB` / `341` 行<br>`16.2 KB` / `410` 行<br>`12.0 KB` / `337` 行 | 端点目录门面聚合导出<br>端点种类/协议解析与脱敏摘要<br>端点持久化读写、凭据绑定与策略查询<br>真实 `/models` / CLI / 媒体驱动直连在线探测（含 `.no_proxy()`）<br>端点删除、信号量释放与孤立凭据清理 |
| `studio-video-bridge/src/media_gen.rs` | `crates/studio-video-bridge/src/media_gen/mod.rs`<br>`crates/studio-video-bridge/src/media_gen/driver.rs`<br>`crates/studio-video-bridge/src/media_gen/voice.rs`<br>`crates/studio-video-bridge/src/media_gen/request.rs`<br>`crates/studio-video-bridge/src/media_gen/dispatch.rs` | `0.4 KB` / `11` 行<br>`3.2 KB` / `92` 行<br>`8.8 KB` / `251` 行<br>`5.2 KB` / `149` 行<br>`19.1 KB` / `448` 行 | 媒体生成子系统门面导出<br>`MediaGenContext`、`studio-video-drivers` 候选池解析与探测<br>`.voice.json` 逐句配音原子更新与时长/SHA256 落盘<br>生图/生视频/配音工具参数提取与校验<br>`ManagedPoolRouter::acquire_for_job` 调度与 `ambiguous` 熔断 |
| `os-app/src/config_resolver.rs` | `crates/os-app/src/config_resolver/mod.rs`<br>`crates/os-app/src/config_resolver/cascade.rs`<br>`crates/os-app/src/config_resolver/effort.rs`<br>`crates/os-app/src/config_resolver/routes.rs`<br>`crates/os-app/src/config_resolver/tests.rs` | `13.0 KB` / `364` 行<br>`16.4 KB` / `442` 行<br>`12.8 KB` / `373` 行<br>`13.8 KB` / `477` 行<br>`6.8 KB` / `220` 行 | 配置级联门面、严格 `(studio, workspace, employee)` 三元组查找与缓存预加载<br>5 层正交配置求解与线程/员工输入装载<br>`EFFORT_LADDER`、`clamp_effort` 与策略提取/回填<br>统一 4-Pass `resolve_route_core` 协议兼容选路与替补判定<br>配置解析、冷却保链与唯一三元组单测 |
| `apps/web/src/app/hooks/useThreadStreaming.ts` | `apps/web/src/app/hooks/useThreadStreaming.ts`<br>`apps/web/src/app/hooks/threadStreamingReducer.ts`<br>`apps/web/src/app/hooks/trackResolution.ts` | `15.4 KB` / `402` 行<br>`28.5 KB` / `847` 行<br>`22.4 KB` / `699` 行 | React 流式订阅、排队派发与公共符号再导出<br>纯函数 `RuntimeEvent` / 消息 / 确认态归约器<br>5 层正交配置、`EFFORT_LADDER` / `clampEffort` 与 `resolveRoute` |
| `apps/web/src/app/useTauriKernelSync.ts` | `apps/web/src/app/useTauriKernelSync.ts`<br>`apps/web/src/app/kernelMessageMapper.ts` | `19.6 KB` / `570` 行<br>`6.7 KB` / `207` 行 | 启动水合、`os://*` 事件监听与全局目录状态同步<br>`ThreadHistoryView` 消息转换与 `formatTrackLabel`（含 `'adaptive'`） |

> 下表盘点全仓上述已拆分架构之外留存的 **次级大文件**（Rust 阈值 `>= 23.0 KB` 或生产代码 `>= 620` 行；前端阈值 `>= 24.0 KB` 或 `>= 700` 行；生产模块与测试/E2E 套件统一适用 §3.3 内聚体量标准，测试文件不再豁免盘点），明确区分**Rust 生产代码 vs 内联 `#[cfg(test)]` 体积**、内聚边界及未来触发二次拆分的客观阈值。

### 3.1 Rust 次级模块边界台账

| 文件路径 | 磁盘大小 / 总行数 | 生产行 vs `#[cfg(test)]` | 当前内聚职责边界 | 显式拆分触发条件 |
| :--- | :---: | :---: | :--- | :--- |
| `crates/os-runtime/src/cli_orchestrator.rs` | `28.0 KB` / `767` 行 | `330` 生产 + `437` 内联测试 | 外部 CLI 轮次执行、会话恢复、`turn/steer` 补救与 `Scoped MCP` 注入 | 将底部 `437` 行内联单测迁至 `cli_orchestrator/tests.rs` 后即可降至 `~330` 行 |
| `crates/studio-code/src/pty.rs` | `27.4 KB` / `865` 行 | `863` 生产 / 外置 `pty/tests.rs` | 嵌入式伪终端进程组创建、尺寸同步、有界缓冲读取与关闭清理 | 生产代码超过 `1,000` 行，或拆分 Windows ConPTY 与 Unix PTY 双后端时拆为 `pty/{mod,conpty,unix,sessions}.rs` |
| `crates/os-pool/src/router/selection.rs` | `26.7 KB` / `717` 行 | `717` 生产（单测在 `router/tests.rs`） | 5 种路由策略、并发槽位等待、`QuotaGuard` 切换与等待后断路器复核 | 生产代码超过 `850` 行时将自适应候选排序拆入 `router/adaptive.rs` |
| `crates/os-app/src/org_service.rs` | `45.2 KB` / `1037` 行 | `1037` 生产（单测在 `os-app/src/tests.rs` / `tests_config_arbitration.rs`） | `#58–#69` 动态部门/员工 CRUD、单事务状态同步、N:M 做法 ↔ `ComboHub` 绑定与会话热切换 | 已超 §3.3 `1,000` 行硬上限，须立即拆为 `org_service/{mod,departments,employees,hubs}.rs`（单测同步迁入 `org_service/tests.rs`） |
| `crates/studio-video-drivers/src/http.rs` | `26.7 KB` / `784` 行 | `631` 生产 + `153` 内联测试 | 媒体 HTTP 传输、SSRF/Origin 校验、脱敏诊断、幂等重试边界与端点探活 | 生产代码超过 `750` 行时将 `#[cfg(test)]` 迁出并拆出 `http/probe.rs` |
| `crates/os-app/src/browser_service.rs` | `25.5 KB` / `687` 行 | `687` 生产（单测在 `os-app/src/tests.rs`） | `BrowserDriver` trait、`HostChromiumBrowserDriver` 无头导航/截帧与 `browser_sessions` 持久化 | 新增双向 CDP 输入转发或 DOM 实时检查协议时拆为 `browser/{mod,driver,chromium,session}.rs` |
| `crates/os-app/src/leases.rs` | `25.4 KB` / `719` 行 | `559` 生产 + `160` 内联测试 | `StudioLeases`、`HeldWrites` 与租约心跳续期 RAII 守卫 | 生产代码超过 `750` 行或测试扩充时将内联测试迁至 `leases/tests.rs` |
| `crates/os-runtime/src/native_loop.rs` | `25.2 KB` / `629` 行 | `629` 生产（单测在 `tests/native_turns.rs`） | 纯 Rust `NativeLoop` 4 协议流式对话、上下文归因、写后禁跨号锁死与工具执行环 | 生产代码超过 `780` 行时拆出 `native_loop/{mod,turn_exec,tools}.rs` |
| `crates/os-scheduler/src/qa_gate.rs` | `24.8 KB` / `670` 行 | `530` 生产 + `140` 内联测试 | 6 项视频 Auto-QA Rubric 评分、证据完整性校验与人工升级判定 | 接入 Code/Research 等非视频多工作室 Rubric 时拆为 `qa_gate/{mod,video,code,tests}.rs` |
| `crates/studio-video-bridge/src/render_jobs.rs` | `24.1 KB` / `673` 行 | `471` 生产 + `202` 内联测试 | `RenderQueue` 排队、`RenderGate(1..=2)` 并发限流与 staging 原子发布 | 生产代码超过 `650` 行或接入远端渲染节点时拆为 `render_jobs/{mod,queue,publish,tests}.rs` |
| `crates/os-app/src/dto.rs` | `24.8 KB` / `903` 行 | `903` 生产（纯前后端契约结构体） | 69 条 IPC 与 5 层配置共享 DTO / Serde 定义（含 `BootstrapState.recent_media_jobs`、`MediaJobStatus` 等，与 `IPC_CONTRACT.md` 100% 对齐） | 超过 `1,000` 行时按域拆为 `dto/{mod,org,pool,telemetry,studio}.rs` |
| `apps/desktop/src-tauri/src/commands.rs` | `20.3 KB` / `743` 行 | `680` 生产 + `63` 内联测试 | 69 条 Tauri `#[tauri::command]` 薄转发壳层 | 超过 `900` 行时按 `IPC_CONTRACT.md` 分组拆为 `commands/{mod,core,org,platform}.rs` |

*(注：另有 `apps/desktop/src-tauri/src/lib.rs` `23.6 KB` 实为 `270` 行生产 + `365` 行测试、`os-runtime/src/cli_orchestrator/launch.rs` `22.9 KB` 实为 `28` 行生产 + `644` 行测试、`studio-video/src/project/trash.rs` `21.7 KB` 实为 `9` 行生产 + `626` 行测试、`os-runtime/src/mcp_http.rs` `21.5 KB` 实为 `55` 行生产 + `557` 行测试，均属内联测试占比极高的薄生产模块。)*

### 3.2 前端次级模块边界台账

| 文件路径 | 磁盘大小 / 总行数 | 当前内聚职责边界 | 显式拆分触发条件 |
| :--- | :---: | :--- | :--- |
| `apps/web/src/shell/Composer.tsx` | `29.9 KB` / `861` 行 | 统一底栏 `Composer`（`[+]` 排队、`[组合配置 Hub ▾]`、`[主控引擎·模型 ▾]`、`[强度/基线 ▾]` 快切浮窗） | 超过 `950` 行时拆出 `ComposerPopovers.tsx` |
| `apps/web/src/studios/video/canvas/useCanvasGestures.ts` | `29.6 KB` / `869` 行 | 画布框选、边缘自动漫游、边/中线吸附、8 向缩放与连线拖拽状态机 | 新增多选对齐/分布工具时，抽离纯几何算法 `canvasSnapMath.ts` |
| `apps/web/src/app/hooks/threadStreamingReducer.ts` | `28.5 KB` / `847` 行 | 自 `useThreadStreaming.ts` 抽离的纯函数 `RuntimeEvent` 归约器与消息/排队状态转移 | 超过 `950` 行时按 `streamEventReducer.ts` 与 `turnAckReconciler.ts` 二次拆分 |
| `apps/web/src/studios/video/director/MultiTrackTimeline.tsx` | `28.1 KB` / `786` 行 | 时间线标尺拖洗、轨道头、`150px` 拖拽调整与片段分割/移动 | 超过 `850` 行时拆出 `TimelineRuler.tsx` 与 `TimelineTrackRow.tsx` |
| `apps/web/src/studios/video/editors/VoiceStudioEditor.tsx` | `27.6 KB` / `733` 行 | 逐句配音编辑器、音色绑定、真实 TTS 合成与 Canvas2D 波形试听渲染 | 超过 `800` 行或波形交互扩展时，抽离 `VoiceWaveformCanvas.tsx` |
| `apps/web/src/lib/bridge/core.ts` | `27.4 KB` / `837` 行 | 核心 IPC（`#1–#33`、`#54–#57`）与 `invokeKernel` / `convertFileSrc` / 预览同构回退 | 超过 `950` 行时将预览同构回退逻辑拆出 `corePreviewFallback.ts` |
| `apps/web/src/lib/bridge/platform.ts` | `26.3 KB` / `709` 行 | Group A–D 20 条 IPC 桥接包装 + 无内核同构预览内存存储 | 新增 Phase 3+ 领域命令或预览存储超过 `350` 行时，拆出 `platformPreviewStore.ts` |
| `apps/web/src/studios/code/CodeStudioStage.tsx` | `25.7 KB` / `761` 行 | Code 视窗 `WorkspaceViewRegistry` 注册（`leftSlot`/`rightSlot`/`overviewSummary`）、行内审批/浏览器/托盘协调 | 超过 `850` 行时将 `leftSlot` 分支树渲染拆入 `CodeLeftRailTree.tsx` |
| `apps/web/src/shell/right-rail/QuotaPane.tsx` | `25.4 KB` / `648` 行 | 20 点额度健康条、自动唤醒与 `10×3` `.cy-stage` / `.cy-drill` 原地展开（供 `agy-lens` 浮层挂载） | 超过 `750` 行时拆出 `QuotaCycleMatrix.tsx` |
| `apps/web/src/studios/video/ports/tauriVideoPort.ts` | `22.7 KB` / `723` 行 | Tauri Video Studio 适配器（`studioCallTool`、`vw_synthesize_voice`、`vw_generate_image`/`video`、`listRecentMediaJobs` 与 `convertFileSrc`） | 超过 `850` 行时将媒体生成/配音方法拆出 `tauriVideoMediaOps.ts` |
| `apps/web/src/contracts/os.ts` | `21.7 KB` / `915` 行 | 全仓 TypeScript 核心领域模型、5 层配置与 69 IPC 契约类型定义（纯类型无运行时逻辑） | 超过 `1,100` 行时按 `contracts/{org,pool,runtime}.ts` 分域导出 |

### 3.3 模块与测试统一内聚体量标准（Module & Test Cohesive Sizing Standard · v2.2.0）

> 生产模块与测试/E2E 套件**同标准适用**，不存在纯测试豁免：任何一个源码文件（含 `tests.rs`、`*_tests.rs`、`tests/*.rs`、`apps/web/tests/*`、`apps/web/e2e/*.spec.ts`）都必须满足同一套内聚体量纪律。

1. **统一体量阈值**：单一文件目标体量 `300–600` 行；超过 `800` 行必须主动拆分；`1,000` 行为硬性上限（Rust 生产代码、内联测试、前端模块与测试套件一视同仁）。超过 `600` 行即视为拆分预警，禁止继续增长。
2. **内聚拆分边界**：拆分必须沿真实内聚边界进行——按业务域、状态机或契约（IPC/DTO/协议）边界切分，产出语义完整子模块；严禁按行数机械均分或按任务轮次命名。
3. **禁止轮次式命名与尾部无限追加**：严禁 `tests_round1.rs`、`step-c1-*.ts` 等按开发轮次/步骤命名的文件；严禁向既有单体 `tests.rs` 无限尾部追加用例——新增行为域必须新建按域命名的测试文件（如 `org_and_migration.rs`、`router/tests.rs`）或迁移至既有同域套件。
4. **辅助代码复用与去重**：优先复用同 Crate/测试套件本地的 helper（fixture 构造器、mock 驱动、临时目录工具），合并冗余 setup/teardown；去重合并严禁丢失任何行为断言——每一条既有断言（含错误路径、边界值与 fail-closed 语义）在重组后必须原样保留并通过。

---

## 4. 不可协商的退出门槛（Exit Gates）

1. **零 `@deepseek-ai/*` / `cordis`**：外部 CLI 调度统一走 `os-runtime` 的 ACP / Codex / DSH 协议适配与 `ManagedPoolRouter`。
2. **零本地反代 / 零端口**：Track A / `Adaptive` 进程内直连官方 API；Track B 隔离各 CLI Home；视频导出为一次性 stdio NDJSON `remotion-runner.ts` 子进程，无常驻控制监听端口。
3. **账本与遥测零篡改**：`output_tokens` 与 `reasoning_tokens` 严格分列，`dedupe_key` 数据库级防重，Render 终态通过 `MediaJobRecorder` 落盘 `telemetry_media_jobs`。
4. **用户项目目录 100% 纯净**：绝对不在用户项目根目录下创建 `.meridian/`、`.vw/` 或临时 staging 文件；`data_dir` 与已注册工作区根目录严格互不包含，Trash 元数据与渲染暂存区全部落在宿主 `data_dir`。
5. **Ambiguous 状态默认闭锁**：遇到 `ambiguous` 或已发生实际写入的错误时绝不自动切换账号/端点重试，必须通过触发员工视窗内的行内 `attention_queue` 卡片人工确认后解锁。
