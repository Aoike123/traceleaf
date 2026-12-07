# Meridian 自主流转 MCN 运营架构（Phase 2 目标设计）

> **状态**：Phase 2 目标设计（尚未实现）。本文回答核心产品命题：**在 Wave 2 并发底座之上，需要补齐哪些增量模块，才能让视频、代码、调研、数据多个部门在少人工介入下长期自主运转、自我协调并形成商业闭环。**
> **关联文档**：[统一做法 × 岗位 × 算力模型](playbook-role-model.md) · [UI 架构规范](../specs/IA_AND_UI_DESIGN.md) · [系统架构](../architecture.md) · [前后端契约](../specs/IPC_CONTRACT.md)

---

## 1. 核心定位与人机边界：Human-on-the-Loop

Meridian 的目标终态不是“100% 甩手无人看管的黑盒工厂”，而是 **85%–90% 执行链路自动流转 + CEO 每日 15–30 分钟收件箱批复**（Human-on-the-Loop）。

原因很现实：在内容与软件工程领域，没有硬预算和人工方向闸门的“全自动多 Agent 互聊”，最常见结局是一夜耗尽多号池额度、产出大量同质废片并触发平台限流。因此系统**永久保留 4 道人工硬闸门**：
1. **批选题方向**：从调研部提交的结构化提案卡中选择立项（例如勾 3 条直接排产）；
2. **审高风险 / 异常成片**：质检分数低于阈值、首次启用新做法、单条成本超预估或触发媒体 `ambiguous` 告警时，必须停在 CEO 收件箱；
3. **过平台登录 / 验证码 / 风控**：复用 `agy-hub` 迁入的 `browser-pane` 人工接管（`paused_handoff`），人在视口完成校验后交还控制权；
4. **批预算上限与 SOP 版本升级**：提高月/日花费上限，或采纳数据部门提交的跨部门做法修订 Diff。

---

## 2. 能力矩阵：Wave 2 底座现状 vs MCN 自动流转终态

| 核心问题 | Wave 2 底座已具备 | Phase 2 补齐目标 | 关键工程防呆约束 |
| :--- | :--- | :--- | :--- |
| **1. 顺着一个账号/项目做下去** | SQLite 持久化、线程树 Fork、`workflows` 与 `sop_methods` | 接入 `accounts` 长期档案 + `content_calendar` 周更排期 | **严禁把长期账号塞进一条无限长的对话**；严格做到「1 期内容 = 1 个独立干净项目 + 读账号母版 + 完结回写经验」 |
| **2. 单部门同时跑多个项目** | 多 `workspace` 隔离、`ResourceLease` 锁、`os-pool` 每端点信号量、视频导出 `1..=2` 限流池 | 按排期自动排队分发多个账号工单，显式暴露排队与算力饱和度 | 真实瓶颈是媒体 API 并发配额与本地 Remotion 算力；优先保主号与高优先级排期 |
| **3. 部门负责人盯进度与汇报** | `role_routes` 路由、父子线程、`AttentionQueue` 被动上报 | 每个部门配备定期唤醒的 **Department Head Loop**，汇总超时、卡单与日报 | **负责人靠确定性定时状态扫描驱动，绝不让大模型 24 小时挂机空转轮询** |
| **4. 调研部门联动提新提案** | 已有 `StudioPlugin` 接口、`browser-pane` 与 `AttentionQueue` | 新增 `studio-research`，定时采样热点/评论痛点并结合账号去重输出提案卡 | 优先官方 API / RSS；网页受阻时进入 `paused_handoff` 人工过关，绝不绕过反爬/验证码 |
| **5. 数据部门分析调优与沟通** | 已有 `os-telemetry` 内部精确账本（LLM + 媒体 + LOOCV 周期估值） | 新增 `studio-analytics`，绑定发布 ID 回拉 24h/72h 外部指标与成本合表算 ROI | **严禁数据 Agent 直接改写生产 SOP**——必须生成版本 Diff 提案进收件箱并走小样本灰度 |
| **6. 整体自动流转少介入** | 多路并行执行与防重扣费/写后禁重跑闭环 | 用结构化工单链取代人工跨窗口复制粘贴，仅 4 道硬闸门触达 CEO | 所有外部动作附带单条/单日硬预算熔断；未知错误立即停机保账户与资金安全 |

---

## 3. 跨部门自主流转拓扑（核心闭环）

部门之间**不靠 Agent 互相自由聊天协调**（易上下文漂移与死锁），而是通过结构化 **SQLite 工单与确定性状态流转**：

```mermaid
flowchart LR
  R["调研部（studio-research）"] -->|"定时热点采样 + 账号去重"| P["提案卡（CEO 收件箱）"]
  P -->|"CEO 一键批准"| V["视频/代码生产部（独立项目 + 统一做法）"]
  V -->|"产物就绪"| Q{"Auto-QA 自动质检 + 预算门槛"}
  Q -->|"常规高分且在预算内"| PUB["待发布 / 自动排期"]
  Q -->|"低分 / 新做法 / 超预算 / ambiguous"| BOX["阻塞进 CEO 收件箱"]
  BOX -->|"人工放行"| PUB
  PUB -->|"绑定 deliverable_id 与 post_id"| A["数据部（studio-analytics）"]
  A -->|"24h/72h 回拉 × os-telemetry 成本合表 ROI"| DIFF["SOP 修订 Diff 提案（CEO 审批 + 灰度）"]
  DIFF -->|"回写版本化做法与账号档案"| V
  DIFF -->|"校准选题权重"| R
```

---

## 4. 面向 MCN 自动流转的 5 大增量模块

全部新模块直接构建在 Meridian 既有内核与工作室底座之上，**无需推翻现有架构**：

### 4.1 `crates/os-scheduler`（调度引擎与结构化工单总线）
- 基于本地轻量持久化调度器驱动两类确定性触发：
  - **Cron 日历触发**：如每天 `08:30` 触发调研部采样、每周一 `09:00` 触发旗舰号周更立项；
  - **事件驱动工单流转（`dept_tickets`）**：上一环节产物与门禁状态满足条件后，自动创建下一部门工单并唤醒对应工作流；
  - **超时看门狗**：单任务超阈值无心跳、同节点 `Lease` 争抢或连续返工 ≥ 2 次时自动标记异常并升级至部门负责人与 CEO 收件箱。

### 4.2 账号档案与硬预算熔断层（扩展 `os-governance` + `os-pool`）
- **`accounts`（长期业务账号实体）**：记录赛道定位、人设口吻、视觉与音色母版绑定、禁用词/违禁红线、关联做法与分区方案档位（`Flagship` / `Budget`）、以及近 30–90 天已发选题摘要（供立项防重）。
- **硬预算熔断（Budget Circuit Breaker）**：在账号与部门两个粒度配置 `max_cost_per_deliverable_usd`、`max_daily_spend_usd` 与 `max_monthly_spend_usd`。每次请求前与 `os-telemetry` 实时账本比对，触线立刻冻结后续自动派单并推送 `AttentionQueue`，防止失控重试烧光号池。

### 4.3 部门负责人心跳循环（Department Head Loop）
- 每个重点业务部门配置一名负责人角色（如 `video_head`、`code_head`、`research_head`、`analytics_head`），**平时处于零消耗休眠态**：
  1. 定时或由工单异常事件唤醒，**只通过只读 SQLite 聚合接口扫描部门工单表、超时项、返工次数与当日花费**；
  2. 对轻度可自愈卡顿（如渲染池排队重估时间、非写步骤切换备用健康端点）按策略自动重排；
  3. 每日固定时段（如早 `09:00` / 晚 `21:00`）生成一页 **CEO 简报**（昨日出片/合流数量、待批阻塞数、单条平均花费与 ROI 异动），仅高亮需要 CEO 拍板的事项（后续可扩展系统通知 / 飞书 / Telegram 渠道外推）。

### 4.4 新部门插件：`studio-research` 与 `studio-analytics`
- **共同遵循 `StudioPlugin` 契约**（与 `studio-code`、`studio-video-bridge` 平级接入 `os-runtime`）：
  - **`studio-research`（调研部）**：
    - 数据入口严格遵循「**官方 API / RSS / 公开订阅源优先**」，网页对标采样复用 `agy-hub` `browser-pane`；遇到登录失效、人机验证或风控挑战时**绝对不尝试求解或绕过验证码**，直接进入 `paused_handoff` 等人工接管；
    - 产出标准提案结构：`title`、`hook_type`、`angle`、`reference_urls`、`account_id`、`recommended_method_id`、`estimated_cost_usd`、`dedup_score`，一键投递 CEO 收件箱。
  - **`studio-analytics`（数据与复盘部）**：
    - 维护 `deliverable_id ↔ platform_post_id` 关联，定时在发布后 `24h` / `72h` / `7d` 拉取外部表现数据（播放、3s 留存、完播、互动、线索/转化）；
    - 与 `os-telemetry` 的单条全成本（主对话 + 子员工 + 生图/生视频 + 配音 + 渲染）联表计算 **单条净 ROI 与阶段效率归因**；
    - 复盘结论一律结构化产出 **做法修改 Diff 提案**（接入 [统一做法 × 岗位 × 算力模型](playbook-role-model.md) 的版本与灰度机制），并同步给调研部修正选题权重。

### 4.5 Auto-QA 自动质检门禁与小样本灰度机制
- **视频成品 Auto-QA Rubric**（位于导出与发布之间）：
  1. 程序硬检查：黑屏/静帧连续帧比例、音画时长偏差、音频削波/静音段、字幕安全区越界、分辨率/帧率、违禁词扫描；
  2. 多模态抽帧评审：抽关键帧 + 字幕对齐原始脚本与钩子强度打分；
  3. **分级放行策略**：常规已验证模板且评分 ≥ 阈值、费用 ≤ 上限时，允许自动进入「待发布池」或触发「准自动放行」；低于阈值或新模板首跑必进 CEO 收件箱。
- **SOP 灰度保护**：数据部提出的新版做法 `v(N+1)` 被 CEO 批准后，可先设置仅对接下来 `3` 期或指定试水账号生效；待 72h 外部数据确认正向收益，再全量升为主默认版本。

---

## 5. 增量数据表草案（规划期）

> **说明**：岗位方案、继承链绑定与做法版本表设计见 [统一做法 × 岗位 × 算力模型 §6](playbook-role-model.md#6-数据层增量演进草案基于-0001_schemasql)，本文不重复定义；以下仅列出 MCN 运营与跨部门流转所需增量表（已落地或规划进 `0001`–`0004`+ 迁移）。

| 表名 | 核心用途 | 关键关联字段 |
| :--- | :--- | :--- |
| `accounts` | 长期运营账号档案、母版偏好与预算上限 | `id`, `studio_id`, `profile_id`, `max_cost_per_item`, `daily_budget_usd`, `memory_json` |
| `content_calendar` | 账号长期排期与已发选题去重历史 | `id`, `account_id`, `scheduled_at_ms`, `topic_hash`, `deliverable_id`, `status` |
| `dept_tickets` | 跨部门结构化工单与状态机交接链 | `id`, `from_dept`, `to_dept`, `account_id`, `method_id`, `deliverable_id`, `state`, `deadline_ms` |
| `scheduled_jobs` | `os-scheduler` Cron / 周期心跳与上次执行水印 | `id`, `job_kind`, `cron_expr`, `next_run_ms`, `last_run_ms`, `enabled` |
| `qa_reports` | Auto-QA 程序检查结果、多模态评分与放行结论 | `id`, `deliverable_id`, `score`, `hard_checks_json`, `decision`, `created_at_ms` |
| `publish_metrics` | 发布后 `24h/72h/7d` 外部平台表现快照与成本对齐键 | `id`, `deliverable_id`, `platform`, `post_id`, `views`, `retention_3s`, `completion_rate`, `captured_at_ms` |

---

## 6. 与 5 条 Exit Gates 的严格对齐

1. **零 `@deepseek-ai/` 依赖**：`os-scheduler`、`studio-research`、`studio-analytics` 全部严格基于 `os-studio-sdk` / `os-runtime` 编写，绝不引入 DSH 宿主胶水。
2. **零本地反代**：调研采集与指标回拉同样禁止私建反代或绕过登录，一切外网采集以官方授权接口或用户亲自接管的隔离浏览器会话完成。
3. **严格口径分离与 ROI 可信度**：外部收益/播放归因必须以 `dedupe_key` 唯一落账且严格分离 `output_tokens` 与 `reasoning_tokens` 的内部账本为成本分母，杜绝成本算错导致的假正 ROI。
4. **用户项目目录 100% 纯净**：`accounts` 记忆、排期、工单与复盘报表全部留在 OS 本地受控数据库，绝不向用户创作/代码目录写 `.meridian/` 或 `.vw/`。
5. **媒体防重扣费 & 写后禁跨号重试**：即使处于无人排期模式，一旦视频/生图驱动返回 `ambiguous` 或单步写副作用后出错，定时产线对该作品严格 fail-closed 停机并转入 CEO 收件箱，绝不自动切换账号重扣费用。

---

## 7. 三阶段务实推进路线（M5–M7）

```text
M5 单号准无人跑通  ──▶  M6 单部门多账号产线  ──▶  M7 调研 + 数据全链路飞轮
```

- **M5 · 打穿 1 个账号的“准无人出片”**：
  先不上复杂定时大盘。手动给 1 个选题，用 `os-runtime` + `studio-video-bridge` + `Auto-QA` 端到端自动生成脚本/配音/空镜/合成并输出成片，在 CEO 收件箱拍板并核对 `os-telemetry` 单条真实美元成本（先验证质量够用且算账划算）。
- **M6 · 开启 `os-scheduler`、账号档案与部门总监日报**：
  在 1 个生产部门内放开 3–5 个并发账号排期、单条/单日硬预算熔断，启用部门负责人定时巡检与 CEO 晨晚报，将「单兵助手」升级为「稳定产线」。
- **M7 · 接入 `studio-research` 与 `studio-analytics`**：
  将经过人工审批的调研提案接入立项入口，并将发布后 24h/72h 外部播放数据与内部单条成本合表算 ROI，输出 SOP 修订 Diff 与小样本灰度流程，完成低介入自主流转闭环。
