# Meridian 净室前后端通信契约（IPC_CONTRACT）

> 状态：LOCKED（Phase 0 最终产品架构对齐 · 对应 Constitution v2.1.0）  
> 基线核查：对照 `apps/desktop/src-tauri/src/{lib.rs,commands.rs}`、`crates/os-app/src/dto.rs`、`crates/os-runtime/src/lib.rs`、`crates/os-db/migrations/0001..0013` 与 `apps/web/src/lib/bridge/` 全部 **69 条** 已注册 Tauri IPC 命令、**4 个** `os://*` 事件通道及 **13 个** SQLite 迁移文件实现 100% 三方对齐。

---

## 一、基础与治理 IPC（33 条基线核心命令）

> 注：`commands.rs` 中 Rust 蛇形参数经 Tauri IPC 自动映射为前端 `camelCase` 键（结构体包装参数 `request`/`spec`/`input`/`message`/`route`/`guardrails`/`ctx`/`call`/`track`/`hub` 保持 serde 字段定义；`evaluate_qa_gate`（`apps/desktop/src-tauri/src/commands.rs:327`）为唯一例外：参数声明为 `request: tauri::ipc::Request`，Rust 从 Invoke JSON **根对象**直接反序列化 `EvaluateQaRequest`，因此前端载荷是顶层 `projectId` / `methodId` / `version`（及可选 `metrics` / `accountId` / `reportId`）键而非 `request: {...}` 包装字段）。  
> **UI 边界注记**：前端已破坏性删除特权 `ceo` 空间与全局财务/日报页面，运行时审批、`ambiguous_alert` 与人工确认均在触发员工的视窗/对话流内通过 `list_attention_queue` + `resolve_attention_item` + `os://attention-updated` 行内闭环；后端 `os-governance` / `os-scheduler` 安全闸门与基线命令完整保留零降级。

- **引导、注意力队列与调度（8 条）**：
  1. `get_bootstrap_state() -> BootstrapState`（已扩展包含 `departments`、`employees`、`combo_hubs`、`method_combo_bindings`、`recent_media_jobs`、`studio_descriptors`、`media_driver_descriptors`、`cli_presets`、`llm_protocol_descriptors` 与 `cli_protocol_descriptors`，`#[serde(default)]` 向后兼容）
  2. `list_attention_queue(include_resolved: Option<bool>) -> Vec<AttentionItem>`（`AttentionItem.thread_id: Option<String>` 支持无线程工作区告警）
  3. `resolve_attention_item(id: String, resolution: Value) -> AttentionItem`
  4. `list_dept_tickets() -> Vec<TicketView>`
  5. `evaluate_qa_gate(project_id: String, method_id: String, version: i64, metrics: Option<VideoQaMetrics>, account_id: Option<String>, report_id: Option<String>) -> QaReportView`（**无 `request` 包装**：Rust 侧以 `tauri::ipc::Request` 接收并将 Invoke JSON 根对象整体反序列化为 `EvaluateQaRequest`（`crates/os-app/src/dto.rs`，`Option` 字段缺省为 `None`），支持 `camelCase` 别名 `projectId` / `methodId` / `accountId` / `reportId`；TS Bridge `evaluateQaGate(projectId, methodId, version)`（`apps/web/src/lib/bridge/video.ts`）发送顶层 `projectId` / `methodId` / `version` 三键，与 Rust 反序列化形状一一对应）
  6. `list_ceo_digest() -> Vec<DepartmentDigest>`（后端内部调度摘要保留用于部门统计与兼容性测试，前端不渲染独立 CEO 特权总控页）
  7. `list_accounts() -> Vec<AccountView>`（`calendar[*].run: Option<PlaybookRun>` 允许未绑定运行实例的排期槽位）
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
  23. `create_thread(spec: CreateThreadSpec) -> ThreadHandle`（`CreateThreadSpec` 支持 `#[serde(default)]` 可选覆盖字段 `combo_hub_id`、`usage_priority`、`usage_priority_explicit`、`pinned_pool_id`；传入 `employee_id` 时在同事务中校验 `(studio_id, workspace_id, employee_id, role_id)` 并自动派生或拒绝冲突 `role_id`）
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "track", rename_all = "snake_case")]
pub enum ExecutionTrack {
    Native {
        pool_id: String,
        model: String,
        reasoning_effort: Option<String>,
    },
    ExternalCli {
        backend: CliBackend,
        pool_id: String,
        model: Option<String>,
        reasoning_effort: Option<String>,
    },
    Adaptive {
        pool_chain: Vec<String>,
        model: Option<String>,
        reasoning_effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preferred_cli_backend: Option<CliBackend>,
    },
}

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
    #[serde(default)]
    pub credential_bound: bool,
    /// Cached model list from real `probe_pool_endpoint` (never hardcoded static 5 models).
    #[serde(default)]
    pub supported_models: Vec<String>,
    /// Optional preferred execution track derived from protocol/driver capabilities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_track: Option<String>,
}
```

> **前端桥接与安全边界**：`UpsertPoolEndpointRequest.secret?: string` 仅写入 `FileCredentialVault`（`skip_serializing` 永不回传前端）；`PoolEndpointView.credential_bound: bool` 由服务端检查 `vault.resolve(&ep.credential_ref)` 存在性计算得出。`apps/web/src/lib/bridge/index.ts` 统一具名导出全部 69 条命令封装与 `convertFileSrc`。

---

## 二、Phase 2 净室新增契约（4 组领域能力，20 条 IPC：#34–#53）

> 存储迁移清单（`crates/os-db/migrations/` 共 **13 个**幂等迁移，禁止修改已落盘历史迁移）：
> - `0001_schema.sql`：核心 13+ 张表与基础视图
> - `0002_seed_defaults.sql`：默认角色档位与内置做法种子
> - `0003_assets_browser_guardrails.sql`：`global_assets`、`execution_guardrails`、`archived_sop_methods`、`browser_sessions`
> - `0004_pool_strategies_and_turn_recovery.sql`：`pool_strategies`（持久化的流量池路由策略表）
> - `0005_departments_and_employees.sql`：`departments`、`employees`、`combo_hubs`、`method_combo_bindings`（N:M 做法 ↔ 组合 Hub）、`threads.combo_hub_id` / `threads.usage_priority_json` / `threads.pinned_pool_id` 列扩展及 `role_profiles` / 初始员工组合种子
> - `0006_extensible_studios_and_integrity.sql`：放开 `employees.view_kind` 为任意非空工作室 ID、新增 `threads.employee_id` / `threads.usage_priority_explicit`、将 `attention_queue.thread_id` 设为可空并清理历史合成 `'ceo'` 收件箱线程、新增 `config_notices` 持久化缺失 ComboHub 降级告警
> - `0007_runtime_dispatch_and_scheduler_ledger.sql`：持久化媒体派发幂等账本 `job_dispatch_ledger`、联动解除 `ambiguous_alert` 的触发器 `os_pool_resolve_dispatch_ambiguity`，以及调度出站幂等账本 `scheduler_dispatches`
> - `0008_dispatch_lease_and_cleanup_jobs.sql`：为 `job_dispatch_ledger` 增补 `owner_lease_id`、`lease_expires_at_ms`、`ambiguous_ever`、`request_fingerprint`、`upstream_unbilled_proof`、`resolution_proof_json`（并回填 `ambiguous_ever = 1`），重建触发器 `os_pool_resolve_dispatch_ambiguity`，并新增异步会话清理账本表 `cleanup_jobs`
> - `0009_cleanup_quarantine_and_quota_keys.sql`：为 `cleanup_jobs` 增补死信隔离字段，并为配额账本引入按凭据/窗口维度分账键
> - `0010_endpoint_generation.sql`：为池端点与 `job_dispatch_ledger` 引入单调递增 `endpoint_generation` 代次约束
> - `0011_config_version_and_overrides.sql`：新增配置版本与热更新覆盖持久化字段
> - `0012_lease_generation.sql`：为 `resource_leases` 引入单调递增 `lease_generation` 代次约束
> - `0013_media_dispatch_idempotency.sql`：为 `job_dispatch_ledger` 增补 `active_request_key`（部分唯一索引 `ux_job_dispatch_active_request_key`）与 `protocol_transform_version`，并更新触发器在未计费解封后释放活动请求占坑

### Group A · 全局资产库（AssetHub）与跨项目复用（5 条：#34–#38）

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
38. `apply_asset_to_project(asset_id: String, workspace_id: String) -> ApplyAssetResult`

---

### Group B · 做法与组合 Hub、项目绑定与全局执行护栏（6 条：#39–#44）

```rust
#[derive(Clone, Debug, Deserialize)]
pub struct UpsertUnifiedMethodRequest {
    pub id: Option<String>,
    pub scope: String, // "general" | <studio_id>（如 "video" | "code" | "research"）
    pub title: String,
    pub summary: Option<String>,
    pub steps_json: serde_json::Value,
    pub gates_json: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectMethodBinding {
    pub workspace_id: String,
    pub method_id: Option<String>,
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

### Group C · 流内浏览器协作会话（与 Thread / Run 同生命周期，6 条：#45–#50）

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

---

### Group D · 历史会话清理与周期原地 `cy-drill` 分段数据（3 条：#51–#53）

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
    #[serde(default)]
    pub failed_cleanup_thread_ids: Vec<String>,
    #[serde(default)]
    pub cleanup_errors: Vec<String>,
}

pub type CycleDrillView = os_telemetry::CycleDrill;
```

Tauri Commands（51–53）：
51. `list_cleanup_candidates() -> Vec<CleanupCandidateView>`
52. `execute_session_cleanup(request: ExecuteCleanupRequest) -> ExecuteCleanupResult`
53. `get_quota_cycle_drill(cycle_id: String) -> CycleDrillView`

---

## 三、R1 / R3 / 动态部门员工与 N:M `ComboHub`（`0005`）新增契约（2 组，16 条 IPC：#54–#69）

### Group E · 主控轨切换、端点探测清理与媒体作业状态（4 条：#54–#57）

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProbeEndpointResult {
    pub endpoint_id: String,
    pub ok: bool,
    pub status: String, // "ok" | "auth_error" | "unreachable" | "cli_missing" | "info"
    pub latency_ms: u64,
    pub http_status: Option<u16>,
    pub detected_models: Vec<String>,
    pub message: String, // 已通过 RedactionDfa 脱敏，严禁包含密钥明文
}
```

Tauri Commands（54–57）：
54. `switch_track(thread_id: String, track: ExecutionTrack, unpin_pool: Option<bool>) -> ThreadSummary`（校验非空池链/模型；若会话存在冲突 `pinned_pool_id` 且未传 `unpin_pool = Some(true)` 则返回 `Conflict`，传入 `Some(true)` 时原子清空 `pinned_pool_id` 并切换轨道，在下一轮/排队轮生效并返回持久化的 `ThreadSummary`）
55. `probe_pool_endpoint(endpoint_id: String) -> ProbeEndpointResult`（读取 `FileCredentialVault` 并按协议向官方 `/models`、CLI 版本握手或 `studio-video-drivers` 安全健康端点执行真实探测，严禁触发计费 `POST` 生成与路径/密钥泄露；未知 `LlmProtocol::Unknown(String)` 在加载与持久化编解码中保留原串并在探测/分派时显式拒绝）
56. `delete_pool_endpoint(id: String) -> ()`（删除端点、释放 `ManagedPoolRouter` 信号量与粘性亲和、校验或重置受影响的路由/Hub 引用并在无其他引用时清理关联凭据）
57. `list_recent_media_jobs(workspace_id: Option<String>, limit: Option<u32>) -> Vec<MediaJobTelemetry>`（返回按 `created_at_ms DESC` 排序的生图/生视频/TTS 作业状态，供 `video` 右栏编辑器与员工视窗行内呈现 `'queued' | 'running' | 'completed' | 'failed' | 'ambiguous' | 'resolved'` 状态与锁死告警）

---

### Group F · 动态「部门 → 员工 (Bot)」与 N:M「做法 ↔ `ComboHub`」（12 条：#58–#69）

```rust
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EmployeeViewKind(pub String);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamPriority {
    Panel,
    #[default]
    Role,
    Call,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum UsagePriority {
    #[default]
    Matrix,
    Pinned { pool_id: String },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RoleCombinationSlot {
    pub role_id: String,
    pub label: String,
    pub primary_pool_id: String,
    pub fallback_pool_ids: Vec<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub tier: Option<String>,
    pub exclusive_group: Option<String>,
    pub priority: i32,
    pub auto_substitute: bool,
    pub preferred_patterns: Vec<String>,
    pub lock_model: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelCombinationHub {
    pub primary_track: Option<ExecutionTrack>,
    pub step_assignments: Vec<RoleCombinationSlot>,
    pub param_priority: ParamPriority,
    pub usage_priority: UsagePriority,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComboHubRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub primary_track: Option<ExecutionTrack>,
    pub step_assignments: Vec<RoleCombinationSlot>,
    #[serde(default)]
    pub param_priority: ParamPriority,
    pub is_builtin: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertComboHubRequest {
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub primary_track: Option<ExecutionTrack>,
    #[serde(default)]
    pub step_assignments: Vec<RoleCombinationSlot>,
    #[serde(default)]
    pub param_priority: ParamPriority,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MethodComboBinding {
    pub method_id: String,
    pub combo_hub_id: String,
    pub is_recommended: bool,
    pub sort_order: i32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ResolvedConfigContext {
    pub combo_hub_id: Option<String>,
    pub combo_hub_source: String,     // "thread" | "employee" | "method" | "global"
    pub usage_priority_source: String,
    pub pinned_account_source: String,
    pub missing_combo_hub: Option<String>,
    pub overrides_applied: Vec<String>,
    pub substituted_from: Option<String>, // ↪ 替补来源池/模型标识
    pub clamped_effort: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DepartmentRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub sort_order: i32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertDepartmentRequest {
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub sort_order: Option<i32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmployeeRecord {
    pub id: String,
    pub department_id: String,
    pub name: String,
    pub persona_prompt: String,
    pub avatar_kind: String,
    pub role_id: String,
    pub method_id: Option<String>,
    pub combo_hub_id: Option<String>,
    pub model_hub: ModelCombinationHub,
    pub workspace_id: Option<String>,
    pub view_kind: EmployeeViewKind, // 任意已注册 studio_id（如 "code" | "video" | "research"）
    pub status: String,              // "idle" | "running" | "blocked"
    pub sort_order: i32,
    #[serde(default)]
    pub missing_combo_hub: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertEmployeeRequest {
    pub id: Option<String>,
    pub department_id: String,
    pub name: String,
    #[serde(default)]
    pub persona_prompt: String,
    #[serde(default = "default_avatar_kind")]
    pub avatar_kind: String,
    pub role_id: String,
    pub method_id: Option<String>,
    pub combo_hub_id: Option<String>,
    pub model_hub: Option<ModelCombinationHub>,
    pub workspace_id: Option<String>,
    pub view_kind: EmployeeViewKind,
    pub sort_order: Option<i32>,
}
```

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadSummary {
    pub id: String,
    pub workspace_id: String,
    pub studio_id: String,
    pub parent_thread_id: Option<String>,
    pub role_id: String,
    pub title: String,
    pub active_leaf_id: Option<String>,
    pub track: ExecutionTrack,
    pub ext_session_id: Option<String>,
    pub isolation_ref: Option<String>,
    pub status: String,
    pub archived: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default)]
    pub combo_hub_id: Option<String>,
    #[serde(default)]
    pub employee_id: Option<String>,
    #[serde(default)]
    pub usage_priority: UsagePriority,
    #[serde(default)]
    pub usage_priority_explicit: bool,
    #[serde(default)]
    pub pinned_pool_id: Option<String>,
    #[serde(default)]
    pub missing_combo_hub: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BootstrapState {
    pub app_version: String,
    pub db_path: String,
    pub studios: Vec<StudioManifest>,
    pub workspaces: Vec<WorkspaceSummary>,
    pub threads: Vec<ThreadSummary>,
    pub attention_pending_count: usize,
    pub pool_endpoints: Vec<PoolEndpointView>,
    pub role_routes: Vec<RoleRouteView>,
    pub telemetry: TelemetryOverview,
    #[serde(default)]
    pub departments: Vec<DepartmentRecord>,
    #[serde(default)]
    pub employees: Vec<EmployeeRecord>,
    #[serde(default)]
    pub combo_hubs: Vec<ComboHubRecord>,
    #[serde(default)]
    pub method_combo_bindings: Vec<MethodComboBinding>,
    #[serde(default)]
    pub recent_media_jobs: Vec<MediaJobTelemetry>,
    #[serde(default)]
    pub studio_descriptors: Vec<StudioDescriptor>,
    #[serde(default)]
    pub media_driver_descriptors: Vec<DriverDescriptor>,
    #[serde(default)]
    pub cli_presets: Vec<CliDriverPresetView>,
    #[serde(default)]
    pub llm_protocol_descriptors: Vec<LlmProtocolDescriptor>,
    #[serde(default)]
    pub cli_protocol_descriptors: Vec<CliProtocolDescriptor>,
}

Tauri Commands（58–69）：
58. `list_departments() -> Vec<DepartmentRecord>`
59. `upsert_department(request: UpsertDepartmentRequest) -> DepartmentRecord`
60. `delete_department(id: String) -> ()`（级联清理部门及其名下员工绑定，保留物理工作区文件与全局历史账本）
61. `list_employees(department_id: Option<String>) -> Vec<EmployeeRecord>`
62. `upsert_employee(request: UpsertEmployeeRequest) -> EmployeeRecord`（在单个 SQLite 事务内校验 `department_id`、`view_kind`、`combo_hub_id` 与工作区兼容性并清理过期 `config_notices`；变更已有非归档会话员工的 `role_id` 时若存在 `running`/`blocked` 会话则返回 `Conflict`，否则原子同步 `threads.role_id`、重算 `track_json` 并刷新运行时缓存；若 `role_id` 尚无 `role_profiles` 档位则幂等补齐默认三档）
63. `delete_employee(id: String) -> ()`
64. `set_employee_method_hub(employee_id: String, method_id: Option<String>, combo_hub_id: Option<String>, overrides: Option<ModelCombinationHub>) -> EmployeeRecord`（更新员工固定做法 `method_id`、挂载的 `combo_hub_id` 与可选覆盖槽位）
65. `list_combo_hubs() -> Vec<ComboHubRecord>`
66. `upsert_combo_hub(request: UpsertComboHubRequest) -> ComboHubRecord`
67. `delete_combo_hub(id: String) -> ()`（拒绝删除 `is_builtin == true` 的内置组合 Hub 并返回错误；仅允许删除自定义组合 Hub，清理 `method_combo_bindings` 与外键引用并刷新或驱逐受影响会话的运行时缓存；已引用会话自动触发 `missing_combo_hub` 降级提示）
68. `link_method_combo_hub(method_id: String, combo_hub_id: String, is_recommended: Option<bool>, sort_order: Option<i32>, unlink: Option<bool>) -> Vec<MethodComboBinding>`（维护做法与组合 Hub 的 N:M 关联 `method_combo_bindings`）
69. `switch_thread_combo_hub(thread_id: String, combo_hub_id: Option<String>, persist_for_employee_id: Option<String>, usage_priority: Option<UsagePriority>, pinned_pool_id: Option<String>) -> ThreadSummary`（在单个按 `thread_id` 加锁的 SQLite 写事务内原子切换 `ComboHub` 与 Layer-5 `UsagePriority` / `pinned_pool_id`；`usage_priority` 与 `pinned_pool_id` 缺省等价于 `#[serde(default)] None`，现有 3 参数调用无缝兼容：仅当与现有目标轨道兼容或显式解除固定时才允许提交，若固定池与目标轨道冲突则整体回滚事务并返回 `Conflict`、零部分写入；当 `hub.primary_track` 为 `None` 且未传入优先级/固定覆盖时仅更新 `threads.combo_hub_id` 并保留 `threads.track_json`；当需要切换轨道时在同一事务内更新 `track_json`、`usage_priority_json`、`pinned_pool_id`、清理相关 `config_notices` 并在提交后同步调用 `sync_cached_track`，且在传入 `persist_for_employee_id` 时同事务更新对应员工默认配置）

---

## 四、运行时事件通道（4 个 `os://*` Event Schemas）

由 `apps/desktop/src-tauri/src/lib.rs` 转发、`crates/os-app/src/dto.rs` 定义常量、`apps/web/src/lib/bridge/core.ts` 通过 `subscribeKernelEvent` 订阅：

| 事件名 | Rust 常量 | Payload 类型 | 触发时机与载荷要点 |
| :--- | :--- | :--- | :--- |
| `os://attention-updated` | `EVENT_ATTENTION_UPDATED` | `AttentionItem` | 注意力队列新增或状态更新（含 `approval`/`ask_user`/`phase_gate`/`ambiguous_alert`/`merge_conflict`）提交至 SQLite 后推送，由触发员工视窗行内订阅呈现 |
| `os://telemetry-updated` | `EVENT_TELEMETRY_UPDATED` | `TelemetryOverview` | `UsageRecorded`、`TurnCompleted` 或解决 `AmbiguousAlert` 后推送最新聚合总览，驱动顶栏悬浮 `agy-lens` 微胶囊与 4 时态面板 |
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

## 五、Studio 工具扩展（`studio-video-bridge`）与前端 Bridge 封装边界

1. **`studio-video-bridge` 新增媒体与配音工具（保留既有 16 条 `vw_*` 工具）**：
   - `vw_generate_image`（`is_write: true`, lease `video:file:<output_rel_path>`）
   - `vw_generate_video`（`is_write: true`, lease `video:file:<output_rel_path>`）
   - `vw_synthesize_voice`（`is_write: true`, lease `video:file:<path>`；原子更新 `.voice.json` `sentences[i].state = "ready"`、`audio.file`、`audio.duration`、`audio.sha256`）
   - 三者均通过 `ManagedPoolRouter::acquire_for_job` 强制校验凭据、并发、断路器与 `ambiguous` fail-closed 锁，并在 `telemetry_media_jobs` 记录 `pack: "generation" | "voice"`。
2. **前端 Bridge 封装边界要求**：
   - `apps/web/src/lib/bridge/` 是全前端唯一允许访问 `window.__TAURI_INTERNALS__`（`invoke`、`convertFileSrc`、`transformCallback`）与 `invokeKernel` 的模块。
   - 全部 69 条命令（含 `switchTrack`、`switchThreadComboHub`、`probePoolEndpoint`、`deletePoolEndpoint`、`listRecentMediaJobs` 与 `departments`/`employees`/`comboHubs`/`linkMethodComboHub` CRUD）及 `convertFileSrc`、`execution_baseline`（`'lean' | 'risk_tested' | 'custom'`）必须通过 `apps/web/src/lib/bridge/` 暴露类型安全的具名封装函数；`apps/web/src/lib/thread-actions.ts` 与 `apps/web/src/studios/*/ports/*` 严禁绕过桥接层直接调用 `invokeKernel` 或 `window.__TAURI_INTERNALS__`。
3. **逐 API 断连行为契约（`!hasTauriKernel()`，即无 `window.__TAURI_INTERNAL__.invoke` 的浏览器/非 Tauri 环境）**：
   - **`invokeKernel`-backed 命令封装（全部 69 条命令）**：fail-closed 同步抛出 `TauriRuntimeRequiredError`（`apps/web/src/lib/bridge/core.ts:126`，`name = 'TauriRuntimeRequiredError'`、`code = 'TAURI_RUNTIME_REQUIRED'`、携带 `command` 字段），不存在任何内存预览存储或浏览器降级路径；主壳（`apps/web/src/App.tsx`）据此渲染 D65 断连页。
   - **`convertFileSrc(filePath, protocol?)`**：返回类型为 `string | null`——`typeof window === 'undefined'` 或 `window.__TAURI_INTERNALS__.convertFileSrc` 非函数时返回 `null`（不抛错、不返回占位 URL）；调用方必须对 `null` 显式分支处理。
   - **`subscribeKernelEvent(event, handler)`**：在无内核环境返回 **no-op 退订函数**（`return () => {}`，不抛错、不注册任何监听）；有内核时正常注册 `plugin:event|listen` 并在退订时执行 `plugin:event|unlisten` + 回调注销。
   - 契约断言对应：`apps/web/tests/bridge-ipc.test.ts`（69 命令封装 fail-closed）与 `apps/web/tests/workbench-structure.test.ts`（断连页与 `unconnectedVideoPort` 无内核降级）。
