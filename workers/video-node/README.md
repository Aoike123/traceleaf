# `@meridian/video-node` — 精简 Remotion 渲染 Worker

Wave 4（Phase 2B）裁剪完成后，控制面（工作区扫描、节点读写、文件锁、旧库导入、QA 探测）与 8 组媒体协议驱动已全部迁入纯 Rust（`crates/studio-video`、`crates/studio-video-drivers`、`crates/studio-video-bridge`）。本包仅保留：

- **按需单次渲染 Runner**（`src/remotion-runner.ts`）由 Rust 为每次导出单独启动。Rust 管理并发、输出预留和原子发布。Runner 把终态写为一行 JSON 后退出。
- **渲染协议与队列 (`src/{render-queue,protocol}.ts`)**：版本化 `protocol_version: 1` 的请求/结果契约、`inputProps` 合成文档传递、宿主 `staging_output_path` 暂存输出。
- **保留的 Remotion 文档模型**：`src/remotion/{document,clock,transitions}.ts`。声明式创意资产包 `nodes/`（`composition/**`、`media/*.{json,css}`、`voice/voice.json` 及各 `pack.json`）已全部移除；节点包/合成/配音/媒体 Schema 设计概念归档于 [`docs/reference/deferred-video-domain-models.md`](../../docs/reference/deferred-video-domain-models.md)，仅供未来扩展查阅，非当前运行时实现。

## 导出与打包

`vw_export_render` 接受可选的 `width`、`height`、`fps`、`format` 和 `codec`。尺寸为至少 16 的整数，帧率为正数。省略的尺寸和帧率取自合成，改变帧率时保留时间轴的秒数。输出容器优先采用显式的 `format`，其次采用输出扩展名，再按编码推断，缺省为 MP4。

| 容器 | 默认编码 | 可选编码 |
| --- | --- | --- |
| MP4 | h264 | h265 |
| MOV | prores | h264 |
| WebM | vp9 | vp8 |

默认入口 `src/host/export/remotion/entry.tsx` 从 `inputProps.composition` 读取时间轴，沿用符合 Remotion ID 规则的合成名称，其余名称使用 `Main`。它支持图片、视频、音频、文本、图层组以及轨道的隐藏、静音与独奏。源码层和子合成可通过自定义 Remotion 入口或预建目录导出。

从仓库根目录运行 `npm --workspace=workers/video-node run build:bundle`，使用已安装的依赖生成 `workers/video-node/bundle/dist/bundle/`。Tauri 发布构建会追加 `-- --with-runtime`，把当前目标平台的运行时依赖安装到隔离的 `workers/video-node/bundle/node_modules/`，然后把 `bundle/` 映射到已安装的 `workers/video-node/`。安装后 `node_modules/`、`dist/bundle/`、`package.json` 和 `src/` 位于同一目录。开发环境可用 `npm --prefix workers/video-node install --workspaces=false --package-lock=false` 安装本地依赖，直接从 TSX 打包。

运行 `node workers/video-node/src/remotion-runner.ts --preflight` 可查看与宿主 `ping()` 相同的运行时诊断。空数组表示检查通过。可用 `VW_REMOTION_BUNDLE` 指定预建目录，或用 `VW_CHROME` 指定浏览器可执行文件。

## 裁剪前后规模对比

- **裁剪前（引入 `remotion-runner.ts` 前）**：`158` 个源码与资产文件 / `65,650` 行 + `2` 个测试文件 / `2,016` 行（引入 `remotion-runner` 后全仓预裁剪基线：`181` 文件 / `68,652` 行）。
- **裁剪后（Phase 2B 完成）**：`76` 个文件 / `21,396` 行（含源码与创意资产 `71` 文件 / `20,303` 行 + 测试 `2` 文件 / `1,047` 行 + 元文件 `3` 文件 / `46` 行；相较预裁剪基线文件数下降 **58.0%**、总行数下降 **68.8%**）。已移除 `drivers/**`、`src/{workspace-scanner,legacy-importer,qa-probe}.ts`、`src/shared/**`、66 个非 Remotion `src/host/**` 文件、14 个 `nodes/{generation,media,voice}/host/**` 文件及 `tests/legacy-and-qa.test.ts`（后续 Strict Tauri-Kernel-Only 清理进一步移除全部 `nodes/` 创意资产，见 `docs/reference/deferred-video-domain-models.md`）。
