# Meridian · Design System (`agy-monochrome`)

## 1. Visual Worldview & Theme Polarity
- **Approved Option**: `agy-monochrome`（单色克制收束 · Codex 极简调）— grounded in `agy-hub` × `agy-lens` × `video-workbench` D65 optical darkroom.
- **Mode**: `operate`（精密高信噪比桌面操作台）。
- **Dark Mode（Default）**:
  - `--surface: #0f1012`（三栏统一中性深炭底板）
  - `--fg: #eaecef` / `--dim: #8f959e`
  - `--line: rgba(255, 255, 255, 0.08)` / `--raise: rgba(255, 255, 255, 0.045)` / `--raise-strong: rgba(255, 255, 255, 0.085)`
  - `--chrome-accent: #ededef`（Tab 底线、单色圆形 `↑` 主发送按钮、焦点选中高亮）
  - `--nav-active-bg: rgba(255, 255, 255, 0.08)` / `--nav-active-border: rgba(255, 255, 255, 0.14)`
  - `--send-bg: #ededef` / `--send-fg: #111215`
- **Daylight Mode (`[data-theme="light"]`, paired calibration — never mechanical inversion)**:
  - `--surface: #ffffff` / `--surface-left: #f7f8f9` / `--fg: #1f1f1f` / `--dim: #5f6368`
  - `--line: color-mix(in srgb, var(--fg) 12%, transparent)` / `--raise: color-mix(in srgb, var(--fg) 4%, transparent)`
  - `--chrome-accent: #1f1f1f` / `--send-bg: #1f1f1f` / `--send-fg: #ffffff`
  - `--nav-active-bg: rgba(0, 0, 0, 0.06)` / `--nav-active-border: rgba(0, 0, 0, 0.14)`
  - Video Monitor Constant Horizon: `--vw-monitor: #0A0B0E`（日光模式下视频监视画框及其 12px 隔断环带依然恒定 `#0A0B0E`，避免视觉环境色污染）。

## 2. Quantitative Telemetry Palette (Luminous `agy-lens` Data Grammar)
外围 Chrome 保持纯粹单色，色彩严格留给定量点阵与 `6px` 语义微点：
- Context Breakdown: `--c-system: #9aa0a6`, `--c-user: #a8c7fa`, `--c-agent: #4c8df6` (`#1a73e8` light), `--c-tool: #f9ab00` (`#b06000` light), `--c-custom: #c58af9`, `--c-sysmsg: #f28b82`
- Quota Health Ramp (20-dot meters): High `#38c27c`, Medium `#f9ab00`, Low `#f58434`, Critical `#f25f5c`
- Semantic Text/Dots: `--ok` (`#2fa36b`), `--warn` (`#d99100`), `--crit` (`#e5484d`)
- Video Darkroom Accents: Tungsten Amber `#E59A38`（导出成片 / 定稿节点），Film Cyan `#38A39D`（素材连线 / 已用徽章 / 波形）。

## 3. Structural Shell & Space-Adaptive Layout
- **Titlebar**: `34px` height — breadcrumb + `3 路并行` / `待审` / `$` pills + theme switch + right rail toggle.
- **Default 3-Column Grid** (`CEO 部门` / `代码开发` / `浏览器接管` / `系统页`):
  - Left Rail: `232px` | Center Stage: `minmax(0, 1fr)` (`max-width: 760px` centered stream) | Right Rail: `360px` (collapsible to `0px`).
- **Video Studio Grid** (`视频生产 → 具体项目`):
  - Left Rail auto-folds to `48px` compact icon strip (no spilled labels or `.nav-meta`, expandable manually) + `204px` file drawer + `#0A0B0E` optical canvas + `352px` Right Rail (`助手 | 属性 | 实时 | 概览 | 额度 | 历史`).
  - Zero duplicate composer at the bottom of the video canvas; Video Assistant lives exclusively inside the right-rail `助手` tab.

## 4. Left-Rail Hierarchy Contract
- **Top Nav**: `收件箱`, `浏览器接管`, `分工矩阵`, `引擎与算力`.
- **`视频生产`**: Flat clickable project list (`春季发布会 60s`, `AI 大事 · 主成片`) with optional inline `.ring-pulse`. **Forbidden**: orphaned indented sub-task preview rows; `片库` and `做法` live in the Video Studio top bar.
- **`代码开发`**: Explicit expandable project groups (`run-tree` geometry: rotating `CHEV_SVG` + `FOLDER_SVG` + `1px` vertical `border-left` guide line) for Worktree threads (`wt-os-pool`, `wt-loocv`, etc.).
- **Footer**: `清理与缓存` (`754 MB`) + left-rail expand/collapse icon button.

## 5. Right-Rail Deduplicated Modules
- Tabs: `实时 | 概览 | 额度 | 历史` (prepends `助手 | 属性` in Video Studio); explicitly drops all `share-*.js` cards.
- **概览**: Model pill + copy button, hero `144.1k / 1M tokens`, 20×5 circular 100-dot gauge, output speed + 8-bar trend + per-model accordions, cumulative cost with strict `output_tokens` / `reasoning_tokens` split, Token category breakdown.
- **额度**: Codex account pills, `自动唤醒` toggles, 20-dot meters, 10×3 cycle matrix + in-place `.cy-drill` segment drilldown + `.cy-quota` summary + `.ctx-card` static injection budget.
- **历史**: Segmented totals/sessions/list + period selector + 7-column `.heat-d30` blue heatmap + 3-segment `.hbar` model rows.
- **实时**: Scope/source filters + live session tree with stop confirm + direct run trigger.

## 6. Exit Gates Guardrails
- Zero `@deepseek-ai/` packages; zero local reverse proxy; strict `dedupe_key` & `output_tokens`/`reasoning_tokens` separation; zero `.meridian/` or `.vw/` files written inside user workspaces; media `ambiguous` strictly fail-closed to CEO Approval Card.
