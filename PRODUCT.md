# Meridian — 个人 Super-Agent 公司桌面 OS

## 产品定位与目标用户
- **定位**：本地优先的个人 Super-Agent 公司桌面 OS（Tauri v2 + 重 Rust 核心 + React 18 统一前端），面向独立视频创作者与全栈工程师（一人公司 CEO）。
- **界面模式**：`operate`（精密高信噪比操作工作台）。

## 原生视觉继承铁律（Brand Commitment — 直接复用并优化 `agy-hub` + `agy-lens` + `video-workbench`）
- **核心设计语言**：100% 继承并精细化 `agy-hub` 与 `agy-lens` 的统一原生暗色设计系统（`#141518` 静谧底色、`color-mix(in srgb, var(--fg) 10%, transparent)` 1px 通栏细线、`2px` 底线 Tab、`999px` 胶囊按钮、`Segoe UI / PingFang SC / Microsoft YaHei UI` + `Cascadia Mono / JetBrains Mono`、`tabular-nums` 等宽数字），融合 OpenAI Codex Desktop / Claude Code / Google Antigravity 的克制秩序；并在 `视频生产` 空间完整保留 `video-workbench` D65 暗房画布（`#0A0B0E` 监视框、钨丝琥珀 `#E59A38`、胶片青 `#38A39D`）。
- **克制 Chrome × 原生亮色数据点阵**：
  1. 外围 Chrome 零「盒子套盒子」、零装饰图腾、零双层口号横幅、零霓虹模糊、零 emoji。
  2. **定量数据点阵完整保留 `agy-lens` 原生清晰色阶**（不再压灰）：20×5 圆形 100 点上下文矩阵（`1 dot = fixed share`）、`QUOTA_COLOR_STOPS` 20 点绿→琥珀→珊瑚红额度刻度、10×3 圆角方格周期估值矩阵与段级下钻 `cy-drill`、7 列蓝热力图、3 段 `.hbar` 模型占比条、`.ctx-card` 静态注入预算、`.ring-pulse` 运行微点、`.approval-card`、`.browser-pane` 实时视口与 `paused_handoff` 人工接管、`.worked-block`、`22px` 胶囊 `.composer` 与 `Followup Queue`。

## 左栏严格层级契约（修复伪下拉预览歧义）
- **顶层入口**：`收件箱`、`浏览器接管`、`分工矩阵`、`引擎与算力`。
- **`视频生产`**：纯平可点击项目列表（`春季发布会 60s`、`AI 大事 · 主成片`），运行态仅在项目行内显示安静的 `.ring-pulse` 微点；**禁止**在视频项目下挂无箭头的缩进子任务预览行；`片库` 与 `做法` 回归 `video-workbench` 原生顶栏（`画布 | 导演台 | 片库 | 做法`），不混入全局项目树。
- **`代码开发`**：仅对真正可折叠的项目文件夹使用 `agy-hub` `run-tree.ts` 显式树形几何（`CHEV_SVG` 旋转 `90deg` + `FOLDER_SVG` + `border-left: 1px solid var(--line)` 竖向引导线），展开内容为真实可点击的 Git Worktree 会话（`wt-os-pool`、`wt-loocv`）。
- **底部工具区**（`border-top: 1px solid var(--line)` 分隔）：`清理与缓存`（`agy-lens` `cleanup.js`）与 `设置`。

## 三栏骨架与自适应对话模式（单一对话源）
1. **左栏 · 部门与项目树**（`232px`；进入具体视频项目时**自动收拢为 `48px` 图标条**释放画布宽度）。
2. **中栏 · 专属业务主视野**：
   - `CEO 部门`：**统筹派发模式**（收件箱 `.approval-card`、`.browser-card` 接管预览、正在运行列表、`.detail-dock-card` + `.composer`）。
   - `视频生产 → 具体项目`：**创作导演模式**（保留 `video-workbench` D65 文件抽屉 + 光学画布/导演台/片库/做法，画布底部不放重复对话输入框；对话统一落在右栏前置 `[助手]`）。
   - `代码开发 → 具体项目`：**工程监工模式**（`agy-hub` `run-detail` 执行流 `.worked-block` + Inline Diff 单文件还原 + 折叠态底部 PTY 终端，无重型 IDE）。
3. **右栏 · 常驻边缘紧凑合并侧栏**（`352px–360px`，可折叠）：
   - 去重合并 `agy-hub` + `agy-lens` 为原生底线 Tab：**`实时 | 概览 | 额度 | 历史`**（明确舍弃 `share-*.js` 分享卡片）。
   - 进入 `视频生产 → 具体项目` 时：右栏自动前置 **`助手 | 属性`**（即 `助手 | 属性 | 实时 | 概览 | 额度 | 历史`），彻底避免双重右栏。

## 不可妥协的红线与日光兼容
- 配对独立校准日光浅色模式（`[data-color-scheme="light"]`）；零 `@deepseek-ai/` 依赖与零本地反代；`output_tokens` 与 `reasoning_tokens` 严格分口 + `dedupe_key` 去重；用户项目目录 100% 纯净（零 `.meridian/` / `.vw/`）；媒体 `ambiguous` 严格 fail-closed 进入 CEO 收件箱。
