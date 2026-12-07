# Video Studio Rust 迁移架构与资产审计蓝图（Wave 4 · Phase 1–2B）

> **状态**：**Phase 2B（W4-F）裁剪已完成**（Tier 1–3 控制面与 8 组媒体驱动已全量迁入纯 Rust；`workers/video-node` 已完成瘦身，仅保留 `remotion-runner.ts`、精简健康/渲染 RPC 入口与全部 TS/JSON/CSS 创意资产）。
> **关联文档**：[系统架构](../architecture.md) · [前后端契约](../specs/IPC_CONTRACT.md)

---

## 1. Wave 4 总体架构（Tiers 1–3 纯 Rust + 按需单次 Remotion Runner + 创意资产保留）

Wave 4 将 Video Studio 控制面与业务编排从常驻 Node.js JSON-RPC 子进程收敛为 **Tiers 1–3 纯 Rust 实现 + 极薄按需单次拉起的 `remotion-runner.ts` + 零改写保留的 TS/JSON/CSS 创意资产**：

```mermaid
flowchart LR
  WEB["apps/web (React 18 D65 暗房 + 60fps 预览)"] -->|"Tauri IPC / HTTP"| BRIDGE["crates/studio-video-bridge (Rust)"]
  BRIDGE -->|"Tier 1: 纯 Rust 文件/工作区/并发锁/路径防线"| FS["项目目录（零 .meridian / .vw）"]
  BRIDGE -->|"Tier 2: 纯 Rust 媒体驱动/配音校验/QA Probe/旧库导入"| POOL["os-pool + os-telemetry + os-governance"]
  BRIDGE -->|"Tier 3: 仅 vw_export_render 实际导出成片时按需拉起"| RUNNER["workers/video-node/src/remotion-runner.ts<br/>(One-Shot CLI/Stdin · RenderQueue limit=1 · 用完即退)"]
  RUNNER -->|"bundle / renderMedia"| REMOTION["src/host/export/remotion/runtime.ts<br/>+ nodes/composition/shared/{document,transitions}.ts"]
  ASSETS["保留创意资产: nodes/composition/** · nodes/*/pack.json · nodes/media/*.{json,css} · nodes/voice/*"] -.->|"声明式 Schema / 动效 / 样式"| WEB
```

### 三层迁移与进程边界原则

1. **Tier 1–3 纯 Rust 接管控制面**：
   - 工作区扫描与状态指纹、画布快照读写、`vw_node_read` / `vw_node_write` 原子写与文件锁乐观并发、`vw_voice_update` 修订校验、旧库只读扫描与导入、`vw_probe_qa_metrics`（`ffprobe` + sidecar 回退）以及 8 组媒体协议驱动路由全部下沉至 Rust（`crates/studio-video-bridge` + `crates/os-pool` / `os-telemetry` / `crates/os-governance`），彻底消除常驻 Node 子进程常驻内存与冷启动竞态。
2. **薄按需单次 `remotion-runner.ts`（零常驻守护进程）**：
   - 仅当 `vw_export_render` 真正需要执行视频合成导出时，Rust 桥接层按需拉起一次 `node workers/video-node/src/remotion-runner.ts`。
   - 接收 `--request <json>` 或标准输入单行 NDJSON（`{ job_id?, workspace_id, root_path, output_rel_path, composition_id?, deliverable_id? }`）。
   - 使用 `RenderQueue(limit = 1)`（单进程一次只跑一个作业）与 `resolveSafeWorkspacePath` 强制校验工作区边界、符号链接逃逸与 `.meridian/` / `.vw/` 禁写红线（Exit Gate #4）。
   - 向 stdout 输出**单行 JSON** `{ ok, job, stats?, error? }` 后立刻释放句柄并退出（已处理结果码 `0`，非法 CLI 参数或 JSON 解析失败退出非零码；**绝不驻留**）。
3. **TS/JSON/CSS 创意资产完整保留**：
   - 所有合成契约与转场求值（`nodes/composition/shared/{document,transitions}.ts` 等）、节点包清单（`nodes/*/pack.json`）、媒体卡片模板与样式（`nodes/media/*.{json,css}`）、配音节点定义与校验（`nodes/voice/{pack,voice}.json`、`nodes/voice/shared/voice.ts`）以及 Remotion 打包/Chromium 运行时（`src/host/export/remotion/runtime.ts`）原样保留。

---

## 2. 分阶段迁移与裁剪路线（Step 1–Step 4）

| 阶段 | 状态 | 核心动作 | 退出门禁 |
| :--- | :--- | :--- | :--- |
| **Step 1（W4-D · 增量准备）** | **已完成** | 新增 `workers/video-node/src/remotion-runner.ts`、`tests/remotion-runner.test.ts` 与本设计文档；不改动现有 `src/`、`drivers/`、`nodes/`、`crates/` | `npm run typecheck:worker` 与 `node --test workers/video-node/tests/remotion-runner.test.ts` 全绿 |
| **Step 2（Rust 桥接实现）** | **已完成** | 在 `crates/studio-video`、`crates/studio-video-drivers` 与 `crates/studio-video-bridge` 实现 Tier 1–3 原生工具与 `vw_export_render` 按需调用 `remotion-runner.ts` | `cargo test -p studio-video-bridge` 通过 |
| **Step 3（双轨对等验收）** | **已完成** | Rust 原生工具与既有 `workers/video-node` JSON-RPC 行为、错误码、Exit Gate #4 与 `RenderQueue` 限流对等验证 | 全部集成测试与实机导出冒烟通过 |
| **Step 4（Phase 2B · W4-F 裁剪）** | **已完成** | 删除已被 Rust 替代的 `drivers/**`、`src/{workspace-scanner,legacy-importer,qa-probe}.ts`、`src/shared/**`、66 个非 Remotion `src/host/**`、14 个 `nodes/{generation,media,voice}/host/**` 与 `tests/legacy-and-qa.test.ts`；精简 `src/{rpc,protocol,index}.ts` 与 `tests/worker.test.ts`；更新 `studio-video-bridge` 金标准/插件测试 | `npm run verify:ts` 与 `cargo test -p studio-video-bridge --offline` 全绿 |

---

## 3. `workers/video-node` 实测导入图与文件行数审计

> **测量方法**：在完成 W4-D 新增文件后，对 `workers/video-node` 执行只读 Node AST/正则静态导入图遍历（统计口径为换行符归一化后的实际源码行数，不含 `node_modules`）。
> **总规模**：`workers/video-node` 共 **181 个文件、68,652 行**（W4-D 新增前为 179 个文件、68,042 行）。

### 3.1 运行时导入图可达性对比

| 入口点 | 可达文件数 | 可达总行数 | 说明 |
| :--- | :---: | :---: | :--- |
| **`src/index.ts`（旧常驻 JSON-RPC Worker）** | **53** | **22,833** | 经 `rpc.ts` 拉入全量 `drivers/**`、旧库导入、QA 探测、节点包与存储锁 |
| **`src/remotion-runner.ts`（Wave 4 按需单次 Runner）** | **7** | **1,776** | 仅依赖最小渲染链路，体积下降 **92.2%** |

`src/remotion-runner.ts` 实际传递依赖清单（共 **7 个文件、1,776 行**）：

1. `src/remotion-runner.ts` — 245 行
2. `src/render-queue.ts` — 362 行
3. `src/path-guard.ts` — 170 行
4. `src/protocol.ts` — 235 行
5. `src/host/export/remotion/runtime.ts` — 179 行
6. `nodes/composition/shared/document.ts` — 462 行
7. `nodes/composition/shared/transitions.ts` — 123 行

---

### 3.2 KEEP 清单（创意资产、Remotion 运行时与精简 Runner）

以下分组在 Step 4（Phase 2B）中**保留**（为避免重复计数，`nodes/composition/pack.json` 与 `nodes/media/pack.json`、`nodes/voice/pack.json` 统一计入 `nodes/*/pack.json`）：

| 保留分组 | 文件数 | 行数 | 细目与说明 |
| :--- | :---: | :---: | :--- |
| `nodes/composition/**`（不含 `pack.json`） | **46** | **18,167** | `shared/` 10 文件 2,183 行（含 `document.ts` 462、`transitions.ts` 123、`commands.ts` 425、`annotations.ts` 356、`audio.ts` 225、`reference.ts` 213、`exposed-params.ts` 189、`graph.ts` 112、`clock.ts` 65、`bundle.ts` 13）；`composition.json` 25 行；`host/` 35 文件 15,959 行 |
| `nodes/*/pack.json` | **4** | **48** | `composition/pack.json` (13)、`generation/pack.json` (11)、`media/pack.json` (13)、`voice/pack.json` (11) |
| `nodes/media/*.{json,css}`（不含 `pack.json`） | **10** | **236** | `audio.json` (17)、`csv.json` (27)、`file.json` (13)、`html.json` (20)、`image.json` (17)、`md.json` (19)、`subtitle.json` (18)、`text.json` (18)、`video.json` (17)、`table.css` (70) |
| `nodes/media/table.{ts,js}`（媒体表格视图） | **2** | **100** | `table.ts` (96)、`table.js` (4) |
| `nodes/voice/voice.json` + `nodes/voice/shared/voice.ts` | **2** | **300** | `voice.json` (27)、`shared/voice.ts` (273)（`voice/pack.json` 见上行） |
| `src/host/export/remotion/**` | **1** | **179** | `src/host/export/remotion/runtime.ts` (179) |
| 精简 Runner `src/{remotion-runner,render-queue,path-guard,protocol,index}.ts` | **5** | **1,084** | `remotion-runner.ts` (245)、`render-queue.ts` (362)、`path-guard.ts` (170)、`protocol.ts` (235)、`index.ts` (72；Step 4 可按是否仍需兜底入口决定去留，当前计入保留清单) |
| **KEEP 小计** | **70** | **20,114** | 若 `src/protocol.ts` 在 Step 4 同步瘦身掉 Legacy/QA 类型，可再减约 100 行 |

> **说明**：`nodes/composition/host/**`（35 文件、15,959 行）当前未被 `src/index.ts` 或 `src/remotion-runner.ts` 直接 import，因其归属 `nodes/composition/**` 创意/编排资产目录，W4 蓝图将其保留在该资产域内，待后续合成器前端/Rust 编译器演进时再按需细拆。

---

### 3.3 PRUNE 清单（Step 4 / Phase 2B 待移除，共 105 文件、46,117 行）

待 Step 3 Rust 桥接对等验收全部通过后，以下分组将从 `workers/video-node` 安全移除：

#### A. 已被 Rust 替代的驱动与控制面模块（25 文件、14,708 行）

| 待删分组 | 文件数 | 行数 | 细目 |
| :--- | :---: | :---: | :--- |
| `drivers/**`（8 组内置媒体驱动与共享层） | **19** | **11,114** | `commercial/{ark.profiles,ark,custom,dashscope.profiles,dashscope,minimax.profiles,minimax}.ts` (4,837)；`generic/{fal,openai-compatible,openrouter,replicate}.ts` (2,637)；`index.ts` (37)；`shared/{assets,config,http,parameters,runtime-helpers,types,voice}.ts` (3,603) |
| `src/{workspace-scanner,legacy-importer,qa-probe,rpc}.ts` | **4** | **3,261** | `workspace-scanner.ts` (173)、`legacy-importer.ts` (1,208)、`qa-probe.ts` (549)、`rpc.ts` (1,331；其中仅非渲染工具与旧 RPC 调度逻辑被裁剪) |
| `src/shared/**` | **2** | **333** | `http-body-bytes.ts` (50)、`provider-runtime.ts` (283) |

#### B. 仅被旧 `rpc.ts` / `legacy-importer.ts` / `workspace-scanner.ts` 引用的 `src/host/**`（23 文件、8,258 行）

一旦 Step 4 移除 `rpc.ts`、`workspace-scanner.ts`、`legacy-importer.ts` 与 `qa-probe.ts`，以下 23 个原本从 `src/index.ts` 可达的非 Remotion `src/host/**` 文件将失去全部入边并同步删除：

- `src/host/adapter/errors.ts` (64)
- `src/host/assets/audio.ts` (157)、`src/host/assets/contracts.ts` (119)、`src/host/assets/validation.ts` (371)
- `src/host/packages/nodepacks.ts` (277)
- `src/host/project/groups/types.ts` (271)
- `src/host/project/model/annotations.ts` (694)
- `src/host/project/storage/data-dir.ts` (13)、`deletion-cursor.ts` (95)、`fsops.ts` (587)、`os-trash.ts` (175)、`store.ts` (1,155)、`trash-meta.ts` (1,428)、`types.ts` (481)、`voice-revision.ts` (293)、`workspace-path.ts` (45)、`workspace-storage.ts` (807)
- `src/host/shared/contracts.ts` (248)、`groups.ts` (27)、`lineage.ts` (115)、`nodetypes.ts` (329)、`refs.ts` (35)、`trace.ts` (472)

#### C. 静态不可达死代码：`src/host/**`（43 文件、17,376 行）

经导入图遍历验证，以下 **43 个** `src/host/**` 文件从 `src/index.ts`（及 `src/remotion-runner.ts`）均**零路径可达**：

- **Adapter（2 文件，650 行）**：`src/host/adapter/http-body.ts` (26)、`src/host/adapter/types.ts` (624)
- **Assets（3 文件，1,475 行）**：`src/host/assets/assets.ts` (436)、`src/host/assets/entry.ts` (504)、`src/host/assets/store.ts` (535)
- **Media（3 文件，403 行）**：`src/host/media/clip-source.ts` (97)、`src/host/media/media-schema.ts` (149)、`src/host/media/media-server.ts` (157)
- **Packages（7 文件，3,982 行）**：`src/host/packages/capabilities.ts` (324)、`src/host/packages/config.ts` (347)、`src/host/packages/pack-policy.ts` (406)、`src/host/packages/packhost.ts` (1,963)、`src/host/packages/packs.ts` (340)、`src/host/packages/tool-disclosure.ts` (453)、`src/host/packages/tool-preview.ts` (149)
- **Project Core & Groups（9 文件，4,480 行）**：`src/host/project/api.ts` (741)、`src/host/project/core.ts` (1,305)、`src/host/project/groups.ts` (112)、`src/host/project/groups/dispatch.ts` (276)、`src/host/project/groups/guards.ts` (337)、`src/host/project/groups/leases.ts` (288)、`src/host/project/groups/locks.ts` (852)、`src/host/project/groups/scope.ts` (138)、`src/host/project/groups/store.ts` (431)
- **Project Model & Storage（8 文件，3,265 行）**：`src/host/project/model/canvas.ts` (1,299)、`src/host/project/model/initial-content.ts` (22)、`src/host/project/model/issues.ts` (287)、`src/host/project/model/lineage-sync.ts` (682)、`src/host/project/model/products.ts` (498)、`src/host/project/model/reconcile.ts` (271)、`src/host/project/storage/documents.ts` (162)、`src/host/project/storage/files.ts` (44)
- **Providers（5 文件，1,963 行）**：`src/host/providers/invocation.ts` (115)、`src/host/providers/pack-providers.ts` (497)、`src/host/providers/provider-kinds.ts` (67)、`src/host/providers/providers.ts` (604)、`src/host/providers/transform-sandbox.ts` (680)
- **Shared（6 文件，1,158 行）**：`src/host/shared/guide.ts` (269)、`src/host/shared/layout.ts` (517)、`src/host/shared/plan-normalize.ts` (186)、`src/host/shared/skill-adapter.ts` (36)、`src/host/shared/stale-ripple.ts` (34)、`src/host/shared/tool-guide.ts` (116)

#### D. 静态不可达死代码：`nodes/{generation,media,voice}/host/**`（14 文件、5,775 行）

经导入图遍历验证，以下 **14 个**节点包宿主文件从 `src/index.ts`（及 `src/remotion-runner.ts`）均**零路径可达**：

- **`nodes/generation/host/**`（6 文件，2,658 行）**：
  - `nodes/generation/host/generation.ts` (191)
  - `nodes/generation/host/generation/runner.ts` (592)
  - `nodes/generation/host/generation/store.ts` (732)
  - `nodes/generation/host/generation/tools.ts` (679)
  - `nodes/generation/host/generation/types.ts` (402)
  - `nodes/generation/host/index.ts` (62)
- **`nodes/media/host/**`（2 文件，271 行）**：
  - `nodes/media/host/html.ts` (237)
  - `nodes/media/host/index.ts` (34)
- **`nodes/voice/host/**`（6 文件，2,846 行）**：
  - `nodes/voice/host/audio.ts` (102)
  - `nodes/voice/host/index.ts` (425)
  - `nodes/voice/host/nodes.ts` (1,213)
  - `nodes/voice/host/types.ts` (350)
  - `nodes/voice/host/voice-assets.ts` (290)
  - `nodes/voice/host/voice-service.ts` (466)

---

### 3.4 其余测试与包元文件（6 文件、2,421 行）

| 类别 | 文件数 | 行数 | 细目与 Step 4 处置 |
| :--- | :---: | :---: | :--- |
| `tests/**` | **3** | **2,381** | `tests/remotion-runner.test.ts` (365，**KEEP**)；`tests/worker.test.ts` (1,070) 与 `tests/legacy-and-qa.test.ts` (946) 在 Step 4 随 `rpc.ts` 退出后归档或精简为纯路径/渲染队列单测 |
| 包配置与说明 | **3** | **40** | `package.json` (18)、`tsconfig.json` (16)、`README.md` (6) |
| **全仓总计** | **181** | **68,652** | `KEEP (70 / 20,114) + PRUNE (105 / 46,117) + tests (3 / 2,381) + meta (3 / 40)` |

---

### 3.5 Phase 2B（W4-F）裁剪前后实测对比

> **统计口径**：PowerShell `Get-ChildItem -File` 排除 `node_modules`，按物理文件行计数；基线一为 W4-D 新增前（`158` 源码/资产文件 `65,650` 行 + `2` 测试文件 `2,016` 行），基线二为预裁剪全仓（`181` 文件 / `68,652` 行）。

| 维度 / 分组 | 裁剪前（预裁剪全仓） | 裁剪后（Phase 2B 实测） | 变化说明 |
| :--- | :---: | :---: | :--- |
| `src/**`（含 `src/host/export/remotion/runtime.ts`） | 75 文件 / 29,762 行 | **7 文件 / 1,452 行** | 删除 `workspace-scanner/legacy-importer/qa-probe`、`src/shared/**` 与 66 个非 Remotion `src/host/**`；`rpc.ts` 1,331→317 行、`protocol.ts` 235→108 行、`index.ts` 72→71 行 |
| `drivers/**` | 19 文件 / 11,114 行 | **0 文件 / 0 行** | 已全量迁入 `crates/studio-video-drivers` |
| `nodes/composition/**`（不含 `pack.json`） | 46 文件 / 18,167 行 | **46 文件 / 18,167 行** | **100% 原样保留** |
| `nodes/*/pack.json` | 4 文件 / 48 行 | **4 文件 / 48 行** | **100% 原样保留** |
| `nodes/media/*.{json,css}` + `table.{ts,js}` | 12 文件 / 336 行 | **12 文件 / 336 行** | **100% 原样保留**（`nodes/media/host/**` 2 文件 271 行已删） |
| `nodes/voice/voice.json` + `shared/voice.ts` | 2 文件 / 300 行 | **2 文件 / 300 行** | **100% 原样保留**（`nodes/voice/host/**` 6 文件 2,846 行已删） |
| `nodes/{generation,media,voice}/host/**` | 14 文件 / 5,775 行 | **0 文件 / 0 行** | 已确认零入边并全部移除 |
| `tests/**` | 3 文件 / 2,381 行 | **2 文件 / 1,047 行** | 保留 `remotion-runner.test.ts` (365 行)；删除 `legacy-and-qa.test.ts` (946 行)；精简 `worker.test.ts` (1,070→682 行) |
| 包元文件（`package.json` / `tsconfig.json` / `README.md`） | 3 文件 / 40 行 | **3 文件 / 46 行** | `tsconfig.json` 移除 `drivers/**/*.ts`；`README.md` 更新裁剪说明 (6→12 行) |
| **全仓总计** | **181 文件 / 68,652 行** | **76 文件 / 21,396 行** | **文件数 -58.0%（-105），总行数 -68.8%（-47,256 行）** |

---

## 4. 安全与合规红线核验

1. **零旧宿主残余（Exit Gate #1）**：`remotion-runner.ts` 与全 `workers/video-node` 不引入任何旧宿主私有包依赖。
2. **项目目录 100% 纯净（Exit Gate #4）**：`remotion-runner.ts` 仅通过 `resolveSafeWorkspacePath` 与 `RenderQueue` 校验工作区输出路径，拒绝路径穿越、`..`、符号链接越界及 `.meridian/` / `.vw/` 隐藏状态目录，绝不在用户视频目录写入隐藏元数据。
3. **非常驻与并发隔离**：`remotion-runner.ts` 固定 `RenderQueue(limit = 1)`、无监听端口/长连接/定时器，作业完成或报错后立即输出单行 JSON 并退出，由 Rust 端统一调度并发限流（1–2 路）。
