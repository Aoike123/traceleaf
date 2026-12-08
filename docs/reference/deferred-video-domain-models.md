# 延期视频域模型归档参考

> 归档设计参考（非现行源码 / 未编译接入）— 仅供未来扩展查阅，严禁误认为当前运行时实现

本文归档 `crates/studio-video/src/project/` 与 `workers/video-node/nodes/` 中已延期删除的领域模型设计：节点包加载、标注锚点、分组、血缘新鲜度、计划规范化、追踪器，以及合成/配音/媒体等声明式 Nodepack Schema 概念。对应模块未接入运行时；字段、不变量与算法按删除前的源码语义如实记录。

## 1. 节点包与节点类型（nodepacks / nodetypes / builtins）

### 设计意图

把画布上的「节点类型」做成磁盘声明的 pack（`nodes/<pack>/pack.json` + 同目录 `*.json` 节点定义），加载期一次性校验并合并到内置注册表；任何包级错误整体失效该包，避免半残包污染画布。资产 → 节点类型的匹配用「glob 特异度 + priority + ID 字典序」三元裁决，保证同一资产命中结果确定且可复现。

### 核心数据结构

| 结构 | 关键字段 | 说明 |
| :-- | :-- | :-- |
| `NodePack` | `name/origin/dir/label/description/summary/risk_tier/api_version/compatible/types/errors/version/lifecycle/host/client/client_source` | 包聚合；`risk_tier ∈ {core, elevated}`，`lifecycle` 仅支持 `drain`（停用拒新调用、旧调用受控收尾） |
| `NodeTypeDef` | `id/label/category/icon/match_globs/priority/view/media/editor/size/editable/interactive/script/style/input/initial_document/options/trace/owner/pack/origin/file` | 单节点类型；`view ∈ file/markdown/text/script/html/image/video/audio/…`；`script` 类型必须给 `script`，`input ∈ text/dataUrl/none` |
| `LoadedNodePacks` | `types: BTreeMap<id, NodeTypeDef>`、`packs: Vec<NodePack>` | 合并后的注册表；内置类型仅在缺 ID 时回填 |
| `TraceSettings` | `derive/reference/depend: u8`、`stop: bool` | 三类上游读取深度，上限 `TRACE_MAX_DEPTH = 5`；`PRODUCT_TRACE = derive 1 / 其余 0 / stop false` |

### 关键不变量

- `pack.json` 仅接受 `apiVersion: 1` 且不得含 `resources`（资源 SDK v2 未启用），否则整包 `UNSUPPORTED_CONTRACT` 失效。
- 包名 `[a-z0-9][a-z0-9-]{0,39}`；带 `host/client/clientSource` 模块的包名非法则拒绝启动。
- `version` 必须三段数字 semver（缺失补 `0.0.0`）；`vw.summary` 为 1–40 字符单行纯文本（禁 HTML 标签 / 注释 / 控制符）。
- `host/client/clientSource/script/style` 必须解析为包内相对路径（拒绝绝对路径、`..`、盘符）；任一节点或清单错误 → `invalidate_pack`（清空 types 与模块路径）。
- 包名跨 root 重复、节点 ID 冲突均使相关包整体失效；最终注册表只收 compatible 包的类型。
- 节点 ID `[alnum][alnum_.-]{0,63}`；editor ID 小写开头 ≤32 字符，非法回退 `unclaimed`；`size` 两元素钳制 40–4000；icon 截断 16 字符。
- 无任何类型命中资产时回退 `fallback_node_type`（`id=unclaimed`，priority `-1000`）。

### 关键算法

- **包加载**：扫描 root 下子目录（跳 `.` 开头与 `node_modules`）→ 解析 `pack.json` → 按文件名序逐个 normalize 节点 JSON → 错误即失效整包 → 跨包查重名/查 ID 冲突 → 构建 BTreeMap 注册表 → 按 disabled pack 过滤。
- **glob 匹配**：展开 `{a,b}` 花括号为多个模式；大小写不敏感；`**/` 匹配零或多段路径、`**` 跨 `/`、`*` 不跨 `/`、`?` 不匹配 `/`；迭代 + 星号回溯单遍完成。含 `/` 的 glob 对整路径匹配，否则对 basename 匹配。
- **类型裁决**（`resolve_type`）：pinned 命中即返回；否则按 `(priority desc, 特异度 desc, id asc)` 取最优，特异度 = glob 中非 `*` 字符数。

## 2. 标注与锚点（annotations / anchors）

### 设计意图

批注是「人写、agent 回复」的单向协作线程：创建严格保留给人，agent 只能 reply 与标 resolved。一个批注可挂多目标（节点或组），每个目标可带类型化锚点（文本 / 区域 / 合成帧 / 合成图层 / 自定义），锚点自校验、自限长、可脱钩于文档结构存活。

### 核心数据结构

| 结构 | 关键字段 | 说明 |
| :-- | :-- | :-- |
| `Annotation` | `id/targets/text/at/resolved/resolved_by/resolved_at/replies/session_id/parent_session_id/worker_status/last_summary/escalated/last_error` | ID 形如 `c_XXXXXXXX`；session/worker 系列字段为宿主权威字段，客户端 PUT 一律剥离 |
| `AnnotationTarget` | `id` + 可选 `anchor` | 目标必须存在（节点或组）；去重按序列化键 |
| `AnnotationAnchor` | 五种 kind | `text {quote, prefix, suffix}`；`region {x,y,w,h}`；`composition:frame {composition_path, frame, time, region}`；`composition:layer {composition_path, instance_path, layer_id, layer_name, frame, time, region, source_path, doc_hash, code_hash}`；`custom {kind, data}`（kind 须 `prefix:suffix` 两段 kebab 形） |
| `AnnotationReply` | `text/at/actor/kind` | `kind=reopen` 仅人可写 |

### 关键不变量

- 一条批注 1–20 个目标；文本 ≤4000 字符；锚点序列化 ≤2000 字节（composition 锚点另有 ≤1800 字节限制，超限时先裁 `layerName` 到 48）。
- `text` 锚点 quote 非空、≤1000 字符，prefix 取尾 80、suffix 取头 80；`region`/合成 region 坐标归一化到 0–1（4 位小数），`w ≤ 1-x`、`h ≤ 1-y` 且必须为正。
- `composition:layer` 锚点 `instancePath` 1–16 步，每步 `{composition, layer}`；末步 layer 必须等于 `layerId`；`compositionPath` 缺省取末步 composition。
- 只有 actor=`human` 可新建批注；agent 新建返回 Forbidden。`resolved_by` 只在 human  resolve 时置 `human`。
- 删除目标时 `prune_annotations` 把零目标批注整条丢弃；`scope_annotations` 只保留 keep 集内目标；`merge_annotations` 恢复时按 ID 合并且目标去重。

### 关键算法

- **创建 / 回复补丁**（`apply_annotation_patch`）：非 human 建 comment 直接 Forbidden → 逐条裁文本、清洗目标 → `c_XXXXXXXX` 顺序 ID → reply 按 comment ID 定位线程，空白文本静默跳过，human 才可写 `kind: reopen`。
- **PUT 消毒**（`sanitize_put_annotation`）：无条件剥离客户端伪造的 session/worker/summary/escalated/last_error 字段；已有记录时回填宿主权威值；`resolved` 状态跃迁仅在 actor=human 时补 `resolved_by=human` 与空缺时间戳。
- **批注树渲染**（`render_comment_tree`）：按「主组（成员的 updated_at 最新组，平局取小 ID）→ 节点 → 位置」三层分桶，输出 `组 → └─ id「摘要截断 120」(目标 · 锚点描述)` 文本；锚点描述：text 显示引文截 40、region 显示百分比矩形、其余显示 kind。
- **合成锚点解析**（TS 侧 `resolveInstancePathInProject`）：从根时间 t（time 优先，否则 frame/fps）出发，沿 instancePath 逐层做 `layerTime`（秒 = in + (parent - start)·rate），累计倍率并累乘 active 条件；目标层若 source 是子合成则落点转到子合成时钟，`localFrame = localTime × 目标文档 fps`（微秒舍入）。

## 3. 分组（groups）

### 设计意图

画布节点分组既是组织容器也是运行状态机：组有调度生命周期（Idle→Queued→Running→Review→Passed/Returned）与验收标准、评审记录、线程、轮次计数；引用提取把「role=reference 节点 + Reference 边 + 既有记录」收敛成一张可累积证据的参考表。

### 核心数据结构

| 结构 | 关键字段 | 说明 |
| :-- | :-- | :-- |
| `ProjectGroup` | `id/label/members/state/actor/reason/criteria/review/thread/round/created_at/updated_at/folder/migrated_from/lock` | members 去重；进 `Queued` 时 `round` 自增；`lock {owner,run,since,until}` |
| `GroupState` | 7 态 | Idle/Queued/Running/Paused/Review/Passed/Returned |
| `GroupReview` | `verdict(pass/return)/items[{criterion,ok,note}]/reason/actor/at` | 评审按验收标准逐条打分 |
| `CanvasReference` | `node/status(candidate/confirmed/excluded)/category(picture/sound/text/other)/purpose/evidence/category_uncertain/provenance` | provenance ∈ manual / ref-apply / … |

### 状态机迁移

`Idle→Queued`；`Queued→Idle|Running`；`Running→Paused|Review|Queued`；`Paused→Queued|Running|Idle`；`Review→Passed|Returned`；`Passed→Queued|Idle`；`Returned→Queued|Running|Idle`。非法迁移报 `InvalidTransition`，迁移同时刷新 actor/reason/updated_at。

### 关键不变量与算法

- 成员增删去重并刷新 `updated_at`；`prune_missing_group_members` 清理已消失节点；`groups_for_node` 按 updated_at 降序。
- `expand_group_targets`：组 ID 展开成员、节点 ID 直通，双重去重且逐个校验节点存在。
- `category_of`：media=audio→声音；video/image→画面；`*.voice.json`→声音；再按 view：video/image/html/script→画面、audio→声音、markdown/text/table→文稿、其余 other。
- `extract_refs`：以节点为轴合并三类来源（role=reference 节点、Reference 边的 evidence 边 ID、既有记录）；跳过「无既有记录且非 reference 角色，且是 product 或无 evidence」的节点；category/status 首次推断后以既有记录为准；evidence 并集去重；provenance 依次取既有 → ref-apply 边标记 → `manual`；other 类强制 `category_uncertain`。

## 4. 血缘与新鲜度（lineage / freshness）

### 设计意图

画布是有向血缘图：四种边（supersede 替代 / derive 派生 / reference 引用 / depend 依赖）中后三种参与谱系与失效传播；supersede 单链维护「最新版」指针。系统边（export/generate/ref-apply 来源）对 agent 受保护不可删。新鲜度两层：下游 BFS 的 stale 涟漪 + 产物快照哈希对比。

### 核心数据结构

| 结构 | 关键字段 | 说明 |
| :-- | :-- | :-- |
| `LineageNode` | `id/asset/label/x/y/w/h/role/product_kind/prompt/broken` | role `product`/`reference` 影响追踪规则 |
| `LineageEdge` | `id/from/to/kind/note/provenance(export/generate/ref_apply/manual)/export_id` | 端点必须存在且不成环 |
| `LineageHop / LineageView` | `node/via/depth` + upstream/downstream/latest | 谱系查询深度上限 `LINEAGE_DEPTH = 4` |
| `StaleRippleEntry/Result` | `node_id/via/depth/triggered_by` + `source_triggers/stale_nodes/affected_edges` | 涟漪 BFS 结果 |
| `ExportFreshness` | `status/label/product_modified_externally/doc_changed/code_changed` | status 六态：fresh/stale/source_missing/product_missing/product_modified_externally/unrecorded |

### 关键不变量

- `add_edge` 前置校验：端点存在 + `would_create_cycle`（反向 BFS）+ 非自环；`detect_cycles` 迭代 DFS 找全图所有环。
- supersede 链 `latest_of` 沿边前进、带环保护（步数上限 32 + 访问集）。
- 受保护边：actor ∈ {agent, subagent} 且 provenance ∈ {export, generate, ref_apply} 不可删，删除前用 `protected_edge_reason` 给中文提示；ref_apply 边应改用 references 状态 excluded 表达不采用。
- 事实裁剪：Issue 标题 ≤120 字符、reason 取首个有效行 ≤300 字符（剥 `Error:`/`错误：` 前缀）、Issue 上限 60 条、按时间降序、过滤 dismissed。

### 关键算法

- **谱系游走**：BFS 分层（depth 1..max），只走 lineage 边（derive/reference/depend），方向决定取 from/to，访问集防环。
- **编辑检测**（`extract_edited_node_ids`）：对比 patch 与旧节点的 6 个内容字段（label/text/asset/prompt/role/productKind），任一变化即算编辑。
- **stale 涟漪**：从 edited 集多源 BFS 下游，仅 lineage 边；记录每节点（首触边 kind、深度、根触发者）与经过的边 ID 集；访问集保证 O(V+E) 且环安全。
- **导出新鲜度判定顺序**：产物不存在 → `product_missing`；外部修改标记 → `product_modified_externally`；源缺失 → `source_missing`；无已记录或无当前哈希 → `unrecorded`；doc/code 哈希任一不一致 → `stale`；有记录但当前哈希缺失 → `unrecorded`；否则 `fresh`。

## 5. 计划规范化（plan_normalize）

### 设计意图

计划与镜头列表来自 LLM 等不可信输入，规范化必须确定性：无效字段回默认值、字符串裁限、ID 冲突自动重排，且同输入永远得同输出。结构与前端 `shared/plan-normalize.ts` 镜像。

### 核心数据结构

| 结构 | 关键字段 | 说明 |
| :-- | :-- | :-- |
| `Plan` | `created_at/updated_at/phase_id/title/source/steps/confirm/note` | confirm ∈ none/waiting/confirmed/rejected |
| `PlanStep` | `id/title/status/children/phase_id/detour_id/detail/note/node/group/checkpoint/checkpoint_stale/confirm/round/source/origin_skill/evolved/capability_id` | 树形：顶层 ≤60，子层 ≤30 且仅一层嵌套（depth<1 才展开） |
| `PlanSource` | `kind(skill/user/agent/chat)/name/path/note` | 字符串简写视为 skill 名 |
| `ShotSpec` | `id/label/duration_sec/fps/order/asset/prompt/notes` | 缺省 duration 5s、fps 30 |

### 关键不变量

- 文本字段各有限值：title 200 / detail 2000 / note 500 / checkpoint 300 / name 160 / path 500 / ID 48；CRLF 归一为 LF、trim、按字符截断。
- status 未知回 `pending`；`checkpoint: true` 转成「需要确认」文本；round 须 ≥1；evolved 仅接受 true。
- 步骤 ID：合法且未占用则保留；否则回退 `s<i>`（子层 `<root>.<i>`）；仍冲突用「前缀最大已见后缀 +1」探测分配（`sNN` 与 `<root>.NN` 共享后缀水位）。
- 镜头排序按 `(order, 原始下标)`，重排后 order 重编 0..N；ID 冲突/缺失补 `shot_NNN`；duration 钳 [0.1, 86400] 且 3 位小数、非正回默认；fps 0 回 30，否则钳 [1,240]。

### 关键算法

- **计划规范化顺序**：顶层 steps 截 60 → 逐条取 title（空则丢弃该条）→ 定 ID（合法未占用保留，否则 fallback `s<i>`，仍冲突进入探测序列）→ status/checkpoint/confirm/round/evolved 逐字段回默认 → depth 0 才递归展开 children（截 30）→ 时间戳缺失按 now 链回填（updated_at 回退 created_at）。
- **步骤 ID 探测**：`StepIds.insert` 解析 `sNN` 与 `<root>.NN` 两种形态更新「前缀最大后缀水位」（含前导零的已供 ID 也计入水位）；`next` 从水位 +1 起步、跳过已用集合。
- **镜头规范化顺序**：按 `(order, 原始下标)` 稳定排序 → 重编 order 0..N → ID 冲突/缺失按单调递增后缀补 `shot_NNN` → duration/fps 钳制回默认 → 文本字段裁限。

## 6. 追踪（trace）

### 设计意图

两件事：一是结构化步骤事件记录器，所有落盘文本先经 DFA + 字面量双重脱敏；二是「读范围」计算（`read_scope`）——按目标节点的类型 trace 规则沿血缘上行收集应读文件，供 agent 任务上下文注入。

### 核心数据结构

| 结构 | 关键字段 | 说明 |
| :-- | :-- | :-- |
| `TraceEvent` | `seq/timestamp_ms/step_id/kind/message/detail/metadata` | kind 七态：step_start/step_progress/step_done/step_failed/tool_call/tool_result/note |
| `TraceRecorder` | `events/literals/next_seq` | 单调 seq；record 时统一脱敏 |
| `TraceScopeItem` | `node/asset/label/prompt/hop/kind/edge/from/why` | `why` 携带人类可读的「边类型 · 第 N 层（已取替代链最新版）」 |
| `TraceScopeResult` | `start/rule/items/files/edges/skipped` | files 为去重资产清单；skipped 记录被排除参考 |

### 关键不变量与算法

- **脱敏**：先替换显式字面量（非空且未登记才入 literals），再过 `os_core::RedactionDfa`（API key `sk-…`、Bearer、OAuth JSON token 等模式）；递归清洗 JSON 字符串值；step_id/message/detail/metadata 全部覆盖。
- **trace 规则**：role=product 节点固定 `PRODUCT_TRACE`（仅 1 层直接 derive）；否则取资产命中类型的 `TraceSettings`。
- **read_scope**：按 derive→reference→depend 三类各自独立 BFS（深度取规则对应项）；每条上游边先经 supersede 链换成最新节点（不存在则回退原节点）；RefStatus=excluded 的参考跳过并记 skipped；目标节点若满足「非起点 && 类型规则 stop && 非 product」则收进结果但不再展开；三类均不与彼此共享访问集（同节点可由多条边类型分别收录）；product 起点额外收录所有「confirmed 参考」的直接入边（跳过 supersede）；最后汇总去重 files 与使用的边 ID。

## 7. 声明式 Nodepack / 合成 / 配音 / 媒体 Schema 概念（workers/video-node/nodes/）

### 7.1 Pack 清单与节点定义形态

| 字段 | 语义 |
| :-- | :-- |
| `pack.json`: label/description/vw.summary/riskTier/version/apiVersion/host/client/clientSource | 与 §1 校验合同一致；四个真实包均为 `riskTier: core`、`apiVersion: 1`；composition/media/voice 有 client 模块，generation 仅 host |
| 节点 `*.json` | §1 `NodeTypeDef` 的磁盘形态；可带 `script`/`scriptSource`/`style`（如 csv 的 `table.js` + `table.css`）、`options`（如 `maxRows: 500`）、`initialDocument`、`trace` |
| `initialDocument` 占位 | `{{uuid}}` / `{{name}}` 模板变量，创建资产时实例化 |

### 7.2 合成文档模型（composition/shared/document.ts）

- **Composition**：`version:1, id, name, width/height (1–16384 整数), fps (0,240], duration (0,86400], sources: Record<id, Source>, tracks?, layers[]`。
- **Source**：`{kind: image|video|audio, path, width?, height?, duration?}` | `{kind:'text', text, style?}` | `{kind:'composition', path}`（须 `*.composition.json`）| `{kind:'code', path, export}`。
- **Layer**：`id, name, trackId?, locked?, time{start,duration,in?,rate?}, hidden?, transform{x,y,scaleX,scaleY,rotation,opacity}, audio{volume(0–4),muted,fadeIn/fadeOut(≤600)}, transitionIn/Out, source?, props?, children?`；layers 底→顶。组（有 children）不得同时绑 source/props；叶层必须引用已声明 source。
- 不变量：ID `[alnum][alnum_.-]{0,95}` 且禁 `__proto__/prototype/constructor`；路径必须是安全项目相对路径（拒绝盘符/UNC/回溯/控制字符/Windows 保留名/`.`、`..`、尾点空格）；props 为受限 JSON（≤10 万节点、深 ≤32、禁原型键）；全文档未知字段一律报错（实现内部数据须放 props 或源码）。

### 7.3 命令与批量时间线操作（commands.ts）

- 命令集：`insert/remove/move/update/source/settings`；统一流程「副本上解析→逐条执行→整体验证」，失败即原文档不变；1–1000 条/批。
- `update` 只能改 9 个 patch 键（禁改 id/层级）；`move` 禁止把组移入自身或后代。
- 时间换算核心 `onTimeline`：沿祖先链换算到根时间线秒（offset += start/rate − in/rate，rate 累乘），批量平移对选中祖先内的子层只补差值；trim 在 rate 正反两种情况下分别推 start/in；split 生成原子 `[update, insert]` 对，切点与两段时长各舍入一次（微秒误差上限），反向倍速时右段源入点不得为负，子树克隆需全新 ID。
- 视觉指纹 `layerVisualSignature`：单层模式忽略目标层及祖先链的 hidden/name 与无关兄弟层，单组模式保留组内 hidden 与顺序；嵌套子合成递归纳入签名并带 cycle/missing 标记；规范化 JSON（键排序）后过 4 通道 FNV 变体哈希，附加 `externalTag`/`sourceHashes` 覆盖磁盘源码变更。

### 7.4 时钟与图层求值（clock.ts）

- `layerTime(layer, parentTime)`：`active = !hidden && start ≤ t < start+duration`；`seconds = in + (t − start)·rate`。组与子合成共用秒时钟，帧号只按各自文档 fps 换算。
- `compositionFrames`：`ceil(duration·fps)`，若 `((count−1)/fps) ≥ duration` 则取 `count−1`（避免恰在边界的多余帧）；走带允许停在结束边界，画面求值钳到最后一帧。
- `layersAt`：递归收集某时刻全部活跃叶层，路径携带祖先链；外层变换由播放器自根向叶应用，不写回源码。

### 7.5 转场（transitions.ts）

- 类型 10 种：fade/dissolve/flash/wipe-{left,right,up,down}/slide-{left,right}/zoom；缓动 4 种；duration ∈ (0,60]。
- 求值：入/出时长总和超过图层时长时按比例压缩；progress 经缓动映射为 visible，输出 `{opacityMultiplier, clipPath, translateX/YRatio, scaleMultiplier, flashOpacity}` 五维状态（wipe 用 inset 裁剪、zoom 幅度 ±0.2）。

### 7.6 实例图与音频能力（graph.ts / audio.ts）

- `compositionAt(root, time)`：DFS 展开到全部叶层实例；每叶含实例路径 `[{composition, layer}]`、局部秒/帧、以及自根向叶的 wrapper 链。环引用、栈深 ≥32、访问数 >10000 均判错；同源重复引用互不串扰（批注绑定实例路径）。
- `locateCompositionTarget`：逐步校验 composition 匹配、图层存在且父级一致；不可穿过叶图层。
- `evaluateLayerCapabilities`：递归收集 `AudioSpan[]`（root 时钟区间、源内偏移、累计倍率、累计音量、淡变按裁剪占比缩放；父时钟倒放时首尾淡变互换）并标记 hasCode/hasCamera/hasComplexEffects（非 normal blendMode 或 filter）；环保护按文档路径键。

### 7.7 暴露参数（exposed-params.ts）

- `LayerExposedParam {key, label, type: number|string|boolean|color|select, value, defaultValue, min/max/step/unit, options, description}`；≤64 个/层；key `[A-Za-z_$][\w.-]{0,63}`、禁原型键、去重。
- 类型推断：显式 type 优先，其次 control 别名（slider→number、textarea→string、toggle→boolean…），有 options 即 select，最后按 defaultValue 值型判断（`#hex` → color）。
- `coerceLayerPropValue` 按 param 类型收敛值：number 钳 min/max 且 4 位小数、boolean 接受 `'true'/1/'1'` 等、select 精确/字符串匹配选项、string 截 2 万字符；min>max 自动互换。绑定值缺失时回 defaultValue。

### 7.8 合成参考包（reference.ts / bundle.ts）

- `CompositionReferenceBundleV1 {version:1, name(≤160), entry(*.composition.json), summary(≤4000), width/height/fps/duration, compositions(1–128), sources(≤256), assetManifest(≤256 {path,sha256,mime,size}), previewAsset?}`。
- 不变量：全部路径为安全项目相对路径且禁 `.` 前缀段与 node_modules；sha256 64 位 hex、MIME 受限、附件正文必须随包提供；子合成引用必须闭合于 compositions、代码引用闭合于 sources、媒体引用命中 manifest 或 sources；previewAsset 仅 png/jpeg/webp；入口合成必须存在。
- 凭据防线：正则检测 API key（`sk-…`、Bearer、`-----BEGIN … PRIVATE KEY-----`、各大厂 `*_KEY/TOKEN/SECRET` 赋值）出现在 summary、合成文档或源码中即整包拒绝。
- `NativeCompositionBundle`：原生渲染输入聚合 `{root, documents, modules{code,imports}, assets, hashes, hash}`。

### 7.9 配音文档 Schema（voice/voice.json）

- 节点：`match: *.voice.json`、`view: text`、`media: audio`、`editor: voice`、`editable`、`priority: 10`、trace `derive/reference/depend 各 1 层不 stop`。
- `initialDocument`：`{version:1, title:"{{name}}", voice:null, sentences:[], updatedAt}`——逐句配音模型：句子列表 + 音色绑定，编辑器负责逐句合成、波形与识别对照，整段音频可挂配音轨。

### 7.10 媒体节点类型矩阵（media/*.json）

| id | view | media | editor | size | editable/interactive | match | trace (d/r/dep) |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| md | markdown | text | markdown | 320×240 | 可编辑 | `*.{md,markdown}` | 0/2/1 |
| text | text | text | code | 260×140 | 可编辑 | `*.{txt,json,yaml,…}` | 0/1/1 |
| image | image | image | image | 256×144 | 否 | `*.{png,jpg,…}` | 1/1/0 |
| video | video | video | video | 256×144 | 否 | `*.{mp4,webm,mov,mkv}` | 1/1/0 |
| audio | audio | audio | audio | 240×64 | 否 | `*.{wav,mp3,…}` | 1/1/0 |
| subtitle | text | subtitle | code | 260×140 | 可编辑 | `*.{srt,vtt,ass,ssa}` | 0/1/1 |
| csv | script | none | code | 420×260 | 可编辑/交互 | `*.{csv,tsv}` | 0/1/1 |
| html | html | none | code | 480×320 | 可编辑/交互 | `*.{html,htm,xhtml}` | 1/1/1 |
| file | file | none | file | 240×64 | 否 | `*`（priority −100 兜底） | 默认 |

- `script` 视图（csv）：沙箱 iframe 内运行 `table.js` + `table.css`，运行时仅暴露 `window.vw {asset, text, options, node}`；表格解析支持双引号字段（内嵌分隔符/换行/`""` 转义），表头判数值列右对齐，行数由 `options.maxRows`（默认 500）截断显示。
- html 节点渲染本地资源内联、沙箱隔离的页面；`scriptSource` 记录 TS 源以便回编译。

## 8. 未来接入提示

- 重建 `project/` 模块时按 §1 合同恢复 pack 加载（apiVersion 1、drain、整包失效语义）后再恢复其余消费方，内置 11 类型注册表可作为无磁盘包时的最小兜底。
- 批注模型的关键权限边界（human-only 创建、宿主权威字段剥离、锚点自限长）必须原样保留，否则 agent 可伪造会话状态。
- 血缘边的「受保护 provenance」与 supersede 最新链是画布事实完整性的根基；重新接线前先补 `detect_cycles` / `would_create_cycle` 的回归测试。
- `read_scope` 的替换链语义（沿 supersede 取最新）与 excluded 参考跳过规则是 agent 上下文质量的关键，恢复时需与 trace 规则表（builtins）同步核对。
- 合成文档模型（§7.2–7.8）自成一体：先恢复 document.ts 校验与命令层，再接时钟/转场/音频求值；参考包凭据检测正则建议与 os_core 脱敏对齐后统一维护。
- 声明式 nodepack 恢复可直接复用 workers 侧 JSON（其形态与 §1 NodeTypeDef 一一对应），仅需重接 loader 与 editor 宿主；`{{uuid}}/{{name}}` 模板实例化逻辑在创建入口侧。
