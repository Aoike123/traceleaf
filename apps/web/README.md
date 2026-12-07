# `@meridian/web` — 统一 React 18 D65 暗房前端

单一 Vite + React 18 + TypeScript 前端，采用单一 **D65 黑曜石暗房（`data-theme="dark"`）** 与 **Claude Code Desktop / Figma / DaVinci Resolve / Grok Bot** 四方基线构建：

- **`src/design/`**：`tokens.css`（唯一色值、圆角与字阶真源）+ `base.css` / `shell.css` / `stages.css` / `studios.css` / `telemetry.css` / `video-{canvas,director,editors}.css`（零散落十六进制色值、零布局属性过渡）。
- **`src/app/` & `src/lib/bridge/`**：模块化 Context + `app/hooks/`（`useThreadStreaming`、`useWorkspaceCatalogSync`、`useApprovalAndPoolActions`），全部 53 条 Tauri IPC、4 个 `os://*` 事件与无内核同构预览适配器严格收口于 `src/lib/bridge/`。
- **`src/shell/` & `src/shell/right-rail/`**：单一 `40px` `TitleBar`、上下文自适应 `LeftRail`、`RightTelemetryRail`（`实时 | 概览 | 额度 | 历史` / 视频 `属性 | 助手` + `40px` 贴边轨 + `.cy-stage` 零跳动下钻）、`CommandPalette`（焦点陷阱）、`Composer`（诚实顺序排队）与 `InlineBrowserCard`。
- **`src/stages/` & `src/studios/`**：8 大工作空间舞台——`ceo`（总览/收件箱/账号产线/部门日报）、`video`（`InfiniteCanvas` 无限画布 + `DirectorStage` 监视器与多轨时间线）、`code`（Worktree 并发 + 托盘 Diff 还原 + PTY 终端）、`assets`（片库 16:10 接触印相表）、`workshop`（做法库手册）、`strategy`（分工方案草稿 vs 全局执行护栏）、`engines`（对话引擎与媒体/配音服务 + 加密凭据状态）、`settings`（画幅默认值 / 快捷键 / 系统诊断）。

## 本地校验

```powershell
npm --workspace=apps/web run check:ui-feel
npm --workspace=apps/web run typecheck
npm --workspace=apps/web test
npm --workspace=apps/web run build
npm --workspace=apps/web run test:feel
```
