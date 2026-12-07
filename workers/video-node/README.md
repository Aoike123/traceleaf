# `@meridian/video-node` — 精简 Remotion 渲染 Worker 与创意资产包

Wave 4（Phase 2B）裁剪完成后，控制面（工作区扫描、节点读写、文件锁、旧库导入、QA 探测）与 8 组媒体协议驱动已全部迁入纯 Rust（`crates/studio-video`、`crates/studio-video-drivers`、`crates/studio-video-bridge`）。本包仅保留：

- **按需单次渲染 Runner (`src/remotion-runner.ts`)**：仅在 `vw_export_render` 触发 MP4 导出时由 Rust 按需拉起，`RenderQueue(limit = 1)`、输出单行 JSON 后立即退出，配合 `src/host/export/remotion/runtime.ts` 与 `src/path-guard.ts`（Exit Gate #4）。
- **渲染协议与队列 (`src/{render-queue,protocol}.ts`)**：版本化 `protocol_version: 1` 的请求/结果契约、`inputProps` 合成文档传递、宿主 `staging_output_path` 暂存输出。
- **完整保留的创意资产**：`nodes/composition/**`、`nodes/*/pack.json`、`nodes/media/*.{json,css}`、`nodes/media/table.{ts,js}`、`nodes/voice/voice.json`。已移除长驻 RPC 入口 `src/{index,rpc}.ts`、`nodes/composition/host/**` 与 `nodes/voice/shared/voice.ts`。

## 裁剪前后规模对比

- **裁剪前（引入 `remotion-runner.ts` 前）**：`158` 个源码与资产文件 / `65,650` 行 + `2` 个测试文件 / `2,016` 行（引入 `remotion-runner` 后全仓预裁剪基线：`181` 文件 / `68,652` 行）。
- **裁剪后（Phase 2B 完成）**：`76` 个文件 / `21,396` 行（含源码与创意资产 `71` 文件 / `20,303` 行 + 测试 `2` 文件 / `1,047` 行 + 元文件 `3` 文件 / `46` 行；相较预裁剪基线文件数下降 **58.0%**、总行数下降 **68.8%**）。已移除 `drivers/**`、`src/{workspace-scanner,legacy-importer,qa-probe}.ts`、`src/shared/**`、66 个非 Remotion `src/host/**` 文件、14 个 `nodes/{generation,media,voice}/host/**` 文件及 `tests/legacy-and-qa.test.ts`。
