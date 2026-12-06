# Meridian UI 架构规范（agy-monochrome · 权威版）

> 本文是 Meridian 前端 UI 的唯一权威规范。与 `PRODUCT.md`、`DESIGN.md` 及历史三仓文档冲突时，以本文为准。落地范围：`apps/web`（Vite / React 18 / TS）+ `apps/desktop`（Tauri v2）。模式：`operate` 精密操作台。

---

## 1. 核心设计论题：单色 Chrome × 发光定量点阵

### 1.1 视觉主张

整条 UI 只有两种视觉物质：**克制的单色 Chrome** 与 **发光的定量数据点阵**。外围框架（左栏、右栏 Tab、顶栏、输入框）零盒子套盒子、零装饰图腾、零霓虹模糊、零 emoji；所有颜色只允许出现在定量仪器（点阵、刻度、语义微点）和视频暗房内部。这是 `agy-monochrome` 的冻结锚点，不允许任何主题变体偏离。

### 1.2 暗色主题（默认）

```css
--surface: #0f1012;            /* 三栏统一中性深炭底板 */
--fg: #eaecef;  --dim: #8f959e;
--line: rgba(255,255,255,0.08);
--raise: rgba(255,255,255,0.045);  --raise-strong: rgba(255,255,255,0.085);
--chrome-accent: #ededef;      /* Tab 底线、单色圆形 ↑ 主发送按钮、焦点选中 */
--nav-active-bg: rgba(255,255,255,0.08);  --nav-active-border: rgba(255,255,255,0.14);
--send-bg: #ededef;  --send-fg: #111215;
```

主控件的措辞：`#ededef` 银象牙是唯一的"亮面控件色"。Tab 采用 `2px` 底线而非块状高亮，按钮统一 `999px` 胶囊，数字一律 `tabular-nums` 等宽；分隔线是 `1px` 通栏细线，不用阴影区分层级。

### 1.3 日光主题（配对校准，非机械反相）

```css
[data-color-scheme="light"] {
  --surface: #ffffff;  --surface-left: #f7f8f9;
  --fg: #1f1f1f;  --dim: #5f6368;
  --line: color-mix(in srgb, var(--fg) 12%, transparent);
  --raise: color-mix(in srgb, var(--fg) 4%, transparent);
  --chrome-accent: #1f1f1f;  --send-bg: #1f1f1f;  --send-fg: #ffffff;
  --nav-active-bg: rgba(0,0,0,0.06);  --nav-active-border: rgba(0,0,0,0.14);
}
```

配对校准原则：浅色不是把暗色倒过来，而是按对比度重新逐项校准（如 Context 的 tool 色暗色 `#f9ab00` / 浅色 `#b06000`，agent 色 `#4c8df6` / `#1a73e8`）。

### 1.4 视频监视器恒定视界

`--vw-monitor: #0A0B0E` 在两种主题下**恒定不变**。视频监视画框及其 12px 隔断环带永远保持 D65 暗房底色，日光模式下同样如此——监视器是光学仪器，不允许被环境主题"污染"色温。同理，钨丝琥珀 `#E59A38`（成片/定稿）与胶片青 `#38A39D`（素材/波形）在两种主题中保持同值。

### 1.5 发光定量点阵（色彩白名单）

| 仪器 | 配色 |
| :--- | :--- |
| Context Breakdown（system/user/agent/tool/custom/sysmsg） | `#9aa0a6` / `#a8c7fa` / `#4c8df6`(light `#1a73e8`) / `#f9ab00`(light `#b06000`) / `#c58af9` / `#f28b82` |
| Quota 20 点额度刻度（绿→琥珀→橙→珊瑚红） | `#38c27c` → `#f9ab00` → `#f58434` → `#f25f5c` |
| 语义文本/微点 | ok `#2fa36b` · warn `#d99100` · crit `#e5484d` |
| 视频暗房 | 钨丝琥珀 `#E59A38` · 胶片青 `#38A39D` |

点阵数据语法继承 `agy-lens` 原生清晰色阶，不压灰、不降饱和：20×5 圆形 100 点上下文矩阵（1 dot = fixed share）、20 点额度刻度、10×3 圆角方格周期估值矩阵与 `cy-drill` 段级下钻、7 列蓝热力图、3 段 `.hbar` 模型占比条、`.ctx-card` 静态注入预算、`.ring-pulse` 运行微点、`.approval-card`、`.browser-pane` 实时视口、`.worked-block`、`22px` 胶囊 `.composer`。

字体：`Segoe UI / PingFang SC / Microsoft YaHei UI` + `Cascadia Mono / JetBrains Mono`。

---

## 2. 三栏骨架与自适应折叠几何

### 2.1 默认三栏（CEO 部门 / 代码开发 / 浏览器接管 / 系统页）

```
┌──────┬──────────────────────────────┬──────┐
│ 232px│        minmax(0, 1fr)        │ 360px│
│ 左栏 │  中栏（max-width:760px 居中） │ 右栏 │
└──────┴──────────────────────────────┴──────┘
```

- 左栏 `232px`：部门与项目树。
- 中栏 `minmax(0, 1fr)`：业务主视野，内容流 `max-width: 760px` 居中，杜绝长行拉伸。
- 右栏 `360px`：可折叠至 `0px` 的常驻合并侧栏（`实时 | 概览 | 额度 | 历史`）。
- 顶栏 `34px`：面包屑 + `3 路并行` / `待审` / `$` 胶囊 + 主题切换 + 右栏开关。**全局任何状态不允许出现双重侧栏。**

### 2.2 Video Studio 自适应折叠（进入具体视频项目时）

```
┌────┬────────┬──────────────────────────┬──────┐
│48px│ 204px  │   #0A0B0E 光学画布 1fr   │ 352px│
│图标│文件抽屉│                          │ 右栏 │
└────┴────────┴──────────────────────────┴──────┘
```

折叠规则：

1. 左栏从 `232px` 自动收拢为 `48px` 紧凑图标条：只保留图标 + 运行态微点，不外溢文字标签与 `.nav-meta`；可手动点图标条还原展开。
2. `204px` 文件抽屉来自 `video-workbench` 原生资产面板，顶栏 `画布 | 导演台 | 片库 | 做法`。
3. 光学画布恒定 `#0A0B0E`，下方不放任何对话输入框（见 §3）。
4. 右栏收窄为 `352px` 并自动前置 `助手 | 属性`，形成 `助手 | 属性 | 实时 | 概览 | 额度 | 历史`——`助手` 与全局 Tab 是同一容器内的 Tab 切换，不是第二个右栏。
5. 右栏全程可折叠至 `0px` 释放画布；折叠状态记入 shell 状态并在切换空间时保持用户意图。

---

## 3. 空间自适应对话模式（单一对话源）

铁律：**每个空间有且只有一个对话源、一个输入框位置。** 对话入口随空间语义迁移，绝不并存两个 composer。

| 空间 | 对话模式 | 输入框位置 | 规则 |
| :--- | :--- | :--- | :--- |
| CEO 部门 | 统筹派发模式 | 中栏底部 `.composer` | 收件箱 `.approval-card`、`.browser-card` 接管预览、运行列表、`.detail-dock-card` 围绕居中派发流组织；底部胶囊 composer 是唯一对话源 |
| Video Studio（具体项目） | 创作导演模式 | 右栏 `助手` Tab 内嵌 composer | 光学画布**零底部对话输入框**；助手对话、追问、改动托盘全部收进右栏 `助手` Tab，与 `属性`、实时遥测共用一个右栏容器 |
| Code Studio（具体项目） | 工程监工模式 | 中栏底部 `.composer` | `run-detail` 的 `.worked-block` 执行流为主体（max-width 760px 居中），Inline Diff 单文件还原 + 折叠态底部 PTY 终端；底部 composer 是唯一对话源，支持 Followup Queue 排队追问 |
| 浏览器接管 | 全屏接管模式 | 无 composer | `.browser-pane` 全屏实时视口，状态锁定 `paused_handoff`（人工接管暂停）；指令经 CEO 收件箱或恢复运行后回到原空间对话流，接管视口内不新增输入框 |

Followup Queue、子员工托盘、多图上传与全局灯箱沿用 `agy-hub` 实战范式，仅在拥有底部 composer 的空间出现。

---

## 4. 左栏严格层级契约

### 4.1 顶层导航

`收件箱` · `浏览器接管` · `分工矩阵` · `引擎与算力`，固定四项，不随项目数量膨胀。

### 4.2 视频生产：纯平项目列表

- 项下是**纯平可点击项目行**（如 `春季发布会 60s`、`AI 大事 · 主成片`），一行即一个项目，点击进入 Video Studio。
- 运行态只在项目行内显示一个安静的 `.ring-pulse` 微点，不附加任何文字、进度条或二级行。
- **明令禁止**：项目下挂无箭头的缩进子任务预览行。子任务状态属于 Video Studio 内部，不得泄露到全局树。
- `片库` 与 `做法` 属于 Video Studio 顶栏（`画布 | 导演台 | 片库 | 做法`），永远不进全局项目树。

### 4.3 代码开发：显式可折叠树形几何

- 只有真正可折叠的项目文件夹才使用 `agy-hub` `run-tree` 几何：`CHEV_SVG` 旋转 `90deg` 的展开箭头 + `FOLDER_SVG` 文件夹图标 + `border-left: 1px solid var(--line)` 的 `1px` 竖向引导线。三者缺一不可——有引导线就必有箭头和文件夹图标。
- 展开内容是真实可点击的 Git Worktree 会话（`wt-os-pool`、`wt-loocv` 等），每个会话可再 Fork 分叉并切换分支视图。
- 树形几何是代码 Worktree 专属：视频项目不享受折叠树（见 4.2），避免"伪下拉预览"歧义以任何形式回流。

### 4.4 底部工具区

`border-top: 1px solid var(--line)` 分隔的固定底栏：`清理与缓存`（调 `agy-lens` `cleanup` 能力，显示当前占用如 `754 MB`）与左栏展开/收拢图标按钮。`设置` 入口同样固定于此，不进顶层导航、不进右栏。

---

## 5. 三仓资产精确去重与迁移矩阵

原则：范式与算法迁入，实现按 Meridian 技术栈重写；同名能力只允许存在一份，宿主归属唯一。

### 5.1 `agy-hub` → 迁入

| 资产 | 去处 |
| :--- | :--- |
| `codex-accounts` / `codex-quota` / `quota-guard` / `codex-wake` / `gateways` / `redact-dfa` / `responsibilities` | Rust `os-pool` + `os-governance`（补粘性池、Semaphore、Keychain） |
| `backends/{codex,dsh}` / `chrome-mcp-gate` | `os-runtime`（`codex app-server` + `Scoped MCP Gate` + Gemini/DSH 适配） |
| `web/` worked-blocks、追问队列、子员工托盘、Diff 抽屉、`run-tree.ts` | React 重写进 `apps/web/src/shell/`（LeftRail/Composer）、`apps/web/src/studios/code/CodeStudioStage.tsx` 与 `apps/web/src/stages/SystemStages.tsx` |

### 5.2 `agy-lens` → 迁入（并明确丢弃分享卡片）

| 资产 | 去处 |
| :--- | :--- |
| `lib/calibration`（Ridge WLS + 解析 LOOCV）、`lib/pricing`（内置表 + 同步 + 分层计价 + 池折扣）、`lib/quota`（周期重置 + 外部用量剔除）、`lib/context` | Rust `os-telemetry` |
| `web/format.js` 及全部点阵渲染（100 点矩阵、20 点额度、cy-drill、热力图、hbar、ctx-card、清理） | React 重写进 `apps/web/src/shell/RightTelemetryRail.tsx` 与 `apps/web/src/stages/SystemStages.tsx` |
| `share-*.js` 及全部 `share-*` 分享卡片视图 | **明确丢弃，不做任何兼容迁移** |

### 5.3 `video-workbench` → 迁入

| 资产 | 去处 |
| :--- | :--- |
| `agent/{workflow,guidance,worker-registry,guards}`、`workshop/conversion` | 上提泛化为 Rust `os-governance` |
| `project` / `assets` / `providers` / `packages` / `nodes/` / `drivers/` / `export/remotion` | `workers/video-node/`（按需 Node 24 Worker）+ `crates/studio-video-bridge/`，剥离全部 38 个 DSH 包 |
| `client/{ui,workspace,editor,workshop}`、D65 `DESIGN.md` 令牌、D65 `#0A0B0E` 画布、导演台、片库、做法 | `apps/web/src/design/` + `apps/web/src/studios/video/` |
| `plugin.ts` / `adapter/dsh.ts` / `cordis.patch.yml` / `dsh-core-runtime.ts` / `dsh-shell.ts` | **彻底抛弃** |

### 5.4 右栏去重合并

`agy-hub` 与 `agy-lens` 的两套看板合并为一个右栏容器：`实时 | 概览 | 额度 | 历史`（Video Studio 前置 `助手 | 属性`）。不存在"hub 页 + lens 页"并行的双仪表体系。

---

## 6. 退出红线对齐（Exit Gates）

UI 层必须与以下全局红线逐条对齐，任何界面能力不得为其提供旁路：

1. **零 `@deepseek-ai/` 依赖**：`apps/web`、`apps/desktop`、`workers/video-node` 均不得引入 `@deepseek-ai/dsh-*` 或 `@deepseek-ai/cordis`；UI 不提供任何 DSH 宿主兼容入口。
2. **零本地反向代理**：所有上游请求客户端直连或官方 CLI 隔离直连；UI 不展示、不配置、不暗示任何"代理地址"字段。
3. **严格 token 分口 + `dedupe_key`**：`概览` 与 `历史` 的成本与速度展示必须基于 `output_tokens` 与 `reasoning_tokens` 严格分离的账本，按 `dedupe_key` 唯一落账；任何图表不得合并两条口径。
4. **用户工作空间 100% 纯净**：UI 不得触发向用户项目目录写入 `.meridian/`、`.vw/` 或临时数据库；Worktree 根目录、素材缓存一律指向 OS 数据目录，文件抽屉与片库只读呈现用户目录。
5. **媒体 `ambiguous` fail-closed 进 CEO 收件箱**：媒体作业上游状态不明时，UI 侧表现为 `.approval-card` 中出现 `ambiguous_alert`，且不提供任何"重试/换渠道"按钮——处置只能经 CEO 收件箱人工拍板。

以上红线在 UI 评审中按条逐项核对；违反任意一条即视为本文规范失效。

---

## 7. Phase 2 目标设计索引（尚未实现）

以下远期演进规划均在 Phase 1 既有布局与单色克制锚点之上增量展开（Phase 1 左栏继续保持 §4.1 固定的 4 项顶层导航不变）：
- **[统一做法 × 岗位 × 算力三层正交模型](playbook-role-model.md)**：以 `role_id` 解耦做法步骤、岗位方案与算力池，`分工矩阵` 远期整合为 `组织与做法`（`岗位与方案 | 做法库 | 模板与资产`），视频顶栏 `做法` 与代码新建 Worktree 按做法启动均为同一数据库的就地投影。
- **[自主流转 MCN 运营架构](autonomous-mcn-os.md)**：保留「Human-on-the-Loop」4 道永久 CEO 收件箱硬闸门，通过 `os-scheduler`、账号实体与硬预算熔断、部门总监心跳日报、`studio-research` / `studio-analytics` 与 Auto-QA 实现 85%–90% 自动流转。
