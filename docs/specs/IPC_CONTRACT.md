# Meridian 净室前后端通信契约（IPC_CONTRACT）

> 状态：FROZEN（Phase 0 对齐更新 · 对应 Constitution v1.2.1）  
> 基线核查：对照 `apps/desktop/src-tauri/src/{lib.rs,commands.rs}`、`crates/os-app/src/dto.rs`、`crates/os-runtime/src/lib.rs`、`crates/os-db/migrations/0001..0004` 与 `apps/web/src/lib/bridge/` 全部 **53 条** 已注册 Tauri IPC 命令、**4 个** `os://*` 事件通道及 **4 个** SQLite 迁移文件实现 100% 三方对齐。

---

## 一、基础与治理 IPC（33 条核心命令）

> 注：`commands.rs` 中 Rust 蛇形参数经 Tauri IPC 自动映射为前端 `camelCase` 键（结构体包装参数 `request`/`spec`/`input`/`message`/`route`/`guardrails`/`ctx`/`call` 保持 serde 字段定义；`evaluate_qa_gate` 直接从 Invoke JSON 根对象反序列化 `EvaluateQaRequest`，支持 `camelCase` 别名）。

- **引导、注意力队列与调度（8 条）**：
  1. `get_bootstrap_state() -> BootstrapState`
  2. `list_attention_queue(include_resolved: Option<bool>) -> Vec<AttentionItem>`
  3. `resolve_attention_item(id: String, resolution: Value) -> AttentionItem`
  4. `list_dept_tickets() -> Vec<TicketView>`
  5. `evaluate_qa_gate(request: EvaluateQaRequest) -> QaReportView`
  6. `list_ceo_digest() -> Vec<DepartmentDigest>`
  7. `list_accounts() -> Vec<AccountView>`
  8. `set_account_circuit_breaker(account_id: String, frozen: bool) -> AccountView`
- **引擎池、路由策略与角色分工（8 条）**：
  9. `list_pool_endpoints() -> Vec<PoolEndpointView>`
  10. `list_pool_strategies() -> HashMap<String, RoutingStrategy>`
  11. `set_pool_strategy(pool_id: String, strategy: RoutingStrategy) -> HashMap<String, RoutingStrategy>`
  12. `list_cli_driver_presets() -> Vec<CliDriverPresetView>`
  13. `upsert_pool_endpoint(request: UpsertPoolEndpointRequest) -> PoolEndpointView`
  14. `toggle_pool_endpoint(id: String, enabled: bool) -> PoolEndpointView`
  15. `list_role_routes() -> Vec<RoleRouteView>`
  16. `set_role_route(route: SetRoleRouteRequest) -> RoleRouteView`
- **岗位档位、做法版本与剧本运行（6 条）**：
  17. `list_role_profiles() -> Vec<ProfileTier>`
  18. `list_unified_methods() -> Vec<UnifiedMethod>`
  19. `resolve_role_binding(request: ResolveRoleRequest) -> ResolvedBinding`
  20. `request_method_change(method_id: String, action: RolloutAction, version: i64) -> AttentionItem`
  21. `launch_playbook_run(request: PlaybookLaunchRequest) -> PlaybookRun`
  22. `set_run_tier(run_id: String, role_id: String, tier: Option<String>) -> PlaybookRun`
- **对话树、分支控制与工作区注册（8 条）**：
  23. `create_thread(spec: CreateThreadSpec) -> ThreadHandle`
  24. `fork_thread(thread_id: String, from_node_id: String, title: Option<String>) -> ThreadHandle`
  25. `send_turn(thread_id: String, input: TurnInput) -> SendTurnResult`
  26. `steer_turn(thread_id: String, message: SteerMessage) -> ()`
  27. `cancel_turn(thread_id: String) -> ()`
  28. `list_thread_nodes(thread_id: String) -> ThreadHistoryView`
  29. `switch_branch(thread_id: String, leaf_node_id: String) -> ThreadSummary`
  30. `register_workspace(studio_id: String, root_path: String, display_name: Option<String>) -> WorkspaceSummary`
- **工作室工具、渲染队列与遥测总览（3 条）**：
  31. `studio_call_tool(studio_id: String, ctx: StudioSessionCtx, call: ToolCall) -> ToolResult`
  32. `cancel_queued_render(id: String) -> Vec<RenderJobView>`
  33. `get_telemetry_overview(thread_id: Option<String>) -> TelemetryOverview`

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingStrategy {
    #[default]
    StickyPriority,
    MostRemaining,
    ExpiringSoon,
    WeightedRoundRobin,
    LowestLatency,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertPoolEndpointRequest {
    pub id: String,
    pub pool_id: String,
    pub endpoint_kind: EndpointKind,
    #[serde(default)]
    pub credential_ref: String,
    #[serde(default)]
    pub models: Vec<String>,
    pub weight: Option<u32>,
    pub max_concurrency: Option<u32>,
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing)]
    pub secret: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PoolEndpointView {
    #[serde(flatten)]
    pub endpoint: PoolEndpoint,
    pub cooldown_until_ms: Option<i64>,
    pub cooldown_reason: Option<String>,
    pub auth_invalid_at_ms: Option<i64>,
}
```

> **前端桥接齐平注记（Phase 2B 修复项）**：后端 `crates/os-app/src/dto.rs:82-96` 已定义 `UpsertPoolEndpointRequest.secret: Option<String>`（仅写入 `CredentialVault`，`skip_serializing` 永不回传前端），前端 `apps/web/src/lib/bridge/{types.ts,core.ts}` 必须同步保留并透传 `secret?: string`；目前全仓仅注册以上 53 条命令（端点编辑/密钥轮换复用 `upsert_pool_endpoint`，若后续 Phase 2A 新增端点删除或连通性探测命令，必须先按 `CONSTITUTION.md` §4.2 同步注册至本契约）。

---

## 二、Phase 2 净室新增契约（4 组领域能力，20 条 IPC）

> 存储迁移清单（`crates/os-db/migrations/` 共 4 个幂等迁移，禁止修改已落盘历史迁移）：
> - `0001_schema.sql`：核心 13+ 张表与基础视图
> - `0002_seed_defaults.sql`：默认角色档位与内置做法种子
> - `0003_assets_browser_guardrails.sql`：`global_assets`、`execution_guardrails`、`archived_sop_methods`、`browser_sessions`
> - `0004_pool_strategies_and_turn_recovery.sql`：`pool_strategies`（持久化的流量池路由策略表）

### Group A · 全局片库（AssetHub）与跨项目复用（5 条）

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlobalAssetCategory {
    Template,
    Voice,
    Media,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GlobalAssetRecord {
    pub id: String,
    pub category: GlobalAssetCategory, // template | voice | media
    pub pack: String,                  // composition | voice | media
    pub title: String,
    pub summary: String,
    pub source_rel_path: Option<String>,
    pub preview_url: Option<String>,
    pub tags: Vec<String>,
    pub duration_sec: Option<f64>,
    pub metadata_json: serde_json::Value,
    pub trashed: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ListGlobalAssetsQuery {
    pub category: Option<GlobalAssetCategory>,
    pub search: Option<String>,
    pub include_trashed: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertGlobalAssetRequest {
    pub id: Option<String>,
    pub category: GlobalAssetCategory,
    pub pack: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    pub source_rel_path: Option<String>,
    pub preview_url: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub duration_sec: Option<f64>,
    pub metadata_json: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ApplyAssetResult {
    pub asset_id: String,
    pub workspace_id: String,
    pub target_rel_path: String,
}
```

Tauri Commands（34–38）：
34. `list_global_assets(query: Option<ListGlobalAssetsQuery>) -> Vec<GlobalAssetRecord>`
35. `upsert_global_asset(request: UpsertGlobalAssetRequest) -> GlobalAssetRecord`
36. `trash_global_asset(asset_id: String, permanent: Option<bool>) -> ()`
37. `restore_global_asset(asset_id: String) -> GlobalAssetRecord`
38. `apply_asset_to_project(asset_id: String, workspace_id: String) -> ApplyAssetResult`（在工作区存在物理目录时将源资产或生成的结构清单安全写入工作区，返回工作区内相对路径）

---

### Group B · 做法库 CRUD、项目绑定与全局执行护栏（6 条）

```rust
#[derive(Clone, Debug, Deserialize)]
pub struct UpsertUnifiedMethodRequest {
    pub id: Option<String>,
    pub scope: String, // "video" | "code" | "general"
    pub title: String,
    pub summary: Option<String>,
    pub steps_json: serde_json::Value,
    pub gates_json: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectMethodBinding {
    pub workspace_id: String,
    pub method_id: Option<String>, // None => 自由创作
    pub method_version: Option<i64>,
    pub active_phase: Option<String>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserPolicy {
    OnDemand,
    Always,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentPolicy {
    Auto,
    Always,
    Off,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExecutionGuardrails {
    pub browser_policy: BrowserPolicy,
    pub subagent_policy: SubagentPolicy,
    pub timeout_seconds: u32,
    pub codex_network_access: bool,
    pub auto_substitute: bool,
    pub execution_baseline: String,
    pub updated_at_ms: i64,
}
```

Tauri Commands（39–44）：
39. `upsert_unified_method(request: UpsertUnifiedMethodRequest) -> UnifiedMethod`
40. `delete_unified_method(method_id: String) -> ()`
41. `get_project_method_binding(workspace_id: String) -> ProjectMethodBinding`
42. `bind_project_method(workspace_id: String, method_id: Option<String>) -> ProjectMethodBinding`
43. `get_execution_guardrails() -> ExecutionGuardrails`
44. `update_execution_guardrails(guardrails: ExecutionGuardrails) -> ExecutionGuardrails`

---

### Group C · 流内浏览器协作会话（与 Thread / Run 同生命周期，6 条）

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserMode {
    Agent,
    HumanTakeover,
    PausedHandoff,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserCursorState {
    pub x: f64,
    pub y: f64,
    pub action: String, // "move" | "click" | "type" | "scroll"
    pub label: String,
    pub thinking: bool,
    pub ts_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserPendingApproval {
    pub approval_id: String,
    pub reason: String,
    pub target_url: String,
    pub waited_ms: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserSessionSnapshot {
    pub session_id: String,
    pub thread_id: String,
    pub mode: BrowserMode,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub visible: bool,
    pub interactive: bool,
    pub handoff_reason: Option<String>,
    pub frame_data_url: Option<String>,
    pub frame_width: u32,
    pub frame_height: u32,
    pub cursor: Option<BrowserCursorState>,
    pub pending_approval: Option<BrowserPendingApproval>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserCaptureResult {
    pub summary: String,
    pub image_path: String,
    pub url: String,
    pub width: u32,
    pub height: u32,
}
```

Tauri Commands（45–50）：
45. `get_browser_session(thread_id: String) -> Option<BrowserSessionSnapshot>`
46. `browser_navigate(thread_id: String, url: String) -> BrowserSessionSnapshot`
47. `browser_takeover(thread_id: String, reason: Option<String>) -> BrowserSessionSnapshot`
48. `browser_resume(thread_id: String) -> BrowserSessionSnapshot`
49. `browser_capture_to_thread(thread_id: String) -> BrowserCaptureResult`
50. `resolve_browser_approval(thread_id: String, approval_id: String, allow: bool) -> BrowserSessionSnapshot`

> **当前实现诚实边界注记**：当前 `crates/os-app/src/browser_service.rs` 中上述 6 条命令仅对 SQLite `browser_sessions` 表执行状态落盘与读取，尚未挂接真实嵌入式 WebView/CDP 浏览器引擎，且 `os-runtime` 尚未读取 `execution_guardrails.browser_policy`；在真实渲染引擎接入前，前端须以诚实会话状态呈现（禁止伪造实时网页帧）。

---

### Group D · 历史会话清理与周期原地 `cy-drill` 分段数据（3 条）

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CleanupCandidateView {
    pub thread_id: String,
    pub workspace_id: String,
    pub studio_id: String,
    pub title: String,
    pub status: String,
    pub updated_at_ms: i64,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub is_active: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ExecuteCleanupRequest {
    pub thread_ids: Vec<String>,
    pub preserve_ledger: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExecuteCleanupResult {
    pub deleted_threads: usize,
    pub preserved_ledger: bool,
    pub skipped_active_ids: Vec<String>,
}

pub type CycleDrillView = os_telemetry::CycleDrill;
```

Tauri Commands（51–53）：
51. `list_cleanup_candidates() -> Vec<CleanupCandidateView>`
52. `execute_session_cleanup(request: ExecuteCleanupRequest) -> ExecuteCleanupResult`
53. `get_quota_cycle_drill(cycle_id: String) -> CycleDrillView`（复用 `os_telemetry::CycleDrill` 结构返回分段估值与峰值）

---

## 三、运行时事件通道（4 个 `os://*` Event Schemas）

由 `apps/desktop/src-tauri/src/lib.rs` 转发、`crates/os-app/src/dto.rs` 定义常量、`apps/web/src/lib/bridge/core.ts` 通过 `subscribeKernelEvent` 订阅：

| 事件名 | Rust 常量 | Payload 类型 | 触发时机与载荷要点 |
| :--- | :--- | :--- | :--- |
| `os://attention-updated` | `EVENT_ATTENTION_UPDATED` | `AttentionItem` | 注意力队列新增或状态更新提交至 SQLite 后推送单条 `AttentionItem` |
| `os://telemetry-updated` | `EVENT_TELEMETRY_UPDATED` | `TelemetryOverview` | `UsageRecorded`、`TurnCompleted` 或解决 `AmbiguousAlert` 后推送最新聚合总览 |
| `os://runtime-event` | `EVENT_RUNTIME_EVENT` | `RuntimeEvent` | 运行时广播流事件（`#[serde(tag = "type", rename_all = "snake_case")]`） |
| `os://runtime-lagged` | `EVENT_RUNTIME_LAGGED` | `{ skipped: u64 }` | 当 tokio `broadcast::Receiver` 发生滞后丢帧时推送 `{ "skipped": <count> }` |

`RuntimeEvent` 全量 10 个 tagged 变体（`crates/os-runtime/src/lib.rs`）：
- `turn_started`: `{ thread_id, turn_id, parent_node_id, track }`
- `context_snapshot`: `{ thread_id, turn_id, exact, breakdown }`
- `stream_delta`: `{ thread_id, turn_id, channel: "text" | "reasoning", text }`
- `tool_call_started`: `{ thread_id, turn_id, call_id, tool, args_preview }`
- `tool_call_finished`: `{ thread_id, turn_id, call_id, tool, ok, duration_ms, wrote_targets }`
- `approval_requested`: `{ attention_id, thread_id, tool, command_or_args }`
- `ask_user_requested`: `{ attention_id, thread_id, questions }`
- `pool_failover`: `{ thread_id, from_endpoint, to_endpoint, reason }`
- `usage_recorded`: `{ call: LlmCallTelemetry }`
- `turn_completed`: `{ thread_id, turn_id, node_id, status: "completed" | "cancelled" | "failed" | "interrupted" }`

---

## 四、前端 Bridge 封装边界要求

- `apps/web/src/lib/bridge/` 是全前端唯一允许访问 `window.__TAURI_INTERNALS__`（`invoke`、`convertFileSrc`、`transformCallback`）与 `invokeKernel` 的模块。
- 所有 53 条命令（含 `fork_thread`、`studio_call_tool`、`list_pool_strategies`、`set_pool_strategy` 与资源路径转换 `convertFileSrc`）必须通过 `apps/web/src/lib/bridge/` 暴露类型安全的具名封装函数；`apps/web/src/lib/thread-actions.ts` 与 `apps/web/src/studios/*/ports/*` 严禁绕过桥接层直接调用 `invokeKernel` 或 `window.__TAURI_INTERNALS__`。
