# `@meridian/web` — 统一 React 18 D65 暗房前端

单一 Vite + React 18 + TypeScript 前端，采用单一 **D65 黑曜石暗房（`data-theme="dark"`）** 与 **Claude Code Desktop / Figma / DaVinci Resolve / Grok Bot** 四方基线构建：

- **`src/design/`**：`tokens.css`（唯一色值、圆角与字阶真源）+ `base.css` / `shell.css` / `stages.css` / `studios.css` / `telemetry.css` / `video-{canvas,director,editors}.css`（零散落十六进制色值、零布局属性过渡）。
- **`src/app/` & `src/lib/bridge/`**：模块化 Context + `WorkspaceViewRegistry` 双向三栏槽位协议 + `app/hooks/`（`useThreadStreaming` + `threadStreamingReducer` + `trackResolution`、`useWorkspaceCatalogSync`、`useApprovalAndPoolActions`），全部 69 条 Tauri IPC 与 4 个 `os://*` 事件严格收口于 `src/lib/bridge/`；本应用为 **Strict Tauri-Kernel-Only**：`src/` 内零浏览器预览回退存储、零假种子数据（`preview-data` / `workspace-fixtures` / `external-seeds` 已删除）、零假 TTS（`previewVideoPort` 已删除）与零假 Code 适配器（`ExternalSeedCodeAdapter` 已删除），非 Tauri 环境桥接 fail-closed 抛出 `TauriRuntimeRequiredError`，外壳仅渲染 D65 断连提示。
- **`src/shell/` & `src/shell/right-rail/`**：单一 `40px` `TitleBar`、左上固定纵向插件列 `LeftRail`（`LEFT_PLUGIN_STACK` + 动态 `leftSlot`）、顶栏双悬浮浮层 `TitleBarPopovers`（`OverviewTitleTrigger` + `AgyLensTitleCapsule`，`right-rail/` 供顶栏悬浮 `agy-lens` 四时态面板与 `.cy-stage` 零跳动下钻及工作区右栏复用）、`CommandPalette`（焦点陷阱）、`Composer`（5 层正交快切与诚实顺序排队）与 `InlineBrowserCard`。
- **`src/stages/` & `src/studios/`**：平等动态三栏员工视窗（`code`：Worktree 并发 + 行内审批/`ambiguous`/浏览器 + 托盘 Diff 还原 + PTY 终端 + `CodeRightInspector`；`video`：`InfiniteCanvas` 无限画布 + `DirectorStage` 监视器与多轨时间线 + `VideoRightInspector` / `VoiceStudioEditor` 真实 TTS 与生图/生视频驱动）+ 左栏插件覆盖层（`org` 动态部门/员工、`assets` 全局资产库、`strategy` N:M 做法与模型组合 Hub + 全局执行护栏、`workshop` 做法库、`engines` 对话/CLI/媒体与配音服务、`settings` 偏好设置）。

## 本地校验

```powershell
npm --workspace=apps/web run check:ui-feel
npm --workspace=apps/web run typecheck
npm --workspace=apps/web test
npm --workspace=apps/web run build
npm run test:e2e:tauri
```

UI E2E（含 `test:feel` 护栏）统一经 `npm run test:e2e:tauri` 执行于真实编译的 Tauri 内核（真实 WebView2 + CDP），不再运行于 Vite browser preview。
