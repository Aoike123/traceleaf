# Tauri 内核 E2E 种子参考（归档：浏览器预览种子 Schema）

> 归档设计参考（非现行源码 / 未编译接入）— 仅供未来扩展查阅，严禁误认为当前运行时实现

## ① 用途与边界

- 本文档归档已被删除的浏览器离线预览种子（`apps/web/src/lib/seeds/*.json` 与 `apps/web/src/lib/preview-data/*.ts`）的实体 Schema 与不变量。产品已收敛为 Tauri 内核单轨（无浏览器预览回退），E2E（`npm run test:e2e:tauri`）必须改为对**真实内核 SQLite 工作区**做种子，而非注入假前端状态。
- 归档价值：种子中的实体形状与不变量与 `0001`–`0013` SQLite 迁移及 `contracts/os.ts` IPC 契约一一对应（蛇形命名即列名），可直接翻译为迁移/DAO 级种子数据。
- 边界：本文不含任何原始 JSON / 代码转储；`playbook-preview.ts` 中带副作用的模拟器逻辑（审批状态机、渲染队列推进）不属于种子 Schema，仅记录其数据形状。
- `PreviewAppState` 顶层组装（initial-state.ts）：workspaces / threads / nodes / endpoints / roleRoutes / poolStrategies / departments / employees / comboHubs / methodComboBindings / autoWakeEnabled(=false) / llmCalls / mediaJobs / quotaCycles / leases / attentions / workflows / sopMethods / followups / videoNodes / codeDiffs / renderLimit(=2) / renderActive(=0) / renderQueued(=0)。所有切片工厂接受同一 `nowMs` 基准，保证跨表时间偏移一致。
- `DRIVER_IDS` 常量序：custom / openai-compatible / openrouter / fal / replicate / dashscope / ark / minimax —— 媒体驱动种子值必须取自该枚举。

## ② 种子数据集清单与用途

| 数据集 | 覆盖实体 | E2E 用途 |
| --- | --- | --- |
| `seeds/code-workspaces.json` | 代码项目/Worktree/工作记录/PTY/差异 | 代码工作区栏、Worktree 详情、diff 审阅 |
| `seeds/shell-telemetry.json` | 顶栏遥测全景（点阵/额度/历史/实时任务/端点/线程） | 遥测面板、额度表格、热力图、会话列表 |
| `seeds/video-workspaces.json` | 视频项目列表/驱动/素材库/QA 报告 | 视频工作区选择器、模板/音色库、QA 门 |
| `seeds/video/spring-launch-60s.json` | 完整视频工程（画布+双合成+配音+字幕） | 导演台多轨时间轴、子合成、配音状态 |
| `seeds/video/ai-brief-main.json` | 精简视频工程（单合成、2 句配音） | 最小可行视频种子、分层回归 |
| `preview-data/index.ts` | 桶导出（types / initial-state / org-and-hubs / playbook-preview） | 模块边界清单 |
| `preview-data/types.ts` | `PreviewAppState` 总 Schema、`ContextBreakdown` 基线、驱动 ID 常量 | 全量状态形状的权威清单 |
| `preview-data/initial-state.ts` | 状态装配器（相对 `nowMs` 偏移量） | 种子时间戳生成策略 |
| `preview-data/threads-and-pools.ts` | 工作区/线程树/节点/池端点/角色路由 | 内核侧工作区与并发路由种子 |
| `preview-data/org-and-hubs.ts` | 部门/员工/ComboHub/做法绑定 | 组织与模型组合种子（对齐迁移 `0005`） |
| `preview-data/telemetry-and-studio.ts` | LLM 调用/媒体作业/额度周期/租约/审批/工作流 | 遥测台账与治理种子 |
| `preview-data/playbook-preview.ts` | MCN 账号/日历/工单/旧资产/QA/渲染作业 | Playbook 与渲染并发种子 |

## ③ 各实体 Schema 摘要

命名约定：蛇形字段即 SQLite 列名；`*_ms` 为毫秒时间戳（预览种子用相对 `now` 的偏移量表达）。

### 工作区与线程（threads-and-pools.ts）

| 字段 | 类型 | 不变量 |
| --- | --- | --- |
| `WorkspaceRecord` | id / studio_id(`video`\|`code`) / root_path / display_name / fingerprint / created_at_ms / last_opened_ms | `fingerprint` 形如 `sha256:*` 或 `git:*`；root_path 必须真实存在 |
| `ThreadRecord` | id / workspace_id / parent_thread_id / role_id / title / active_leaf_id / track / ext_session_id / isolation_ref / status(`idle`\|`running`\|`blocked`) / archived / combo_hub_id / usage_priority(`{mode:'matrix'}`) / pinned_pool_id | `parent_thread_id=null` 为根；树无环且单活叶 `active_leaf_id`；`ext_session_id` 仅 external_cli 轨非空；`isolation_ref` 指向 worktree 名或节点租约键 |
| `ExecutionTrack` | track(`native`\|`external_cli`\|`adaptive`) / pool_id / model / reasoning_effort / backend? | external_cli 必带 `backend` 且指向 OAuth 池 |
| `ThreadNode` | id / thread_id / parent_node_id / turn_seq / kind(`message`) / payload / created_at_ms | 线程内树无环；`turn_seq` 将同一轮的 user+assistant 串联；叶子节点 id = 线程 `active_leaf_id` |
| `payload.worked_steps[]` | kind(`reasoning`\|`tool_call`\|`state_delta`) / title / detail / duration_ms / wrote_targets[] / ok | `wrote_targets` 为相对项目根路径，零隐藏文件 |

### 模型池与路由（threads-and-pools.ts / shell-telemetry.json）

| 字段 | 类型 | 不变量 |
| --- | --- | --- |
| `PoolEndpoint` | id / pool_id / endpoint_kind / credential_ref / models / weight / max_concurrency / enabled / active_permits / avg_latency_ms / credential_bound / supported_models / preferred_track | `endpoint_kind` 三态：`llm_api{protocol,base_url}`、`cli_oauth{backend,isolated_home,account_id}`、`media_driver{driver_id,base_url}`；`models ⊆ supported_models`；`active_permits ≤ max_concurrency` |
| `RoleRoute` | role_id / studio_id / primary_pool_id / fallback_pool_ids[] | 每 (role,studio) 唯一；fallback 不含 primary |
| `poolStrategies` | pool_id → `sticky_priority`\|`most_remaining`\|`weighted_round_robin` | 引用的 pool_id 必须有端点存在 |

### 代码工作区（code-workspaces.json）

| 字段 | 类型 | 不变量 |
| --- | --- | --- |
| `codeProjects[]` | id / label / count / defaultExpanded / workspaceId / rootPath / worktrees[] | count = worktrees.length；rootPath 为真实仓库根 |
| `worktrees[]` | id / label / space / status(`running`\|`review`\|`merged`) / stat / branch / rootPath / additions / deletions | rootPath 指向 `.worktrees/<id>`；additions/deletions 与 stat 汇总一致 |
| `worktreeContexts{id}` | title / branch / rootPath / fileFocus / prompt / workedSummary / workedMeta / workedSteps[] / pty{label,status,lines[]} | 键必须命中 worktrees[].id；workedSteps 有序（READ→EDIT→RUN）；pty.lines 以 `$` 命令行开头 |
| `diffs[]` | worktree_id / branch / file_path / additions / deletions / status(`modified`\|`added`) / hunk | 引用存在 worktree；added 文件 deletions=0 |

### 组织与 ComboHub（org-and-hubs.ts，对齐迁移 `0005`）

| 字段 | 类型 | 不变量 |
| --- | --- | --- |
| `DepartmentRecord` | id / name / description / sort_order / created_at_ms / updated_at_ms | sort_order 全局唯一递增 |
| `EmployeeRecord` | id / department_id / name / persona_prompt / avatar_kind / role_id / method_id / combo_hub_id / model_hub / workspace_id / view_kind / status / sort_order | `model_hub` 为 ComboHub `primary_track + step_assignments + param_priority` 的深拷贝快照（员工可独立演进）；引用的 dept/role/hub/workspace 均须先种入 |
| `ComboHubRecord` | id / name / primary_track{track:'adaptive', pool_chain[], model, reasoning_effort, preferred_cli_backend} / step_assignments[] / param_priority(`'role'`) / is_builtin | `pool_chain` 为故障转移顺序；每条 step_assignment 绑定一个 role_id，`exclusive_group` 内同轮互斥；`preferred_patterns` 为模型通配匹配表 |
| `MethodComboBinding` | method_id / combo_hub_id / is_recommended / sort_order | 做法↔组合 N:M；同一 method 下 `is_recommended` 至多一条为真 |

#### 预览线程树实例

| thread_id | 父线程 | studio/role | 轨道 | status / isolation_ref |
| --- | --- | --- | --- | --- |
| `thr_vid_main` | — | video / video_director | native · api_sticky · gpt-5.4 | idle / `ws_vid_mv` |
| `thr_vid_sub_voice` | thr_vid_main | video / voice_actor | native · api_sticky · gpt-5.4 | running / `video:node:voice_intro` |
| `thr_code_wt1` | — | code / rust_architect | external_cli · codex_oauth · gpt-6.2-astra | idle / `wt-os-pool-sem` |
| `thr_code_wt2` | thr_code_wt1 | code / code_reviewer | external_cli · codex_oauth · gpt-6.2-sol | blocked / `wt-telemetry-loocv` |

thread_node 覆盖 7+ 节点：thr_vid_main 3 节点（2 轮）、thr_vid_sub_voice 1、thr_code_wt1 2（1 轮）、thr_code_wt2 1；assistant 节点均带 track_label / cost_usd / tokens_summary / worked_steps。

### 遥测与治理（telemetry-and-studio.ts）

| 字段 | 类型 | 不变量 |
| --- | --- | --- |
| `LlmCallTelemetry` | id / dedupe_key / workspace_id / thread_id / parent_thread_id / deliverable_id / workflow_phase / purpose(`main`\|`subagent`\|`prefill`) / track_kind / pool_id / endpoint_id / model / input/cache_read/cache_write/output/reasoning_tokens / ttft_ms / stream_duration_ms / stream_tok_per_sec / context? / cost_usd / cost_source(`list_price`\|`pool_override`) / created_at_ms | `dedupe_key` 幂等去重；`context`（ContextBreakdown）仅 native 主调用携带，subagent/prefill 为 null；purpose=`prefill` 时 reasoning_tokens=0 |
| `ContextBreakdown` | context_window / total_tokens / system_prompt / studio_guide / studio_state / tools_schema / skills_sop / subagents / chat_history / tool_results | 七个分项之和 = `total_tokens` ≤ `context_window`（基线 200k/92.4k） |
| `MediaJobTelemetry` | job_id / node_id / pack(`generation`\|`voice`) / operation(`generate_video`\|`generate_speech`) / driver_id / model / status(`completed`\|`ambiguous`) / duration_ms / cost_usd? / output_rel_path? / finished_at_ms? | `status='ambiguous'` ⇒ cost 与 output 均为 null 且 finished_at_ms 为 null（对应人工核对审批）；voice 作业 driver=minimax |
| `QuotaCycleSnapshot` | id / pool_id / endpoint_id / window_kind(`five_hour`\|`weekly`) / cycle_start_ms / resets_at_ms / ended_at_ms? / peak_used_fraction / external_used_fraction / implied_value_usd / calibration_hypothesis / loocv_improvement / frozen | 分数 ∈ [0,1]；净占用 = peak − external（校准须剔除外部占用）；ended_at_ms 为 null 表示周期进行中 |
| `ResourceLease` | lease_key / holder_thread / studio_id / acquired_at_ms / heartbeat_at_ms / expires_at_ms | lease_key 全局唯一；expires > heartbeat > acquired；同键同时最多一个持有者 |
| `AttentionItem` | id / studio_id / workspace_id / thread_id / kind(`ambiguous_alert`\|`phase_gate`\|`merge_conflict`\|`approval`) / priority / summary / payload_json / status(`pending`\|`resolved`) / resolution? | payload 按 kind 携带结构化键（如 phase_gate: from_phase/to_phase/reason；merge_conflict: worktree/files）；resolved 必带 resolution |
| `FollowupItem` | id / thread_id / text / created_at_ms | 挂在未归档线程上 |
| `WorkflowRecord` | workspace_id / method_id / active_phase / high_water_phase / ready_turn_seq / current_turn_seq / steps[{id,title,phase,status}] / gates[{phase,required_packs,human_confirm}] | `active_phase ≤ high_water_phase`；current ≥ ready；gate.phase 对齐 step 边界 |
| `VideoSceneNode` | id / label / kind(`composition`\|`generation`\|`voice`\|`media`) / start_sec / duration_sec / track / lease_holder? / status(`ready`\|`locked`\|`dirty`) | `status='locked'` ⇔ lease_holder 非空（与 ResourceLease 联动）；同轨片段区间不重叠 |
| `CodeDiffFile` | worktree_id / branch / file_path / additions / deletions / status(`modified`\|`added`) / hunk | hunk 为统一 diff 文本；added 文件 deletions=0 |

#### llm_call 媒体作业种子实例

| id | thread | purpose / track | 端点·模型 | 关键值 |
| --- | --- | --- | --- | --- |
| `llm_1` | thr_vid_main | main / native | ep_openai_primary · gpt-5.4 | in 12.4k / cacheRead 7.2k / out 640 / reason 910；context=ContextBreakdown；$0.0482 list_price |
| `llm_2` | thr_vid_sub_voice | subagent / native | ep_openai_primary · gpt-5.4-mini | context=null；purpose=subagent |
| `llm_3` | thr_vid_main | prefill / native | ep_gemini_direct · gemini-3-flash | reasoning=0；$0.0024 |
| `llm_4` | thr_code_wt1 | main / external_cli | ep_codex_acct_1 · gpt-6.2-astra | $0.142 pool_override |
| `llm_5` | thr_code_wt2 | subagent / external_cli | ep_codex_acct_2 · gpt-6.2-sol | created −72h（跨天样本） |

media_jobs 三样本：`completed`(ark 生成, $0.42)、`completed`(minimax TTS, $0.036)、`ambiguous`(ark, cost/output 均空) —— 覆盖三类状态机分支。

### Playbook / 渲染（playbook-preview.ts）

| 字段 | 类型 | 不变量 |
| --- | --- | --- |
| `McnAccount` | id / name / tier_id / daily_spend_usd / daily_cap_usd / monthly_spend_usd / monthly_cap_usd / frozen / calendar[] | `frozen=true` 拒绝入队；spend ≥ cap 触发熔断审批（预算 gate） |
| `calendar[]` | project_id / title / status(`制作中`\|`待审片`\|`已确认排期`\|`待修订`) / scheduled_at_ms / run? | slot 携带 `PlaybookRun{id, workspace_id, method_id, version, step_id, scope{kind:'account',...}}`；QA 通过后 status 才可变已确认 |
| `DeptTicket` | id / from_dept / to_dept / title / state(`active`\|`blocked`\|`queued`\|`done`) | CEO 摘要按 to_dept 聚合（completed/blocked/pending），token 计数恒为 0 |
| `QaGateReport` | rubric[{label,detail,score,maximum,passed}] / score / threshold / decision(`await_publish_approval`\|`needs_review`) | score=Σrubric；decision=await 仅当 score ≥ threshold 且全部 passed |
| `RenderJob` | id / project_id / state(`queued`\|`running`\|`completed`\|`cancelled`) / cancellable | 全局并发上限 = 2（renderLimit/renderActive/renderQueued）；仅 queued 可撤销 |
| `LegacyInventory` | source / entries[{id,kind(`asset`\|`method`),relative_path,imported}] | relative_path 相对 `~/.video-workbench`；导入前必须整批重扫（清单可能已变化） |

#### 内置 ComboHub 种子实例

| hub_id | 名称 | primary_track 模型 | step_assignments（role → 池/模型） |
| --- | --- | --- | --- |
| `hub_code_adaptive` | 代码主力自适应组合 | gpt-6.2-astra，链 codex_oauth → api_sticky | rust_architect → codex_oauth(gpt-6.2-astra, flagship)；code_reviewer → codex_oauth(gpt-6.2-sol, balanced) |
| `hub_video_director` | 视频导演混编组合 | gpt-5.4，链 api_sticky → codex_oauth | video_director → api_sticky(gpt-5.4, flagship)；voice_actor → media_drivers(speech-02-hd) |
| `hub_voice_studio` | 逐句配音专精组合 | gpt-5.4-mini，链 api_sticky | voice_actor → media_drivers(speech-02-hd，auto_substitute=false) |

三 hub 均 `is_builtin=true`、`param_priority='role'`；exclusive_group 分别为 `code_main`/`code_review`/`video_director`/`voice_tts`。

## ④ 视频时间轴种子结构（video/*.json）

视频工程种子为「单文件多段」结构：`project / workspace / files / canvas / compositions / voiceDocs / textFiles / mediaPreviews`。真实内核种子时各段落应落为独立表/真实磁盘文件。

- `project`：id / label / durationSec / workspaceId / rootPath / shots[{node_id, start_sec, duration_sec}] —— shots 必须无缝覆盖 [0, durationSec] 且引用画布节点。
- `files[]`：path / name / dir / kind(`composition`\|`md`\|`voice`\|`image`\|`video`\|`audio`\|`subtitle`\|`text`\|`file`) / sizeBytes —— kind 决定编辑器路由；约定目录：`文稿/`、`配音/`、`素材/`、`字幕/`、`参考/`、`sub/`。
- `canvas`：version=1 / rootComposition / viewport{x,y,k} / nodes / groups / edges / comments / references / productSources / updatedAt。
  - node：id / kind / asset / label / x,y,w,h / role(`reference`\|`source`\|`product`) / referenceStatus(`confirmed`\|`candidate`\|`excluded`) / groupId? / durationSec? / wordCount? / leaseHolder? / freshness? / staleReason? / editable —— `role='product'` 的 composition 节点必须出现在 `productSources` 中。
  - edge：from→to / kind(`reference`\|`derive`\|`depend`) / provenance(`manual`\|`ai`) —— 产品节点的全部上游由 `productSources.sourceNodeIds` 枚举；`freshness='stale'` 必须给出 staleReasons。
  - group：members 均为存在节点；state(`passed`\|`running`) 可带 criteria 断言（如响度 -14 LUFS）。
  - comment：targets[{node_id, anchor{kind:'frame', timeSec}}] / resolved / replies[] —— 支持帧级锚点。
- `compositions[path]`：version=1 / width=1920 / height=1080 / fps=30 / duration / sources{k:{kind,path\|text,width?,height?,duration?}} / tracks[{id,kind(`video`\|`voice`\|`audio`\|`overlay`\|`subtitle`\|`composition`),color,order}] / layers[]。
  - layer：id / name / trackId / time{start,duration,in,rate} / transform{x,y,scaleX,scaleY,rotation,opacity} / transitionIn|Out{kind(`fade`\|`dissolve`\|`slide_up`),duration} / audio{volume,muted,fadeIn,fadeOut} / source —— source 必须命中 sources 键；图层区间须落在合成时长内；子合成通过 `kind:'composition'` source 嵌套（spring-launch-60s 主合成引用 `sub/opening-title.composition.json`，其 12.5s 片头与主合成片头 shot 对齐）。
- `voiceDocs[path]`：version=1 / voice / sentences[{id, text, voice?, gapAfter, state(`ready`\|`stale`), audio{file,duration,sha256,sampleRate=48000}}] —— 句级 state 独立于整篇；文本或音色变更后 state 转 stale 但保留已合成 audio 缓存（sha256 乐观锁校验）；`gapAfter` 控制句间停顿（≤0.4s）；layers 中 voice 图层时长 = Σ(句时长+gapAfter)。
- `textFiles` / `mediaPreviews`：按相对路径键的纯文本与媒体预览卡（image 带 svgMarkup）；真实种子中应为磁盘真实文件，预览字段由内核派生。

#### spring-launch-60s 主合成轨/层速览

| 轨 (order) | 图层 | 时间窗 | 片段要点 |
| --- | --- | --- | --- |
| composition(1) | 开场片头（子合成） | 0–12.5 | transitionOut dissolve 0.3s；子合成含底图+主/副标题 2 轨 3 层 |
| video(2) | 城市空镜 / 主视觉定格收尾 | 12.5–40 / 40–60 | 接 0.3s dissolve；收尾 scale 1.04 + fade in/out |
| subtitle(3) | 主片字幕 / 片尾标识标题 | 1.2–47.2 / 48–60 | SRT 源与 text 源同轨错峰 |
| voice(4) | 开场与核心解说旁白 | 1.2–19.6 | 3 句 ×(时长+gapAfter)；fadeIn 0.1 / fadeOut 0.2 |
| audio(5) | 环境氛围铺底 | 0–60 | volume 0.32，全片长铺底 |

#### 两个种子的差异与用途

- `spring-launch-60s`：60s，主合成 + 子合成双文档、3 句配音（2 ready + 1 stale）、SRT 字幕、画布评论（含帧锚点与回复）、产品节点 stale（上游脚本修订）——用于多轨时间轴、子合成嵌套与配音乐观锁全量回归。
- `ai-brief-main`：18s，单合成 3 轨 3 层、2 句 ready 配音、空评论、产品节点 fresh——用于最小冒烟与分层快照基线。

#### video-workspaces.json（工程列表与素材库）

| 字段 | 类型 | 不变量 |
| --- | --- | --- |
| `projects[]` | id / label / meta / pulsing / subtitle / durationSec / workspaceId / rootPath / shots[] | shots 与对应 video/*.json 的 project 段一致；pulsing=true 表示有未保存变更 |
| `drivers[]` | id / label / kind(`video_gen`\|`tts`\|`render`) / models[] / configured | ark→video_gen、minimax→tts、ffmpeg-local→render；与池端点 driver_id 对应 |
| `libraryAssets[]` | id / category(`template`\|`timbre`) / title / subtitle / description / durationSec / aspect? / tags[] / previewColors[] / timbreId? | 音色条目必须带 timbreId（48 位十六进制）；模板条目带 aspect |
| `legacyInventory` | source / entries[{id,kind,relative_path,imported}] | 与 playbook-preview 的 LegacyInventory 同形 |
| `qaReport` | score / threshold / decision / rubric[] | 同 QaGateReport 形状；rubric 四项（画幅/响度/字幕安全区/素材新鲜度） |

## ⑤ 遥测种子结构摘要（shell-telemetry.json / telemetry-and-studio.ts）

顶栏遥测按「总览点阵 / 额度 / 历史」三分区组织，另有实时任务与左栏配置：

| 分区 | 关键字段 | 不变量 |
| --- | --- | --- |
| `leftRail` | topNav[{space,label,badge.kind}] / cacheLabel / cacheBytes | badge.kind(`count`\|`none`)；cacheBytes=MB 数值 |
| `overview`（点阵） | contextWindow / usedTokens / requestBudget / budgetUsedPct / callCount / stream·avg·median·endToEnd tokPerSec / ttftSec / cacheHitPct / trend[] / sessionTokens·CostUsd / weeklyQuotaPct / input·output·reasoning·cacheReadTokens | tokenRows[{id,label,tokens,share,color,shape(`dot`\|`square`\|`ring`),group}] —— group 0/1 为实体占用、group 2 为剩余 ring；Σtokens ≈ contextWindow，剩余空间 ring 补齐窗口；modelSpeeds[] 按模型聚合（calls/ttft/输出/推理） |
| `quota`（额度） | accounts[{id,dot,plan,pools[{id,limits[]}]}] / yAxis / ranges / summary / staticBudget | limits[{label,usedPct,remainingFraction,resetsIn,spentUsd?,fullValueUsd?,deltaPct?,deltaTone?}] —— usedPct 与 remainingFraction 互补（和≈100）；`ranges.{month,quarter,all}` 各含 peakUsd/currentUsd/deltaPct/deltaTone、columns[{id,label,clickable,cells[3]}]（cells 为 CSS 颜色或 null）、drills（仅 month）：columnId → {dateLabel,window,meanUsd,baselineUsd,surgeFactor,spentUsd,usagePct,segments[{heightPx,surge}]} —— surge 段高亮且 heightPx 单调有意义；summary.barSegments 与 staticBudget.breakdown 分段宽度合计 100% |
| `history`（分段历史） | periods{today,7d,30d,all} / heat / models / sessionList | 每个 period：tokens/conversations/input·output·reasoning·cacheReadTokens/calls/costUsd/weeklyQuotaPct/poolQuota[{label,pct}]/activeDays —— 粒度递增单调（today < 7d < 30d < all）；heat.levels 为周×星期矩阵，值 -1(无数据)…4，-1 仅出现在首尾不完整周；sessionList 按成本降序 |
| `live` / `roles` / `cleanup` | live[{id,space,source,elapsed,status}] / roles[{roleId,dot,title,subtitle}] / cleanup[{bytesMb}] | live 的 space/source 与线程-端点种子一致；cleanup 仅列过期可清理项 |

#### history 分段单调性样本

| period | tokens | conversations | calls | costUsd | weeklyQuotaPct | activeDays |
| --- | --- | --- | --- | --- | --- | --- |
| today | 412k | 6 | 96 | $4.12 | 31% | 1 |
| 7d | 1.64M | 19 | 318 | $15.84 | 118% | 7 |
| 30d | 5.2M | 68 | 1182 | $50.67 | 377% | 26 |
| all | 18.9M | 214 | 4311 | $187.4 | 377% | 142 |

weeklyQuotaPct 可超 100%（超额状态）；poolQuota 双行（Gemini / Claude·GPT）随 period 放大。

## ⑥ 迁移到真实内核 E2E 种子的映射提示

1. **落点换轨**：所有种子改为在 `test:e2e:tauri` 启动时经 Tauri 内核 DAO 写入真实 SQLite（迁移 `0001`–`0013` 全量跑完后按依赖序插入），前端只经 IPC 读取，不再注入内存状态。
2. **插入顺序**：workspaces → departments → combo_hubs → method_combo_bindings → employees → pool endpoints/role_routes → threads → thread_nodes → leases → llm_calls/media_jobs/quota_cycles → attentions/followups/workflows → 视频工程文件与画布/合成/配音文档（后者需在 workspace root_path 下真实落盘）。
3. **时间戳**：预览种子统一用 `now - offset` 相对偏移；DAO 种子改为启动时计算绝对毫秒并保证 createdAt/updatedAt/heartbeat/expires 的偏序不变量。
4. **真实文件**：`files[]`、`textFiles`、voice 句音频（含 sha256）、`codeDiffs.worktree_id` 对应的 Git worktree 必须真实存在，内核校验（指纹、乐观锁）才能通过；`fingerprint` 用 git rev 或 sha256 现算。
5. **形状对齐**：蛇形字段名 = 列名 = IPC payload 键，可直接按 ③/④/⑤ 表逐列建 INSERT；布尔与 JSON 列（payload_json、step_assignments）以 JSON 文本列存储。
6. **种子数量基线**：参照原预览规模 —— 2 workspace / 4 thread（1 棵两子树）/ 7+ thread node / 7 endpoint（3 LLM API + 2 CLI OAuth + 2 媒体）/ 2 department / 3 employee / 3 combo hub / 3 method binding / 5 llm_call / 3 media_job / 4 quota_cycle / 1 lease / 3+ attention / 1 workflow / 4 followup-video 节点 / 3 code diff / 2 MCN 账号 / 4 工单 / 2 渲染作业。E2E 断言应以此为最小覆盖集。
7. **幂等重置**：种子脚本须可重复执行 —— 按 ② 逆序 DELETE 后重插，或以 `dedupe_key`/固定主键做 UPSERT；`playbook-preview` 的自增 id（run-N、mp4-N）改为显式固定 id。
8. **保留的断言价值**：E2E 至少覆盖 — 上下文分项求和校验、quota usedPct/remaining 互补、ambiguous 媒体作业触发 ambiguous_alert、voice 句 stale 保留 audio 缓存、渲染并发上限 2、租约过期回收到 ready。
