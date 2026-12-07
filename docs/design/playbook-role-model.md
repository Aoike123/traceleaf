# Meridian 统一做法 × 岗位 × 算力三层正交模型

> **状态**：Phase 2 目标设计（尚未实现）。本文把原本分散在 `agy-hub`（偏分工与算力路由）与 `video-workbench`（偏流程、模板与门禁）的两套概念收束为一套跨部门统一模型。
> **关联文档**：[UI 架构规范](../specs/IA_AND_UI_DESIGN.md) · [自主流转 MCN 运营架构](autonomous-mcn-os.md) · [前后端契约](../specs/IPC_CONTRACT.md)

---

## 1. 问题背景：为什么「分工」与「做法」必须正交咬合

在源仓库阶段，两套能力各自演化出了不同形态：
- **`agy-hub` 配置/分工库**：专注“谁来做、用什么引擎/模型/权限”，按工作区/会话绑定方案；
- **`video-workbench` 做法库**：专注“分几步做、附带什么参考模板、哪一步需要门禁”，绑定视频工作室。

当 Meridian 同时运营代码、视频、调研、数据多个部门时，这种“按出身仓库划分”的割裂会立即暴露两个问题：
1. **做法里有分工需求**：一条“60s 科技口播”视频做法内部，文案写稿、画面生成、语音合成、视觉质检天然需要不同能力与预算的岗位与算力；
2. **固定代码任务也有做法需求**：标准 CRUD 模块开发、数据库迁移 + 单测补齐 + 审查发布，一样需要固定步骤、代码模板与程序门禁，而不应该每次重新写几百字提示词。

**解决原则**：不把算力写死在做法里，也不把流程逻辑塞进算力路由表——用抽象的 **岗位（`role_id`）** 作为唯一胶水，把 **做法（Method）** 与 **算力（Pool）** 彻底正交解耦。

---

## 2. 三层正交模型

```text
做法 Method / SOP（流程步骤 + 验收门禁 + 模板资产）
        │
        │  steps[].owner_role 引用抽象岗位 role_id（可选 role_overrides）
        ▼
岗位与分工 Role / Profile（职责边界 + 权限沙箱 + 方案映射）
        │
        │  按「四级覆盖继承链」动态解析主池与降级链
        ▼
算力与驱动 Pool / Engine（API 粘性池 · CLI 隔离号池 · 媒体驱动池 · 浏览器策略）
```

### 2.1 算力层（`Pool / Engine` —— 给什么枪）
- 承载物理渠道：`pool_endpoints`（直连 4 协议 API 池、隔离 `HOME` 的 Codex / Gemini / DSH CLI 号池、视频/生图/配音媒体驱动池）与全局策略（浏览器按需接管、限流冷却、`QuotaGuard`）。
- **硬约束**：**做法正文内严禁硬编码具体模型 slug**（如写死某个型号）。模型升级、某号池 429 冷却或全公司切换降本档位时，做法本体零改动。

### 2.2 岗位与分工层（`Role` —— 谁来干）
- `role_id` 是公司内的抽象职责单元，例如：
  - 视频域：`script_writer`（编剧/文案）、`media_gen`（视觉生成）、`voice_worker`（配音合成）、`visual_qa`（视觉质检）；
  - 代码域：`architect`（架构与迁移）、`crud_builder`（模块实现）、`hard_fixer`（深层攻坚）、`test_writer`（Red→Green 用例）、`code_auditor`（只读终审）；
  - 调研/数据域：`trend_scout`（热点采样）、`roi_analyst`（归因复盘）。
- 每个岗位声明：
  1. **职责说明与沙箱契约**：允许读写的资源范围（如 `read-only` / `workspace-write`）、是否允许子员工或浏览器工具；
  2. **能力要求标签**：例如需要长上下文、多模态看图或媒体驱动能力，用于校验降级候选池是否合法；
  3. **公司级方案绑定**：沿用 `agy-hub` 成熟的方案档位心智——如 `Flagship`（主力旗舰）、`Balanced`（均衡主力）、`Budget`（批量高性价比）——每套方案为公司各 `role_id` 分配 `primary_pool_id` 与 `fallback_pool_ids`。

### 2.3 做法与流程层（`Method / SOP` —— 怎么干 + 怎么算过关）
- **升级为公司级一等对象**：`scope: global | video | code | research | analytics`，不再仅属于视频部门。
- 一条做法包含 4 类结构化要素：
  1. **步骤图（`steps`）**：每步声明 `step_id`、`title`、**`owner_role`（指向 `role_id`）**、输入/输出契约，以及可选 `parallel_group` 标记可并行节点；
  2. **可选岗位覆盖（`role_overrides`）**：仅当某条做法中的关键一步必须突破当前部门/账号方案（如“商单发布会的 `script_writer` 强制提升到 `Flagship` 档”或“CRUD 模板填充指定用低成本高并发池”）时才显式填写；
  3. **程序专读门禁（`gates`）**：与现有 `os-governance` 对齐，保留同轮防自批约束（`current_turn_seq > ready_turn_seq`）及自动化校验规则（时长/黑屏、成本硬上限、`typecheck + test + code-review` 零 P0/P1、是否投递 CEO 收件箱）；
  4. **模板与避坑资产（`templates / pitfall_notes`）**：视频分镜母版、声音母版、CRUD 代码脚手架模板，以及复盘提纯积累的版本迭代记录（`version` + Diff）。

---

## 3. 四级覆盖继承链与接口契约

直接继承 `agy-hub` 的 `scope-bind` 渐进覆盖机制——日常只需配第 1 级，其余三级按需局部覆盖：

```text
1. 全局分工方案（Global Profile：如 Flagship / Balanced / Budget）
      ↓ 覆盖
2. 部门 / 账号默认绑定（Account / Workspace Binding：如日更号默认走 Budget）
      ↓ 覆盖
3. 做法级 role_overrides（Method Override：仅锁定做法内某关键岗位）
      ↓ 覆盖
4. 单次项目 / 会话临时覆盖（Run Override：面板内手动切一次，不回写污染做法库）
```

### 结构化解析契约（概念接口草图）

```ts
export type MethodScope = 'global' | 'video' | 'code' | 'research' | 'analytics';
export type ProfileTierId = 'flagship' | 'balanced' | 'budget' | string;

export interface RoleOverrideSpec {
  role_id: string;
  tier_id?: ProfileTierId;     // 优先切换方案档位（避免硬编码模型名）
  pool_id?: string;            // 特例时指定目标算力池
  sandbox?: 'read-only' | 'workspace-write';
  require_human_confirm?: boolean;
}

export interface MethodStepSpec {
  id: string;
  title: string;
  owner_role: string;          // 唯一胶水：引用抽象 role_id
  parallel_group?: string;
  expected_outputs: string[];
  template_ref?: string;
}

export interface UnifiedMethodSpec {
  id: string;
  scope: MethodScope;
  title: string;
  version: number;
  steps: MethodStepSpec[];
  role_overrides?: RoleOverrideSpec[];
  gates: Array<{
    after_step: string;
    programmatic_checks: string[];   // 如 ["duration_range", "cargo_test", "budget_cap"]
    max_cost_usd?: number;
    human_confirm: boolean;
  }>;
  pitfall_notes: string[];
}
```

确定性解析规则：给定 `(workspace/account, method, run_override, step.owner_role)`，`os-governance` 按 `4 → 3 → 2 → 1` 自顶向下命中第一条有效规则得到 `(pool_id, fallback_pool_ids, sandbox)`，随后交由 `os-pool` 按 5 种路由策略和实时健康度签发租约；**UI 胶囊必须明确标注当前执行来源是「继承自 X」还是「本任务覆盖」**。

---

## 4. 跨部门典型运行示例

| 维度 | 视频做法：`60s 科技口播 v3`（`scope: video`） | 代码做法：`标准 CRUD 模块 v1`（`scope: code`） | 调研做法：`热点周报提案 v1`（`scope: research`） |
| :--- | :--- | :--- | :--- |
| **步骤与岗位** | 1. 写稿（`script_writer`）<br>2. 并行：`[配音 (voice_worker) \| 空镜 (media_gen)]`<br>3. 质检（`visual_qa`）<br>4. 合成导出（`video_bridge`） | 1. 读表与迁移设计（`architect`）<br>2. 套模板生成 DAO / IPC / 页面（`crud_builder`）<br>3. 补最小 Red→Green 测试（`test_writer`）<br>4. 只读审查（`code_auditor`） | 1. 抓取与去重（`trend_scout`）<br>2. 结合账号档案打分与估价（`roi_analyst`）<br>3. 投递提案卡 |
| **账号复用差异** | 主号挂 `Flagship`、矩阵日更号挂 `Budget`——**共用同一条做法**，产出品质与成本档位自动区分 | 老仓稳健开发挂 `Balanced`、核心底座并发修复自动提升 `hard_fixer` 档位 | 周常采样走快池；立项深研走强推理池 |
| **程序门禁** | 无黑屏、音画长度差 ≤ 0.3s、单条总成本 ≤ `\$1.50` | `typecheck` + 受影响单测全绿 + 零 `@deepseek-ai/` + `code_auditor` P0/P1 = 0 | 与近 30 天已发选题相似度低于阈值、含成本预估 |

---

## 5. `agy-monochrome` UI 统一投影方案

遵守 [UI 架构规范](../specs/IA_AND_UI_DESIGN.md)“不增设重型后台、不叠第二套管理界面”的约束，采用 **“底层一套库，界面按场景就地投影”**：

1. **左栏入口规划**：主导航 `做法库` 与 `分工与策略` 协同投影统一模型，遵循 D65 暗房单色细线与 `2px` 下划线分段页签规范：
   - **`分工与策略`**：配置各 `role_id` 职责、沙箱权限、`Flagship / Balanced / Budget` 方案映射（草稿 → 应用到全局）与全局执行护栏；
   - **`做法库`**：按 `全部做法 | 全部模块` 与检索筛选步骤图、绑定岗位、`role_overrides`、门禁规则与历史版本 Diff；
   - **`片库`**：统一归档跨项目模板、音色（`voice.timbre`）与公共媒体素材。
2. **工作室内就地投影（同一数据源，绝不建第二套库）**：
   - **Video Studio**：顶栏原有 `做法` Tab 直接显示 `scope = video` 过滤视图；选中某条做法启动项目时，可一键选“跟账号方案走”或“本片切 `Flagship`”。
   - **Code Studio**：新建 Worktree 弹窗保留极简二选一——**默认「自由对话」**（适合探索与临时修补），可切换**「按做法启动」**（挑选 `标准 CRUD` / `疑难修复` 等固定模板）。
   - **右栏 `实时` 会话树**：保留 `agy-hub` 原生双轻胶囊 **`[做法]` + `[方案]`**，悬停/点击即见继承来源，点击即做单次运行覆盖。

---

## 6. 数据层增量演进草案（基于 `0001_schema.sql`）

> 以下对应 [`0001_schema.sql`](../../crates/os-db/migrations/0001_schema.sql) 与 [`0003_assets_browser_guardrails.sql`](../../crates/os-db/migrations/0003_assets_browser_guardrails.sql) 的表结构演进：

既有 [0001_schema.sql](../../crates/os-db/migrations/0001_schema.sql) 已存在 `role_routes`、`role_profiles`、`scope_role_bindings`、`sop_methods`、`sop_method_versions` 与 `playbook_runs` 等核心表，配合 `0003_assets_browser_guardrails.sql` 的 `archived_sop_methods` 平滑向后兼容扩展：
- **`role_profiles`（方案定义表）**：`id`、`display_name`、`is_builtin`、`role_bindings_json`、`updated_at_ms`；
- **`scope_role_bindings`（继承链覆盖表）**：`(scope_type, scope_key)`（`global` / `account` / `workspace` / `thread`）、`profile_id`、`method_id`、`role_overrides_json`、`updated_at_ms`；
- **`sop_methods` 扩展字段与 `sop_method_versions` 历史表**：支持跨部门 `scope`、`role_overrides_json`、`source_deliverable_id`（记录从哪次成功交付提纯）、以及不可变版本快照（`version`, `diff_summary`, `approved_by`, `created_at_ms`），保证每次 SOP 更新均可审计与瞬间回滚。

---

## 7. 防止走向重型 ERP 的 3 条工程纪律

1. **自由对话优先，3 次重复再提纯**：不强迫任何探索性任务先建做法；只有同一类任务在真实生产中反复出现 ≥ 3 次时，才由 `SopDistiller` 自动提炼步骤草稿交你确认入库。
2. **`role_overrides` 默认留空**：90% 情况下做法只需填 `owner_role`，自动跟随账号/部门全局方案，防止配置膨胀。
3. **强制版本 Diff 与禁止静默改写**：无论是人为编辑还是未来数据部门提出 SOP 调优建议，一律生成版本 Diff 进 CEO 收件箱人工确认，绝不在产线运行期间静默覆盖正在生效的旧版本。
