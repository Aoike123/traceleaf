# Meridian 净室前后端通信契约（IPC_CONTRACT）

> 状态：FROZEN（Phase 1 冻结文档）  
> 基线核查：对照 `crates/os-app/src/`、`crates/os-db/migrations/0001_schema.sql` 与 `apps/desktop/src-tauri/src/lib.rs` 现有 32 条 IPC 命令盘点，精确定义 Phase 2 净室补齐的 4 组后端契约与 SQLite 表结构。

---

## 一、现有 32 条已对齐 IPC（保持签名稳定）

- 引导与调度：`get_bootstrap_state` · `list_attention_queue` · `resolve_attention_item` · `list_dept_tickets` · `evaluate_qa_gate` · `list_ceo_digest`
- 引擎与路由：`list_pool_endpoints` · `list_cli_driver_presets` · `upsert_pool_endpoint` · `toggle_pool_endpoint` · `list_role_routes` · `set_role_route`
- 分工与版本流程：`list_role_profiles` · `list_unified_methods` · `resolve_role_binding` · `request_method_change` · `launch_playbook_run` · `set_run_tier` · `set_account_circuit_breaker` · `list_accounts`
- 对话与工作区：`create_thread` · `fork_thread` · `send_turn` · `steer_turn` · `cancel_turn` · `list_thread_nodes` · `switch_branch` · `register_workspace`
- 工作室与遥测：`studio_call_tool` · `cancel_queued_render` · `get_telemetry_overview`

---

## 二、Phase 2 净室新增契约（4 组领域能力，20 条新 IPC）

> 存储策略：在 `crates/os-db` 新增增量幂等迁移 `0003_assets_browser_guardrails.sql`（绝对不修改已冻结的 `0001_schema.sql` 和 `0002_seed_defaults.sql` 的版本号，保持现有 483 条 Rust 测试 100% 稳定）。

### Group A · 全局片库（AssetHub）与跨项目复用

```rust
#[derive(Clone, Debug, Serialize, Deserialize)]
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
    pub summary: String,
    pub source_rel_path: Option<String>,
    pub preview_url: Option<String>,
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

新增 Tauri Commands：
1. `list_global_assets(query: Option<ListGlobalAssetsQuery>) -> Vec<GlobalAssetRecord>`
2. `upsert_global_asset(request: UpsertGlobalAssetRequest) -> GlobalAssetRecord`
3. `trash_global_asset(asset_id: String, permanent: Option<bool>) -> ()`
4. `restore_global_asset(asset_id: String) -> GlobalAssetRecord`
5. `apply_asset_to_project(asset_id: String, workspace_id: String) -> ApplyAssetResult`（在工作区存在物理目录时将源资产或生成的结构清单安全写入工作区，返回工作区内相对路径）

---

### Group B · 做法库 CRUD、项目绑定与全局执行护栏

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserPolicy {
    OnDemand,
    Always,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

新增 Tauri Commands：
6. `upsert_unified_method(request: UpsertUnifiedMethodRequest) -> UnifiedMethod`
7. `delete_unified_method(method_id: String) -> ()`
8. `bind_project_method(workspace_id: String, method_id: Option<String>) -> ProjectMethodBinding`
9. `get_execution_guardrails() -> ExecutionGuardrails`
10. `update_execution_guardrails(guardrails: ExecutionGuardrails) -> ExecutionGuardrails`

---

### Group C · 流内浏览器协作会话（与 Thread / Run 同生命周期）

```rust
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
```

新增 Tauri Commands：
11. `get_browser_session(thread_id: String) -> Option<BrowserSessionSnapshot>`
12. `browser_navigate(thread_id: String, url: String) -> BrowserSessionSnapshot`
13. `browser_takeover(thread_id: String, reason: Option<String>) -> BrowserSessionSnapshot`
14. `browser_resume(thread_id: String) -> BrowserSessionSnapshot`
15. `browser_capture_to_thread(thread_id: String) -> String`（返回截图保存路径或摘要）
16. `resolve_browser_approval(thread_id: String, approval_id: String, allow: bool) -> BrowserSessionSnapshot`

---

### Group D · 历史会话清理与周期原地 `cy-drill` 分段数据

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
```

新增 Tauri Commands：
17. `list_cleanup_candidates() -> Vec<CleanupCandidateView>`
18. `execute_session_cleanup(request: ExecuteCleanupRequest) -> ExecuteCleanupResult`
19. `get_quota_cycle_drill(cycle_id: String) -> CycleDrill`（复用 `os_telemetry::CycleDrill` 结构返回分段估值与峰值）
20. `get_project_method_binding(workspace_id: String) -> ProjectMethodBinding`
