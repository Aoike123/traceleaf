# Meridian OS 全仓模块拓扑与边界台账

> **核心定位**：Meridian 是个人 AI 公司 OS 的宿主与运行时内核，由根 Cargo Workspace 统一管理的 **14 个模块化 Rust Crate + 按需单次 Remotion 渲染 Runner + 模块化 React/Tauri v2 D65 暗房前端**构成，所有持久化状态落盘于宿主受控 `data_dir` 下的本地 SQLite 与加密凭据库。

## 1. Rust 后端 14-Crate 分层与子模块拓扑

| 层 | Crate / 路径 | 最终拆分子模块与核心职责 |
| :--- | :--- | :--- |
| **共享底座** | [`crates/os-core`](../../crates/os-core) | `id.rs`、`time.rs`、`path_guard.rs`、`redaction.rs`（`RedactionDfa` 跨分片脱敏）、`vault.rs`（`CredentialVault` / `FileCredentialVault` 跨平台加密凭据落盘与 `MemoryCredentialVault`）；`process/`（`mod.rs`、`streams.rs`、`sync_tree.rs`、`async_tree.rs`、`windows_job.rs` 跨平台进程树回收）。 |
| **持久化层** | [`crates/os-db`](../../crates/os-db) | **单源单仓 Schema 与 4 个幂等迁移**（`0001_schema.sql`、`0002_seed_defaults.sql`、`0003_assets_browser_guardrails.sql`、`0004_pool_strategies_and_turn_recovery.sql`）；`lib.rs`、`catalog.rs`、`governance.rs`、`json.rs`、`ledger.rs`、`mcn.rs`、`playbooks.rs`、`records.rs`、`threads.rs` 与唤醒通知（`subscribe_attention_wakeup`）。 |
| **算力与账本** | [`crates/os-pool`](../../crates/os-pool)<br>[`crates/os-telemetry`](../../crates/os-telemetry) | `os-pool`：`autowake.rs`、`quota.rs`、`registry.rs`、`pool_db/`（`mod.rs`、`endpoints.rs`、`strategies.rs`、`ambiguities.rs`、`codec.rs`）、`router/`（`mod.rs` `ManagedPoolRouter`、`breakers.rs`、`endpoint_state.rs`、`health.rs`、`outcomes.rs`、`selection.rs`），支持 5 种持久化路由策略与 `ambiguous` 闭锁熔断。<br>`os-telemetry`：`context.rs`（100 点上下文归因）、`calibration/`（`ridge.rs`、`weights.rs` LOOCV 校准）、`pricing/`（`models.rs` 分层定价）、`quota/`（`activity.rs`、`segments.rs` `CycleDrill`）、`store/`（`attribution.rs` 按 `dedupe_key` 去重与 `output_tokens`/`reasoning_tokens` 严格分列）。 |
| **治理与调度** | [`crates/os-governance`](../../crates/os-governance)<br>[`crates/os-scheduler`](../../crates/os-scheduler) | `os-governance`：`attention.rs`、`budget.rs`、`lease.rs`、`playbooks.rs`、`roles.rs`、`route.rs`、`sop/`（`diff.rs`）、`workflow/`（`gates.rs`）。<br>`os-scheduler`：`canary.rs`、`cron.rs`、`head_loop.rs`、`qa_gate.rs`、`tickets.rs`、`sqlite/`（`digest.rs`、`qa.rs`、`tickets.rs`）。 |
| **插件契约** | [`crates/os-studio-sdk`](../../crates/os-studio-sdk) | `lib.rs`：极薄 `StudioPlugin` trait、`StudioRegistry` 有序注册中心（含 `shutdown_all`）、`ToolResult.workspace_released` 与共享 JSON Schema 校验 `validate_tool_arguments`。 |
| **执行内核** | [`crates/os-runtime`](../../crates/os-runtime) | 严格遵守单向 DAG（`Cargo.toml` 零 `studio-*` 依赖，含 `[dev-dependencies]` 均已解耦为内置 mock）。包含 `cli_orchestrator/`（`acp.rs`、`codex.rs`、`driver.rs`、`dsh.rs`、`launch.rs`）、`native_loop.rs`、`scoped_mcp.rs`、`mcp_http.rs`、`delegation.rs`、`guardrails.rs`、`redaction.rs`、`sse.rs`、`wire.rs`、`context.rs`，以及 `runtime/`（`mod.rs` `AgentRuntimeImpl`、`config.rs`、`workspace.rs`、`turn.rs`、`thread_cache.rs`、`worker.rs`、`attachments.rs`、`persistence.rs`）。 |
| **工作室域** | [`crates/studio-code`](../../crates/studio-code)<br>[`crates/studio-video`](../../crates/studio-video)<br>[`crates/studio-video-drivers`](../../crates/studio-video-drivers)<br>[`crates/studio-video-bridge`](../../crates/studio-video-bridge)<br>[`workers/video-node`](../../workers/video-node) | `studio-code`：`diff/`（`parse.rs`）、`plugin/`（`mod.rs` `CodeStudio`、`shell_calls.rs`、`dispatch.rs`、`context.rs`）、`worktree/`（`mod.rs`、`types.rs`、`supervisor.rs`、`merge.rs`、`hidden_scan.rs`）、`pty.rs`、`git.rs`、`path_guard.rs`。<br>`studio-video`：`project/`（`annotations/anchors.rs`、`groups.rs`、`lineage/freshness.rs`、`nodetypes/builtins.rs`、`plan_normalize.rs`、`store.rs`、`trace.rs`、`trash/{cursor,payload}.rs`）、`tools/`（`composition.rs`、`file_ops.rs`、`legacy_importer/publish.rs`、`node_io.rs`、`path_guard/verified.rs`、`qa_probe.rs`、`scanner.rs`、`storage.rs`、`voice.rs`）。<br>`studio-video-drivers`：`http.rs`、`profiles.rs`、`transform.rs`、`drivers/`（10+ 媒体驱动与 `runner.rs`）。<br>`studio-video-bridge`：`native.rs`、`plugin.rs`、`protocol/payloads.rs`、`render_gate.rs`、`render_jobs.rs`、`runner.rs`、`tools/`（`catalog.rs`、`leases.rs`、`validation.rs`、`wire.rs`）、`verification/`（`golden.rs`、`one_shot.rs`、`zero_node.rs`）。<br>`workers/video-node`：一次性 stdio NDJSON `src/remotion-runner.ts`（`RENDER_PROTOCOL_VERSION = 1`）、`render-queue.ts`、`path-guard.ts`、`protocol.ts`、`src/host/export/remotion/{entry.tsx,runtime.ts}` 及保留创意资产 `nodes/`。 |
| **应用门面** | [`crates/os-app`](../../crates/os-app) | 与宿主解耦的组合根 `MeridianApp`（`lib.rs`、`dto.rs`、`error.rs`、`leases.rs`、`delegation.rs`、`cleanup_service.rs`、`guardrails_service.rs`、`methods_service.rs`、`tool_service.rs`、`turn_service.rs`）；`browser_service.rs`（含可插拔 `BrowserDriver` trait 与 `HostChromiumBrowserDriver`）；`assets/`（`mod.rs`、`apply.rs`、`catalog.rs`、`dir_pin.rs`）；`catalog/`（`mod.rs`、`endpoints.rs`、`render.rs`、`role_routes.rs`、`telemetry.rs`、`workspace.rs` 强制校验 `data_dir`/工作区互不包含）；`governance/`（`mod.rs`、`attention.rs`、`bindings.rs`、`mcn.rs`、`playbooks/`）。 |
| **桌面壳层** | [`apps/desktop/src-tauri`](../../apps/desktop/src-tauri) | `main.rs`、`lib.rs`（注册 53 条 IPC 命令与 4 个 `os://*` 事件，异步 `forward_runtime_events` 通过防抖合并遥测任务解耦广播通道与 SQLite 锁）、`commands.rs`（+ `commands/ipc_tests.rs`）、`state.rs`（严格解析 `MERIDIAN_DATA_DIR` / `app_data_dir` / OS 用户应用数据目录，零 `.meridian-data` CWD 回退）。 |

---

## 2. React 前端模块拓扑（`apps/web/src` 与质量门禁）

| 域 | 路径 | 模块划分与职责 |
| :--- | :--- | :--- |
| **D65 令牌与样式** | `apps/web/src/design/` | `tokens.css`（全站唯一色值与字阶/圆角真源）、`base.css`、`shell.css`、`stages.css`、`studios.css`、`telemetry.css`、`video-canvas.css`、`video-director.css`、`video-editors.css`（已按画布/导演台/编辑器拆分子表并清零 `.mvw-*`、`.vw-topbar*` 与散落 Hex）。 |
| **应用外壳与 Hook** | `apps/web/src/app/` | `WorkbenchContext.tsx`、`CenterStageRouter.tsx`、`spaces.ts`、`useDerivedTelemetry.ts`、`useLocalPreference.ts`、`useTauriKernelSync.ts`、`useWorkbenchActions.ts`；`contexts/`（`KernelSessionContext.tsx`、`OperationsCatalogContext.tsx`、`ShellNavigationContext.tsx`、`VideoWorkspaceContext.tsx`）；`hooks/`（`useApprovalAndPoolActions.ts`、`useThreadStreaming.ts`、`useWorkspaceCatalogSync.ts`）。 |
| **唯一 IPC 桥接层** | `apps/web/src/lib/bridge/` | `index.ts`、`core.ts`、`platform.ts`、`playbooks.ts`、`video.ts`、`types.ts`、`attention-cards.ts`、`telemetry.ts`、`telemetry-history.ts`；全仓唯一允许访问 `window.__TAURI_INTERNALS__` 与 `invokeKernel` 的模块，统一封装 `forkThread`、`studioCallTool`、`convertFileSrc` 与 `UpsertPoolEndpointRequest.secret`。 |
| **外壳与右栏仪器** | `apps/web/src/shell/` | `TitleBar.tsx`、`LeftRail.tsx`（平铺视频项目行 + 可折叠代码 Worktree 树）、`RightTelemetryRail.tsx`、`CommandPalette.tsx`、`Composer.tsx`、`InlineBrowserCard.tsx`、`DarkroomSelect.tsx`、`ActivityLogBar.tsx`、`PlaybookSteps.tsx`、`Icons.tsx`；`right-rail/`（`LivePane.tsx`、`OverviewPane.tsx`、`QuotaPane.tsx` `.cy-stage` 零跳动下钻、`DirectorAssistantPane.tsx`、`VideoNodeInspectorPane.tsx`、`RunAttributionBar.tsx`、`RightSheetContainer.tsx`、`formatters.ts`、`history/{HistoryPane,HistoryStatsSummary,HistoryActivitySection,HistoryCleanupSubview}.tsx`）。 |
| **8 大工作空间舞台** | `apps/web/src/stages/`<br>`apps/web/src/studios/` | `stages/ceo/`（`CeoInboxStage`、`ApprovalQueueSection`、`CeoRunningTasksList`、`AccountMatrixPane`、`DepartmentReportPane`）；`stages/assets/`（`AssetHubStage`、`AssetDetail`、`AssetForm`、`assetFields`）；`stages/workshop/`（`WorkshopStage`、`MethodForm`、`LegacySkillsDrawer`、`methodFields`）；`stages/strategy/`（`StrategyStage`、`RoleRoutingPanel`、`GuardrailsPanel`）；`stages/engines/`（`EnginesStage`、`AddServiceDrawer`、`PoolEndpointsList`、`MediaTtsProvidersPane`、`cliPresets`）；`stages/settings/`（`SettingsStage`）；<br>`studios/code/`（`CodeStudioStage`、`CodeConversationStream`、`CodeDockPanels`、`CodeLaunchBar`、`useCodeWorktreeState`、`ports/codeStudioPort`）；<br>`studios/video/`（`VideoStudioStage`、`canvas/{InfiniteCanvas,useCanvasGestures,CanvasNodeCard,NodeCardPreview,CanvasHudAndPopovers,CanvasAnnotations,CanvasEdges,GroupFrame}`、`director/{DirectorStage,MonitorViewport,MultiTrackTimeline,ExportDialog,ProductImpactDialog,audioMixer}`、`editors/{NodeDocumentModal,VoiceStudioEditor}`、`components/{FloatingEditor,OpticalCueStrip,OverlayPortal}`、`panels/WorkspaceFileTree`、`ports/{videoStudioPort,tauriVideoPort,previewVideoPort,unconnectedVideoPort,videoPortShared}`、`state/{useVideoWorkspace,workspaceSaveQueue,useCanvasDocumentActions,useDirectorBridgeSync}`）。 |
| **自动化门禁与测试** | `apps/web/scripts/`<br>`apps/web/tests/`<br>`apps/web/e2e/` | `scripts/check-ui-feel.mjs`（拦截非 `tokens.css` Hex、布局属性过渡、`invokeKernel`/`__TAURI_INTERNALS__` 越界、原生 `<select>`/`<dialog>`、`.vw-topbar`、`border-left` 竖条、全大写眉标）；`tests/`（`bridge-ipc`、`canvas-motion`、`playbook-resolver`、`telemetry-math`、`workbench-structure`）；`e2e/`（`feel-guardrails.spec.ts`、`a11y-keyboard.spec.ts` + `@axe-core/playwright` WCAG 2.2 AA 全空间扫描）。 |

---

## 3. 次级模块边界台账与未来拆分阈值（Secondary Module Ledger）

> 下表盘点前后端已拆分架构之外留存的 **24–34 KB 次级单文件**（不含纯测试文件如 `crates/os-app/src/tests.rs`、`ipc_tests.rs`、`cli_sessions.rs`），明确区分**Rust 生产代码 vs 内联 `#[cfg(test)]` 体积**、内聚边界及未来触发二次拆分的客观阈值。

### 3.1 Rust 次级模块边界台账

| 文件路径 | 磁盘大小 / 总行数 | 生产行 vs `#[cfg(test)]` | 当前内聚职责边界 | 显式拆分触发条件 |
| :--- | :---: | :---: | :--- | :--- |
| `crates/studio-code/src/pty.rs` | `27.4 KB` / `865` 行 | `863` 生产 / 外置 `pty/tests.rs` | 嵌入式伪终端进程组创建、尺寸同步、有界缓冲读取与关闭清理 | 生产代码超过 `1,000` 行，或拆分 Windows ConPTY 与 Unix PTY 双后端时拆为 `pty/{mod,conpty,unix,sessions}.rs` |
| `crates/os-app/src/browser_service.rs` | `25.5 KB` / `687` 行 | `687` 生产（单测在 `os-app/src/tests.rs`） | `BrowserDriver` trait、`HostChromiumBrowserDriver` 无头导航/截帧与 `browser_sessions` 持久化 | 新增双向 CDP 输入转发或 DOM 实时检查协议时拆为 `browser/{mod,driver,chromium,session}.rs` |
| `crates/os-app/src/leases.rs` | `25.4 KB` / `719` 行 | `559` 生产 + `160` 内联测试 | `StudioLeases`、`HeldWrites` 与租约心跳续期 RAII 守卫 | 生产代码超过 `750` 行或测试扩充时将内联测试迁至 `leases/tests.rs` |
| `crates/os-scheduler/src/qa_gate.rs` | `24.8 KB` / `670` 行 | `530` 生产 + `140` 内联测试 | 6 项视频 Auto-QA Rubric 评分、证据完整性校验与 CEO 升级判定 | 接入 Code/Research 等非视频多工作室 Rubric 时拆为 `qa_gate/{mod,video,code,tests}.rs` |
| `crates/studio-video-bridge/src/render_jobs.rs` | `24.1 KB` / `673` 行 | `471` 生产 + `202` 内联测试 | `RenderQueue` 排队、`RenderGate(1..=2)` 并发限流与 staging 原子发布 | 生产代码超过 `650` 行或接入远端渲染节点时拆为 `render_jobs/{mod,queue,publish,tests}.rs` |
| `crates/os-runtime/src/runtime/worker.rs` | `23.8 KB` / `571` 行 | `571` 生产 | 单线程 actor 轮次消费、超时宽限与 `FinishedTurn::persist` 队列推进 | 超过 `750` 行时拆为 `worker/{mod,execute,finalize}.rs` |
| `crates/os-runtime/src/delegation.rs` | `22.6 KB` / `670` 行 | `670` 生产 | 子线程派发、父级取消传播与受控等待汇总 | 超过 `800` 行或新增跨部门委托策略时拆为 `delegation/{mod,dispatch,await_turn}.rs` |

*(注：另有 `os-runtime/src/cli_orchestrator/launch.rs` `22.2 KB` 实为 `28` 行生产 + `636` 行测试、`studio-video/src/project/trash.rs` `21.7 KB` 实为 `9` 行生产 + `626` 行测试、`os-runtime/src/mcp_http.rs` `21.5 KB` 实为 `55` 行生产 + `557` 行测试，均属内联测试占比极高的薄生产模块。)*

### 3.2 前端次级模块边界台账

| 文件路径 | 磁盘大小 / 总行数 | 当前内聚职责边界 | 显式拆分触发条件 |
| :--- | :---: | :--- | :--- |
| `apps/web/src/app/hooks/useThreadStreaming.ts` | `33.8 KB` / `967` 行 | `RuntimeEvent` 流式增量归约、`worked-blocks` 状态聚合与顺序排队持久化 | 超过 `1,100` 行或需在单元测试中独立复用事件归约器时，抽离纯函数 `threadStreamingReducer.ts` |
| `apps/web/src/lib/bridge/platform.ts` | `26.3 KB` / `709` 行 | Group A–D 20 条 IPC 桥接包装 + 无内核同构预览内存存储 | 新增 Phase 3+ 领域命令或预览存储超过 `350` 行时，拆出 `platformPreviewStore.ts` |
| `apps/web/src/studios/video/editors/VoiceStudioEditor.tsx` | `25.8 KB` / `686` 行 | 逐句配音编辑器、音色绑定与 Canvas2D 波形试听渲染 | 超过 `750` 行或波形交互扩展时，抽离 `VoiceWaveformCanvas.tsx` |
| `apps/web/src/studios/video/canvas/useCanvasGestures.ts` | `25.7 KB` / `760` 行 | 画布框选、边缘自动漫游、边/中线吸附、8 向缩放与连线拖拽状态机 | 新增多选对齐/分布工具时，抽离纯几何算法 `canvasSnapMath.ts` |
| `apps/web/src/studios/video/director/MultiTrackTimeline.tsx` | `25.5 KB` / `714` 行 | 时间线标尺拖洗、轨道头、`150px` 拖拽调整与片段分割/移动 | 超过 `800` 行时拆出 `TimelineRuler.tsx` 与 `TimelineTrackRow.tsx` |
| `apps/web/src/shell/right-rail/QuotaPane.tsx` | `25.3 KB` / `644` 行 | 20 点额度健康条、自动唤醒与 `10×3` `.cy-stage` / `.cy-drill` 原地展开 | 超过 `750` 行时拆出 `QuotaCycleMatrix.tsx` |
| `apps/web/src/app/useTauriKernelSync.ts` | `24.9 KB` / `726` 行 | 启动水合、`os://*` 事件订阅与 `ThreadHistoryView` 消息转换 | 超过 `800` 行时抽离纯转换函数 `kernelMessageMapper.ts` |

---

## 4. 不可协商的退出门槛（Exit Gates）

1. **零 `@deepseek-ai/*` / `cordis`**：外部 CLI 调度统一走 `os-runtime` 的 ACP / Codex / DSH 协议适配与 `ManagedPoolRouter`。
2. **零本地反代 / 零端口**：Track A 进程内直连官方 API；Track B 隔离各 CLI Home；视频导出为一次性 stdio NDJSON `remotion-runner.ts` 子进程，无常驻控制监听端口。
3. **账本与遥测零篡改**：`output_tokens` 与 `reasoning_tokens` 严格分列，`dedupe_key` 数据库级防重，Render 终态通过 `MediaJobRecorder` 落盘 `telemetry_media_jobs`。
4. **用户项目目录 100% 纯净**：绝对不在用户项目根目录下创建 `.meridian/`、`.vw/` 或临时 staging 文件；`data_dir` 与已注册工作区根目录严格互不包含，Trash 元数据与渲染暂存区全部落在宿主 `data_dir`。
5. **Ambiguous 状态默认闭锁**：遇到 `ambiguous` 或已发生实际写入的错误时绝不自动切换账号/端点重试，必须通过 CEO Inbox 人工确认后解锁。
