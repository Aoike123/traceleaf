# Meridian 统一信息架构与 D65 暗房视觉规范（IA_AND_UI_DESIGN）

> 状态：LOCKED（Phase 0 最终产品架构重构 · 对应 Constitution v2.1.0）  
> 四方参考基线（Pinned Direction）：**Claude Code Desktop**（克制对话流与渐进披露）· **Figma**（无限画布与贴边轨密度）· **DaVinci Resolve**（暗房监视器与时间线导演台）· **Grok Bot**（高信噪比流式节律与内嵌实时视口）。

---

## 一、核心心智模型：动态「部门 → 员工 (Bot)」×「N:M 做法 ↔ 模型组合 Hub」×「动态人类工学视窗」

1. **彻底废除平级 8 空间与特权 CEO / 财务窗口**：
   - 破坏性删除 `ceo` 空间及特权总控/财务/部门日报组件（`CeoInboxStage`、`ApprovalQueueSection`、`CeoRunningTasksList`、`AccountMatrixPane`、`DepartmentReportPane`、`space === 'ceo'` 与 `ceoTab`）。
   - 所有岗位、团队与能力通过持久化数据库实体 **「部门（`departments`）→ 员工（`employees`）」**（迁移 `0005_departments_and_employees.sql`）平等组织；未来若需组织者或分析类角色，均作为绑定对应「做法」的普通员工实体动态创建与扩展，不存在凌驾于部门之上的特权总控页。
2. **五层正交配置体系：N:M `做法` ↔ `ComboHub`（`method_combo_bindings`）与晚绑定替补**：
   - 「做法（`sop_methods`）」描述工作流程步骤与门禁；「组合配置 Hub（`combo_hubs`）」封装主控默认执行轨道、各步骤/子角色分配、`exclusive_group`、`priority`、`auto_substitute`、`preferred_patterns`（面向实时 `AvailableModelPool` 晚绑定，而非写死脆弱模型 ID）及有序 `fallback_pool_ids`；二者通过 `method_combo_bindings` 建立 N:M 推荐关联，同时任意固定做法均可自由挂载任意兼容组合 Hub！
   - **独立逐字段作用域级联（`Thread > Employee > Method > Global`）**：系统逐字段独立解析 `combo_hub_source`、`usage_priority_source`、`pinned_account_source`，若引用的自定义组合已被删除则平滑执行 `missing_combo_hub` 降级提醒；受阻/限流并在 `exclusive_group` 内启用 `auto_substitute` 时，向界面与 `agy-lens` 透传 `↪ 替补` 提示。
   - **只读支配、强度收敛与正交基线**：支持 `'panel' | 'role' | 'call'` 三级 `param_priority`、`lock_model` 开关、`clamp_effort`（按 `EFFORT_LADDER` 自动将思考深度收敛到目标引擎上限）、正交的 `execution_baseline`（`'lean' | 'risk_tested' | 'custom'`）与 `UsagePriority`（`'matrix'` 组合路由 vs 固定主控引擎一键无损切换）。
   - 底栏 `Composer` 快速切换默认严格作为 **Thread 级热覆盖**（`switch_thread_combo_hub` / `switch_track`），不污染全局或员工默认，除非用户显式点击「设为该员工默认」。
3. **运行时确认、告警与浏览器协作 100% 行内就地闭环**：
   - 任意运行时的工具审批（`approval`）、人工提问（`ask_user`）、阶段门禁（`phase_gate`）、合并冲突（`merge_conflict`）、媒体/配音 `ambiguous` 失败锁死告警以及流内浏览器接管（`InlineBrowserCard`），均**行内呈现在触发它的员工对话流或编辑器视窗内**（同时保留后端 `os-governance` 安全闸门，零降级）。

---

## 二、自适应三栏空间架构 + `WorkspaceViewRegistry` 双向槽位协议 + 顶栏双悬浮面板

```text
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ 顶栏 40px │ ● 部门 / 员工 · 做法  │ [Overview胶囊(可无) ▾] [agy-lens胶囊(悬浮)] │ ⌘K [右] │
├─────────────────┬────────────────────────────────────────────────────┬─────────────────┤
│ 左壳 (220/48px) │                 动态中间主视角                     │ 右栏 (允许没有)  │
│                 │           (WorkspaceViewRegistry 注册)             │ (`rightSlot`)   │
│ ① 固定纵向插件列 │                                                    │ · 'code':       │
│  ├ 部门/员工切换 │ · `centerStage`:                                   │   文件树/预览   │
│  ├ 全局资产库    │   - 'code': 对话流 · worked-blocks · 行内审批/     │   Worktree & Git│
│  ├ 做法与组合Hub │     ambiguous/Browser · Diff/PTY 折叠托盘          │ · 'video':      │
│  ├ 引擎接入      │   - 'video': Figma 无限画布 / Resolve 导演台       │   属性/配音TTS  │
│  └ 偏好设置      │                                                    │   生图视频/导出 │
│ ─────────────── │   ┌─ 点击 Overview 胶囊向下展开悬浮卡 ───────┐   │   按需资产选取  │
│ ② `leftSlot`    │   │ Review +/- · Files · Terminal · Subagents│   │ · `null`/未注册:│
│  (跟随变化·可无) │   │ Background Tasks · Artifacts             │   │   完全隐藏(零占位)│
│  默认部门/员工树 │   └──────────────────────────────────────────┘   │                 │
│  或视窗上下文树  │   ┌─ 点击 agy-lens 胶囊向下展开悬浮卡 ───────┐   │                 │
│  (`null`则零占位)│   │ 实时 | 概览 | 额度 | 历史与清理 (绝非侧栏)│   │                 │
│                 │   └──────────────────────────────────────────┘   │                 │
│                 ├────────────────────────────────────────────────────┤                 │
│                 │ ④ 底部 Composer: [+][组合配置Hub▾][主控引擎·模型▾][强度▾] │                 │
└─────────────────┴────────────────────────────────────────────────────┴─────────────────┘
```

### 六大视觉锚区与 `WorkspaceViewRegistry` 双向槽位协议
1. **全局固定左壳：顶部一列纵向插件入口 + 极简底栏状态位（Anchor #1）**：
   - 全局左壳**仅固定拥有**顶部一列纵向插件列表（**严禁横向一排挤在一起的小按钮**）与底部极简状态位；展开态 `220px` 显示线性 SVG 图标 + 名称，收窄态 `48px` 居中对齐图标：
     - **`部门/员工切换`**（确保即使当前主视角将 `leftSlot` 设为 `null`，用户也随时能切换部门/员工并 `+ 新建部门/员工`）
     - **`全局资产库`**
     - **`做法与模型组合 Hub`**（管理 N:M `sop_methods` ↔ `combo_hubs` 关联、`exclusive_group` / `auto_substitute` / `preferred_patterns`、`param_priority` / `lock_model`、`UsagePriority` 切换与正交 `execution_baseline` 护栏）
     - **`引擎接入`**
     - **`偏好设置`**
     - （预留纵向插件扩展槽位）
   - 点击插件以干净的上下文覆盖面板/抽屉打开（`Esc` Tier 2 或关闭即返回当前员工主视角）。
2. **`WorkspaceViewRegistry` 双向槽位注册协议（Anchor #2、`#3`、`#6`）**：
   - 每个动态主视角（`code`、`video` 及后续做法视窗）通过 `WorkspaceViewRegistration` 向全局壳层注册 3 个槽位：
     - **`leftSlot?: ReactNode`（Anchor #2，跟随变化，允许没有）**：由当前视窗向外壳注册左栏下方目录（默认/常用为动态「部门 → 员工 (Bot)」与工作区树：`code` 展开 Worktree 分支，`video` 提供项目文件/已入库/组；极简做法可注册 `null` 完全隐藏，**零空白占位**）；
     - **`centerStage: ReactNode`（Anchor #3，跟随变化的主视角）**：按选中员工 `view_kind` 动态渲染 `'code'`（Claude Code Desktop + Grok Bot 对话流/`worked-blocks`/行内确认与 `ambiguous` 阻断/`InlineBrowserCard`/Diff 与 PTY 托盘）或 `'video'`（Figma 无限画布 + DaVinci Resolve 导演台监视器与时间线 + 可收放视频助手）；
     - **`rightSlot?: ReactNode`（Anchor #6，跟随变化，允许没有）**：由当前视窗向外壳注册右栏面板（`code` 注册实时项目文件树 + 右侧实时文件/Diff 预览 + Worktree 分支/Git 变更检查；`video` 注册视频编辑器/属性/`VoiceStudioEditor` 逐句配音与实时 TTS/生图生视频/导出抽屉/按需资产选取；不需要右栏或收起时注册/切换为 `null`，**完全不渲染、零空白占位**，彻底不含遥测四页签）。
3. **底部 `Composer` 快速切换工具条（Anchor #4）**：
   - 中间主视角与视频助手统一共用 `Composer`，输入栏底檐内嵌 4 组紧凑快速按钮/胶囊：
     - **`[ + ]`**：附件与排队；
     - **`[ 组合配置 Hub ▾ ]`**：在固定做法下热切换兼容的 `ComboHub`（默认「仅本会话热覆盖」，可选「设为该员工默认」，调用 `switch_thread_combo_hub`），并支持 `'matrix'` 与固定引擎 `UsagePriority` 快速切换；
     - **`[ 主控引擎 · 模型 ▾ ]`**：一键切换主控轨道（`自适应轮转 / 直连 API / Codex / DSH / Gemini / ACP`）与经 `probe_pool_endpoint` 探测缓存的协议兼容动态模型（调用 `switch_track`，自动按 `EFFORT_LADDER` 收敛强度并在替补时显示 `↪ 替补`）；
     - **`[ 强度 / 模式 ▾ ]`**：快速切换思考深度（经 `clamp_effort` 自动对齐目标模型上限）或运行基线/轮转模式。
4. **顶栏中右双悬浮触发区（Anchor #5：`Overview` 上下文浮层 + `agy-lens` 遥测浮层）**：
   - **左侧 `Overview` 触发胶囊（可激活的子 Agent 与附加内容，允许没有）**：仅当存在活跃子 Agent、待审 `Review +/-`、附加 `Files`、活跃 `Terminal`、`Background Tasks` 或 `Artifacts` 时出现在顶栏（无附加项时**严格不占位/允许没有**）；点击后向下展开深色悬浮 `Overview` 卡片（`Review +/-` / `Files` / `Terminal` / `Plugins` / `Subagents` / `Background Tasks` / `Artifacts`），绝不永久占用静态页面列；
   - **右侧 `agy-lens` 悬浮微胶囊（严格悬浮，绝非固定侧栏）**：收起态常驻顶栏右上角，实时展示活跃会话 `tok/s`、上下文水位与花费（`$`）；点击向下平滑展开悬浮 4 时态 `agy-lens` 浮层（`实时 | 概览 | 额度 | 历史与清理`、`100-dot`/`20-dot`、`10×3` + 零跳动 `cy-drill`、`3-seg hbar`、无页码渐进分页及第 4 分段清理），`Esc`（Tier 2）或失焦立即收起。**`agy-lens` 严禁成为固定右侧栏**。
5. **键盘专注、5 层 `Esc` 退栈与无障碍底线（WCAG 2.2 AA）**：
   - `Shift+\` 一键收放左右槽位（`leftSlot` / `rightSlot`）并记忆各自先前状态；`Esc` 严格按 5 级退栈：**① `FloatingEditor` → ② `Overview` 悬浮面板 / `agy-lens` 悬浮面板 / 左栏插件覆盖抽屉 / `CommandPalette` / `DarkroomSelect` / `RightSheet` / `cy-drill` → ③ 页面手势 → ④ 画布工具 → ⑤ 选择集**；
   - 六大操作面统一右键上下文菜单；错误文本 `--crit-soft`（`#F27D75`，`>= 4.5:1`），所有交互命中区 `>= 24×24px`，`DarkroomSelect` 与模态焦点陷阱完备。

---

## 三、统一 `Composer` 与四方交互基线对齐矩阵

| 对照产品 | 继承交互与视觉纪律 | Meridian 落地位置 |
| :--- | :--- | :--- |
| **Claude Code Desktop** | 克制单栏对话流、连续步骤折叠（`worked-blocks`）、诚实顺序排队、输入框上方独立托盘、单文件还原与右侧文件/Git 联动 | `CodeViewport`、`Composer`、代码右栏文件树与 Git 面板 |
| **Figma** | 舒展无限画布（`24/120px` 点阵、`>= 3px` 框选、`6/cam.k` 吸附、`>=70%/<50%` LOD）、非模态 `320×240` 浮窗、`Shift+\` 与 5 级 `Esc` | `InfiniteCanvas`、`FloatingEditor`、`WorkbenchShell` |
| **DaVinci Resolve** | 紧凑剪辑台密度（`clamp(164px,28vh,260px)` 时间线、`12px` 标尺前导、`44px` 轨道头）、`#0A0B0E` 纯黑监视器、3 态安全框、右栏编辑器与导出抽屉 | `DirectorStage`、`MonitorViewport`、`MultiTrackTimeline`、视频右栏属性/配音/导出面板 |
| **Grok Bot** | 极简高信噪比流式回复（去冗余盒框）、渐进式工具轨迹、状态绑定型流内实时浏览器视口与行内人工确认、动态 Bot 身份与轻量悬浮指标 | `InlineBrowserCard`、员工对话流、动态 `部门 → 员工 (Bot)`、顶栏悬浮 `Overview` / `agy-lens` |

---

## 四、统一 D65 Token 体系与四级按钮文法

### 1. Token 对照表（`apps/web/src/design/tokens.css` 唯一真源）

> 颜色硬规约：`apps/web/src/design/tokens.css` 为全站唯一色值真源；除 `tokens.css` 与遥测白名单 `#4c8df6`（仅 `tokens.css`、`telemetry.css`、`quota-fixtures.ts`）外，其余 `.css` / `.tsx` / `.ts` UI 文件硬编码十六进制色值必须为 **0**。

- **表面阶梯**：
  `--surface-monitor: #0A0B0E` · `--monitor-pure: #000000` · `--surface: #0B0C0E` · `--surface-panel: #121417` · `--surface-strip: #16191F` · `--surface-card: #181B20`（微渐变顶/底：`--surface-card-top: #1E2229` · `--surface-card-bot: #171A20`） · `--surface-raise: #20242B` · `--transport-bg: #22262E`
- **文字四档**：
  `--fg: #ECEEEB`（主） · `--dim: #B0B8C4`（次） · `--muted: #8E97A6`（辅助，严格满足 WCAG AA `>= 4.5:1`） · `--disabled: #6E7785`
- **边框、高光与悬浮层阴影**：
  `--line: rgba(255, 255, 255, 0.09)` · `--line-soft: rgba(255, 255, 255, 0.06)` · `--rim-top: inset 0 1px 0 rgba(255, 255, 255, 0.06)` · `--rim-float: inset 0 1px 0 rgba(255, 255, 255, 0.10)`（仅用于悬浮 `Overview` / `agy-lens` 与插件覆盖抽屉的细微受光边，禁止重投影与大面积磨砂玻璃模糊）
- **全站主信号色与无障碍文本阶**：
  `--accent: #E59A38`（高亮 `#F5C378`、弱底 `rgba(229, 154, 56, 0.14)`） · `--ok: #38A39D` · `--warn: #E59A38` · `--crit: #E0483E` · `--crit-soft: #F27D75`（暗房卡片前景报错/危险字色 WCAG AA `>= 4.5:1`） · `--switch-knob: #FFFFFF`
- **交互开关色隔离**：
  - 非遥测工作区的全局开关统一使用 **`.dk-switch-track`**，激活底色为 **`--accent`（`#E59A38`）**；严禁复用遥测蓝 `--t-agent`（`#4C8DF6`）。
- **遥测图表专用量化色**（仅允许悬浮 `agy-lens` `telemetry.css` 使用）：
  `--t-system: #9AA0A6` · `--t-user: #A8C7FA` · `--t-agent: #4C8DF6` · `--t-tool: #F9AB00` · `--t-custom: #C58AF9` · `--t-sysmsg: #F28B82`
- **圆角阶梯**：
  `--r-hair: 2px` · `--r-sm: 4px` · `--r-seg: 6px` · `--r-ctrl: 8px` · `--r-card: 12px` · `--r-modal: 16px` · `--r-composer: 20px`

### 2. 四级按钮与统一表单控件规范
1. **终极出口按钮（`.btn-cta-final` / `.btn-cta-final.is-compact`）**：缎面钨丝琥珀渐变，**全站仅用于最终交付导出动作**（「导出成片」「开始导出」）；顶栏紧凑态使用 `.btn-cta-final.is-compact`（高 `26px`）。
2. **面板主确认按钮（`.btn-ink`）**：阳极氧化石墨键帽（高 `30px–32px`），消除暗色界面的刺眼白块，用于「应用」「用到项目」「创建员工」「确认并继续」「发送」。
3. **二级仪器按钮（`.btn-inst`）**：高 `28px`、`border-radius: 8px`、`1px solid var(--line)`、`var(--surface-card)` 底色；激活态为 `rgba(229,154,56,0.14)` 底 + `#F5C378` 字色。
4. **三级幽灵 / 四级克制危险按钮（`.btn-ghost` / `.btn-danger`）**：无框透明（悬停轻提亮 `--raise`）；危险按钮常态保持中性细边文字，**仅在 `:hover` 时亮起 `#E0483E` 淡红警告底**。
5. **统一单行输入与选择控件（`.dk-input` / `DarkroomSelect`）**：全站表单输入统一使用 `base.css` 的 **`.dk-input`**，下拉选择统一使用 **`DarkroomSelect`**（禁止原生 `<select>` 与 `<dialog>`）。
